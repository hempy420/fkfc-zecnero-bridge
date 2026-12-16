//! The stratum server the miner connects to.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rand::{rng, RngCore};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::config::StratumConfig;
use crate::job::header::{AssemblyError, HeaderPrefix, EXTRA_NONCE_LEN, MINER_NONCE_LEN};
use crate::job::u256::U256;
use crate::job::{share_target, target, JobStore, Share, ShareError, Work};
use crate::live::Live;
use crate::node::{NodeClient, SubmitOutcome};
use crate::nodes::NodePool;
use crate::pow::Verifier;
use crate::stats::{rig_name, ShareOutcome, Stats};
use crate::vardiff::{pinned_difficulty, VarDiff};

use self::messages::{
    Algorithm, JobParams, KeepalivedParams, LoginParams, LoginResult, Notification, Request,
    Response, StatusResult, SubmitParams, EXTENSIONS,
};

pub mod messages;

#[cfg(test)]
mod tests;

/// The longest request line a miner may send, in bytes, without its newline.
///
/// XMRig's longest request, a `login` with a long worker name, is well under
/// this. The limit keeps a connection that never sends a newline from growing
/// the bridge's memory without bound.
pub const MAX_LINE: usize = 4096;

/// The most characters of miner-supplied text the bridge stores or logs.
pub const MAX_MINER_TEXT: usize = 64;

/// How many bad shares in a row close a single connection. A source address's
/// bad shares are counted separately, across its connections, in [`Peers`].
pub const MAX_BAD_SHARES: u32 = 5;

/// How long to wait after the listener fails to accept a connection before
/// trying again, so that a transient error (the process out of file
/// descriptors, the kernel out of buffers) does not stop the bridge or spin it.
const ACCEPT_RETRY_PAUSE: Duration = Duration::from_secs(1);

/// How often [`Peers`] drops addresses it no longer needs to remember, at most.
const PRUNE_INTERVAL: Duration = Duration::from_secs(60);

/// The per-source-address limits: how many connections an address holds at
/// once, how many bad shares it has sent, and until when it is refused.
///
/// A single address that opens many idle connections, or sends a stream of
/// shares with a wrong proof of work, is stopped here without affecting miners
/// at other addresses.
#[derive(Debug)]
pub struct Peers {
    inner: Mutex<PeerTable>,

    /// The most connections to hold in all ([`StratumConfig::max_connections`]).
    max_total: usize,

    /// The most connections one address may hold
    /// ([`StratumConfig::max_connections_per_address`]).
    max_per_address: usize,

    /// Bad shares from one address that trigger a ban, or 0 to never ban
    /// ([`StratumConfig::ban_after_bad_shares`]).
    ban_after: u32,

    /// How long a ban lasts ([`StratumConfig::ban_secs`]).
    ban: Duration,
}

/// The connection counts and ban state, behind one lock.
#[derive(Debug, Default)]
struct PeerTable {
    /// Connections held across every address.
    total: usize,

    /// The state of each address that holds a connection, is banned, or sent a
    /// bad share within the ban window.
    addresses: HashMap<IpAddr, PeerState>,

    /// The next time the table may be pruned, or `None` before the first prune.
    next_prune: Option<Instant>,
}

impl PeerTable {
    /// Drops the addresses that hold no connection, are not banned, and sent no
    /// bad share within `window`, at most once per [`PRUNE_INTERVAL`], so the
    /// table stays bounded without a scan on every call.
    fn prune(&mut self, now: Instant, window: Duration) {
        if self.next_prune.is_some_and(|at| now < at) {
            return;
        }

        self.addresses.retain(|_, state| state.needed(now, window));
        self.next_prune = Some(now + PRUNE_INTERVAL);
    }
}

/// One source address's connection count and bad-share history.
#[derive(Debug, Default)]
struct PeerState {
    /// Connections this address holds now.
    connections: usize,

    /// Bad shares since this address's last accepted share, within the ban
    /// window.
    bad_shares: u32,

    /// When this address's last bad share arrived.
    last_bad_share: Option<Instant>,

    /// When a ban lifts, if the address is banned.
    banned_until: Option<Instant>,
}

impl PeerState {
    /// Whether the address sent a bad share within `window`, so its count still
    /// stands. An address that reconnects one connection at a time keeps it.
    fn recent_bad_share(&self, now: Instant, window: Duration) -> bool {
        self.bad_shares > 0 && self.last_bad_share.is_some_and(|at| at + window > now)
    }

    /// Whether the address must be remembered: it holds a connection, is
    /// banned, or has a bad-share count that still stands.
    fn needed(&self, now: Instant, window: Duration) -> bool {
        self.connections > 0
            || self.banned_until.is_some_and(|until| until > now)
            || self.recent_bad_share(now, window)
    }
}

/// Why a connection was not admitted.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Rejection {
    /// `max_connections` is reached.
    Full,

    /// The address holds `max_connections_per_address` already.
    TooManyForAddress,

    /// The address is banned for sending too many bad shares.
    Banned,
}

impl Rejection {
    /// A reason to log, in a few words.
    fn as_str(self) -> &'static str {
        match self {
            Self::Full => "max_connections reached",
            Self::TooManyForAddress => "max_connections_per_address reached",
            Self::Banned => "address banned for bad shares",
        }
    }
}

impl Peers {
    /// Empty limits from the configuration.
    pub fn new(max_total: usize, max_per_address: usize, ban_after: u32, ban: Duration) -> Self {
        Self {
            inner: Mutex::new(PeerTable::default()),
            max_total: max_total.max(1),
            max_per_address: max_per_address.max(1),
            ban_after,
            ban,
        }
    }

    /// Admits a connection from `ip`, or says why not. A ban that has expired
    /// is cleared and the address treated as new.
    pub fn admit(&self, ip: IpAddr, now: Instant) -> Result<(), Rejection> {
        let mut inner = self
            .inner
            .lock()
            .expect("peer table lock is never poisoned");

        inner.prune(now, self.ban);

        if let Some(state) = inner.addresses.get_mut(&ip) {
            match state.banned_until {
                Some(until) if until > now => return Err(Rejection::Banned),
                Some(_) => {
                    state.banned_until = None;
                    state.bad_shares = 0;
                    state.last_bad_share = None;
                }
                None => {}
            }
        }

        if inner.total >= self.max_total {
            return Err(Rejection::Full);
        }

        let held = inner
            .addresses
            .get(&ip)
            .map_or(0, |state| state.connections);

        if held >= self.max_per_address {
            return Err(Rejection::TooManyForAddress);
        }

        inner.total += 1;
        inner.addresses.entry(ip).or_default().connections += 1;

        Ok(())
    }

    /// Releases a closed connection. The address is forgotten once it holds no
    /// connection, is not banned and has no bad share within the ban window;
    /// otherwise its count stands for the next connection.
    pub fn release(&self, ip: IpAddr, now: Instant) {
        let mut inner = self
            .inner
            .lock()
            .expect("peer table lock is never poisoned");

        inner.total = inner.total.saturating_sub(1);

        if let Some(state) = inner.addresses.get_mut(&ip) {
            state.connections = state.connections.saturating_sub(1);

            if !state.needed(now, self.ban) {
                inner.addresses.remove(&ip);
            }
        }
    }

    /// Counts a bad share from `ip` and returns whether that address is now
    /// banned. The count runs across the address's connections, including one
    /// connection after another, and lapses `ban_secs` after its last bad share.
    /// Banning off (`ban_after` 0) never bans.
    pub fn record_bad_share(&self, ip: IpAddr, now: Instant) -> bool {
        if self.ban_after == 0 {
            return false;
        }

        let mut inner = self
            .inner
            .lock()
            .expect("peer table lock is never poisoned");
        inner.prune(now, self.ban);

        let state = inner.addresses.entry(ip).or_default();

        if !state.recent_bad_share(now, self.ban) {
            state.bad_shares = 0;
        }

        state.bad_shares += 1;
        state.last_bad_share = Some(now);

        if state.bad_shares >= self.ban_after {
            state.banned_until = Some(now + self.ban);
            return true;
        }

        false
    }

    /// How many addresses the table remembers, for tests that it stays bounded.
    #[cfg(test)]
    fn tracked(&self) -> usize {
        self.inner
            .lock()
            .expect("peer table lock is never poisoned")
            .addresses
            .len()
    }

    /// Clears an address's bad-share count after one of its shares is accepted.
    pub fn record_good_share(&self, ip: IpAddr) {
        let mut inner = self
            .inner
            .lock()
            .expect("peer table lock is never poisoned");

        if let Some(state) = inner.addresses.get_mut(&ip) {
            state.bad_shares = 0;
        }
    }
}

/// Something that yields miner connections. A trait so that [`serve_with`] can
/// be tested against a listener that returns errors.
trait Accept {
    /// Accepts the next connection, as [`TcpListener::accept`].
    async fn accept(&self) -> std::io::Result<(TcpStream, SocketAddr)>;
}

impl Accept for TcpListener {
    async fn accept(&self) -> std::io::Result<(TcpStream, SocketAddr)> {
        TcpListener::accept(self).await
    }
}

/// Miner-supplied text as the bridge stores and logs it: without control
/// characters, so that a newline cannot start a forged log line, and cut to
/// [`MAX_MINER_TEXT`] characters.
pub fn printable(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .take(MAX_MINER_TEXT)
        .collect()
}

/// Everything a connection needs to serve a miner.
#[derive(Debug)]
pub struct Server {
    /// The jobs issued so far.
    pub store: Arc<Mutex<JobStore>>,

    /// The latest work, or `None` before the first template arrives.
    pub work: watch::Receiver<Option<Arc<Work>>>,

    /// The node to submit blocks to.
    pub node: Arc<NodeClient>,

    /// How to serve miners.
    pub config: StratumConfig,

    /// Recomputes the proof of work of every share.
    pub verifier: Verifier,

    /// Per-source-address connection counts and bans.
    peers: Peers,

    /// The generation of the last work a block went to the node for. Held
    /// while a block is submitted, so blocks go to the node one at a time.
    submitted: tokio::sync::Mutex<Option<u64>>,

    /// FKFC: stats, live settings, backup nodes. `None` serves exactly as
    /// upstream zecnero-bridge does.
    fkfc: Option<Fkfc>,
}

/// What the FKFC features need in a connection.
#[derive(Debug, Clone)]
pub struct Fkfc {
    /// Per-rig figures.
    pub stats: Arc<Stats>,
    /// Settings that can change while running.
    pub live: Arc<Live>,
    /// The nodes blocks go to.
    pub pool: Arc<NodePool>,
    /// Where refused blocks are saved.
    pub block_dir: Option<std::path::PathBuf>,
}

/// The stratum difficulty of a target: the hashes a share takes on average.
pub fn difficulty_of(target: U256) -> u64 {
    if target.is_zero() {
        return u64::MAX;
    }
    let difficulty = U256::MAX / target;
    if difficulty > U256::from(u64::MAX) {
        u64::MAX
    } else {
        difficulty.low_u64().max(1)
    }
}

impl Server {
    /// A server over the given work and job store.
    pub fn new(
        store: Arc<Mutex<JobStore>>,
        work: watch::Receiver<Option<Arc<Work>>>,
        node: Arc<NodeClient>,
        config: StratumConfig,
        verifier: Verifier,
    ) -> Self {
        let peers = Peers::new(
            config.max_connections,
            config.max_connections_per_address,
            config.ban_after_bad_shares,
            Duration::from_secs(config.ban_secs),
        );

        Self {
            store,
            work,
            node,
            config,
            verifier,
            peers,
            submitted: tokio::sync::Mutex::new(None),
            fkfc: None,
        }
    }

    /// Turns on the FKFC features.
    pub fn with_fkfc(mut self, fkfc: Fkfc) -> Self {
        self.fkfc = Some(fkfc);
        self
    }
}

/// Serves miners until interrupted. An accept error is logged and retried, so
/// the bridge keeps serving the miners it has.
pub async fn serve(listener: TcpListener, server: Arc<Server>) -> std::io::Result<()> {
    serve_with(listener, server, ACCEPT_RETRY_PAUSE).await
}

/// [`serve`] over any [`Accept`], with the pause after an accept error given,
/// so a test can inject errors and keep the pause short.
async fn serve_with<A: Accept>(
    listener: A,
    server: Arc<Server>,
    accept_retry_pause: Duration,
) -> std::io::Result<()> {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            // A failed accept does not stop the bridge: the miners it already
            // serves keep mining, and a new one can connect once the condition
            // (too many open files, no buffers) clears.
            Err(error) => {
                tracing::warn!(%error, "could not accept a connection, retrying");
                tokio::time::sleep(accept_retry_pause).await;
                continue;
            }
        };

        let ip = peer.ip();

        if let Err(rejection) = server.peers.admit(ip, Instant::now()) {
            tracing::warn!(%peer, reason = rejection.as_str(), "refusing a miner");
            continue;
        }

        let server = server.clone();

        tokio::spawn(async move {
            tracing::info!(%peer, "miner connected");

            let mut connection = Session::new();
            connection.addr = ip;

            if let Err(error) = session(stream, &server, &mut connection).await {
                tracing::debug!(%peer, %error, "miner disconnected");
            }

            if let (Some(fkfc), true) = (&server.fkfc, connection.logged_in) {
                fkfc.stats.disconnect(&connection.name);
            }

            // A closed connection's jobs are worthless, and would hold room that
            // the configured connections are owed.
            server
                .store
                .lock()
                .expect("job store lock is never poisoned")
                .remove_owner(&connection.id);
            server.peers.release(ip, Instant::now());
            tracing::info!(%peer, "miner disconnected");
        });
    }
}

/// One miner's connection.
struct Session {
    /// The source address, for the per-address bad-share count in [`Peers`].
    addr: IpAddr,

    /// The identifier the miner echoes in every `submit`.
    id: String,

    /// The first four bytes of every extra nonce this connection issues, so
    /// that two miners on one template never search the same space.
    extra_nonce_prefix: [u8; 4],

    /// Counts the jobs issued to this connection, for the rest of the extra
    /// nonce.
    jobs_issued: u32,

    /// What the miner called itself, for logging.
    label: String,

    /// Whether the miner has logged in.
    logged_in: bool,

    /// The last job issued to this connection, which a repeated login is
    /// answered with.
    job: Option<JobParams>,

    /// Whether to close the connection once the current reply is written.
    closing: bool,

    /// Bad shares since the last accepted one.
    bad_shares: u32,

    /// The algorithms the miner listed at login, if it sent a list.
    algorithms: Option<Vec<String>>,

    /// The last algorithm this connection was warned it did not list, so the
    /// warning is logged once per switch rather than once per job.
    warned: Option<Algorithm>,

    /// FKFC: the rig name the stats table uses.
    name: String,

    /// FKFC: auto-tune state.
    vardiff: Option<VarDiff>,

    /// FKFC: a difficulty the miner pinned with `d=` in its password.
    pinned: Option<u64>,

    /// FKFC: a new job is owed because the difficulty changed.
    retarget: bool,
}

impl Session {
    /// A session with a fresh identifier and extra nonce prefix.
    fn new() -> Self {
        let mut random = [0u8; 12];
        rng().fill_bytes(&mut random);

        Self {
            addr: IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            id: hex::encode(&random[..8]),
            extra_nonce_prefix: random[8..].try_into().expect("four bytes"),
            jobs_issued: 0,
            label: String::new(),
            logged_in: false,
            job: None,
            closing: false,
            bad_shares: 0,
            algorithms: None,
            warned: None,
            name: String::new(),
            vardiff: None,
            pinned: None,
            retarget: false,
        }
    }

    /// The share target for a job from `work`, and its difficulty: the
    /// upstream target without FKFC, else solo, pinned, fixed or auto-tuned.
    fn job_target(&self, work: &Work, fkfc: Option<&Fkfc>) -> U256 {
        let Some(fkfc) = fkfc else {
            return work.share_target;
        };
        let settings = fkfc.live.get();

        if settings.solo_difficulty {
            return work.network_target;
        }

        // Pinned by the miner, else fixed for everyone, else auto-tuned; with
        // auto-tune off and nothing fixed, the network target, as upstream.
        let difficulty = self.pinned.or(settings.share_difficulty).or_else(|| {
            settings
                .var_diff
                .then(|| self.vardiff.as_ref().map(VarDiff::difficulty))
                .flatten()
        });

        share_target(work.network_target, difficulty)
    }

    /// Counts a bad share, and closes the connection after the reply to the
    /// [`MAX_BAD_SHARES`]th in a row.
    ///
    /// Bad shares cost the miner nothing and the bridge a hash each, so they
    /// cannot go on for long. A few are answered first, so that a miner whose
    /// shares are refused reads why before it is cut off.
    fn bad_share(&mut self) {
        self.bad_shares += 1;

        if self.bad_shares >= MAX_BAD_SHARES {
            self.closing = true;
        }
    }

    /// The extra nonce for this connection's next job.
    ///
    /// Header bytes 112 to 139 (specification section 5.4.3, note): the
    /// connection's prefix, a job counter, and enough randomness that two
    /// bridges pointed at one node do not collide either.
    fn next_extra_nonce(&mut self) -> [u8; EXTRA_NONCE_LEN] {
        self.jobs_issued += 1;

        let mut extra_nonce = [0u8; EXTRA_NONCE_LEN];
        extra_nonce[0..4].copy_from_slice(&self.extra_nonce_prefix);
        extra_nonce[4..8].copy_from_slice(&self.jobs_issued.to_le_bytes());
        rng().fill_bytes(&mut extra_nonce[8..]);

        extra_nonce
    }

    /// Logs, once per algorithm, that the miner is given work under an
    /// algorithm it did not list at login.
    ///
    /// The job is sent anyway: the algorithm is the node's for the height, and
    /// there is no other work to give. XMRig refuses a job whose algorithm it
    /// cannot mine, so this line is what tells the operator why it stopped,
    /// typically a miner that predates NU2 meeting the first `rx/zecnero2`
    /// job.
    fn warn_unlisted(&mut self, algorithm: Algorithm) {
        let Some(algorithms) = &self.algorithms else {
            return;
        };

        if algorithms.iter().any(|name| name == algorithm.name()) {
            self.warned = None;
            return;
        }

        if self.warned != Some(algorithm) {
            self.warned = Some(algorithm);
            tracing::warn!(
                miner = %self.label,
                %algorithm,
                listed = ?algorithms,
                "the miner did not list the node's algorithm and will not mine it: update \
                 xmrig-zecnero (rx/zecnero2 is the proof of work from NU2 on)",
            );
        }
    }

    /// Cuts a job for this connection from the current work, and records it.
    #[cfg(test)]
    fn issue_job(
        &mut self,
        work: &Arc<Work>,
        store: &Mutex<JobStore>,
    ) -> Result<JobParams, AssemblyError> {
        self.issue_job_fkfc(work, store, None)
    }

    /// [`Self::issue_job`] at the FKFC share target.
    fn issue_job_fkfc(
        &mut self,
        work: &Arc<Work>,
        store: &Mutex<JobStore>,
        fkfc: Option<&Fkfc>,
    ) -> Result<JobParams, AssemblyError> {
        let prefix = HeaderPrefix::new(&work.template, self.next_extra_nonce())?;
        let blob = hex::encode(prefix.job_blob()?);
        let share = self.job_target(work, fkfc);
        let target = hex::encode(target::stratum_target(share)?);

        let job_id = store
            .lock()
            .expect("job store lock is never poisoned")
            .insert_with_target(&self.id, work.clone(), prefix, share);

        if let Some(fkfc) = fkfc {
            fkfc.stats
                .set_difficulty(&self.name, difficulty_of(std::cmp::max(share, work.network_target)));
        }

        self.warn_unlisted(work.algorithm);

        let job = JobParams {
            job_id,
            algo: work.algorithm.name(),
            blob,
            target,
            seed_hash: hex::encode(work.seed_hash),
            height: work.template.height,
        };
        self.job = Some(job.clone());

        Ok(job)
    }
}

/// Reads a miner's requests and pushes it jobs until the connection ends.
async fn session(stream: TcpStream, server: &Server, session: &mut Session) -> std::io::Result<()> {
    stream.set_nodelay(true)?;

    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let mut buffer = Vec::with_capacity(512);
    let mut work = server.work.clone();

    let login_timeout = Duration::from_secs(server.config.login_timeout_secs);
    let idle_timeout = Duration::from_secs(server.config.idle_timeout_secs);
    let write_timeout = Duration::from_secs(server.config.write_timeout_secs);

    // The connection is closed if the miner sends nothing for this long:
    // `login_timeout` until it logs in, then `idle_timeout`. A job pushed to the
    // miner is not the miner sending, so it does not reset the deadline.
    let mut last_request = tokio::time::Instant::now();
    let mut tick = tokio::time::interval(VarDiff::tick());
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        let timeout = if session.logged_in {
            idle_timeout
        } else {
            login_timeout
        };

        tokio::select! {
            _ = tokio::time::sleep_until(last_request + timeout) => {
                tracing::debug!(miner = %session.label, "closing a connection that sent nothing");
                return Ok(());
            }

            line = read_line_bounded(&mut reader, &mut buffer) => {
                let Some(line) = line? else {
                    return Ok(());
                };

                last_request = tokio::time::Instant::now();

                if line.trim().is_empty() {
                    continue;
                }

                let reply = handle_request(&line, session, server, &mut work).await;

                if let Some(reply) = reply {
                    write_line(&mut writer, &reply, write_timeout).await?;
                }

                if session.closing {
                    return Ok(());
                }

                if std::mem::take(&mut session.retarget) {
                    push_current_job(session, server, &work, &mut writer, write_timeout).await?;
                }
            }

            _ = tick.tick() => {
                let Some(fkfc) = &server.fkfc else { continue };
                let settings = fkfc.live.get();
                if !session.logged_in || !settings.var_diff || session.pinned.is_some()
                    || settings.share_difficulty.is_some() || settings.solo_difficulty {
                    continue;
                }
                let Some(vardiff) = session.vardiff.as_mut() else { continue };
                if let Some(new) = vardiff.update(
                    std::time::Instant::now(),
                    false,
                    settings.shares_per_minute,
                    settings.min_share_difficulty,
                ) {
                    tracing::debug!(miner = %session.name, difficulty = new, "no shares, lowering the difficulty");
                    push_current_job(session, server, &work, &mut writer, write_timeout).await?;
                }
            }

            changed = work.changed() => {
                if changed.is_err() {
                    // The template task is gone, so no more work is coming.
                    return Ok(());
                }

                if !session.logged_in {
                    continue;
                }

                let current = work.borrow_and_update().clone();

                let Some(current) = current else {
                    continue;
                };

                match session.issue_job_fkfc(&current, &server.store, server.fkfc.as_ref()) {
                    Ok(job) => {
                        tracing::debug!(
                            miner = %session.label,
                            job_id = %job.job_id,
                            height = job.height,
                            "pushing a new job",
                        );

                        let notification = Notification::job(job);
                        write_line(&mut writer, &serde_json::to_string(&notification)?, write_timeout)
                            .await?;
                    }
                    Err(error) => {
                        tracing::error!(%error, "could not cut a job from the new template");
                    }
                }
            }
        }
    }
}

/// FKFC: sends the connection a new job from the current work, at its current
/// share target (after its difficulty changed).
async fn push_current_job<W: AsyncWriteExt + Unpin>(
    session: &mut Session,
    server: &Server,
    work: &watch::Receiver<Option<Arc<Work>>>,
    writer: &mut W,
    write_timeout: Duration,
) -> std::io::Result<()> {
    let current = work.borrow().clone();
    let Some(current) = current else {
        return Ok(());
    };

    match session.issue_job_fkfc(&current, &server.store, server.fkfc.as_ref()) {
        Ok(job) => {
            let notification = Notification::job(job);
            write_line(writer, &serde_json::to_string(&notification)?, write_timeout).await
        }
        Err(error) => {
            tracing::error!(%error, "could not cut a job at the new difficulty");
            Ok(())
        }
    }
}

/// Reads one request line of at most [`MAX_LINE`] bytes, or `None` at the end
/// of the stream.
///
/// A longer line is an [`InvalidData`](std::io::ErrorKind::InvalidData) error,
/// which ends the connection. The partial line is kept in `buffer` between
/// calls, so a call cancelled by `select!` loses nothing.
pub async fn read_line_bounded<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buffer: &mut Vec<u8>,
) -> std::io::Result<Option<String>> {
    let limit = (MAX_LINE + 1).saturating_sub(buffer.len()) as u64;
    let read = (&mut *reader).take(limit).read_until(b'\n', buffer).await?;

    if buffer.len() > MAX_LINE && buffer.last() != Some(&b'\n') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "request line too long",
        ));
    }

    if read == 0 && buffer.is_empty() {
        return Ok(None);
    }

    let line = String::from_utf8_lossy(buffer)
        .trim_end_matches(['\r', '\n'])
        .to_string();
    buffer.clear();

    Ok(Some(line))
}

/// Answers one request, or returns `None` for a notification.
async fn handle_request(
    line: &str,
    session: &mut Session,
    server: &Server,
    work: &mut watch::Receiver<Option<Arc<Work>>>,
) -> Option<String> {
    let request: Request = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(error) => {
            tracing::warn!(%error, "ignoring a message that is not a request");
            return None;
        }
    };

    let id = request.id.clone()?;

    let reply = match request.method.as_str() {
        "login" => login(request, session, server, work),
        "submit" => return Some(submit(request, id, session, server).await),
        "keepalived" => keepalived(request, id.clone(), session),
        method => {
            let method = printable(method);
            tracing::warn!(%method, "a miner called a method the bridge does not have");
            serde_json::to_string(&Response::<()>::error(id, "Unknown method".to_string()))
        }
    };

    match reply {
        Ok(reply) => Some(reply),
        Err(error) => {
            tracing::error!(%error, "could not serialize a reply");
            None
        }
    }
}

/// Answers a `login`.
fn login(
    request: Request,
    session: &mut Session,
    server: &Server,
    work: &mut watch::Receiver<Option<Arc<Work>>>,
) -> serde_json::Result<String> {
    let id = request.id.clone().unwrap_or(Value::Null);

    // A connection logs in once. Another login is answered with its current
    // job and changes nothing, so that repeating it cannot fill the job store.
    if let (true, Some(job)) = (session.logged_in, session.job.clone()) {
        tracing::debug!(miner = %session.label, "a miner logged in again, sending its current job");

        return serde_json::to_string(&Response::ok(
            id,
            LoginResult {
                id: session.id.clone(),
                job,
                status: "OK",
                extensions: EXTENSIONS,
            },
        ));
    }

    let params: LoginParams = serde_json::from_value(request.params).unwrap_or_default();

    session.label = printable(if params.login.is_empty() {
        &params.agent
    } else {
        &params.login
    });
    session.algorithms = params.algo.clone();

    if let Some(fkfc) = &server.fkfc {
        session.name = printable(&rig_name(
            &params.login,
            params.rigid.as_deref(),
            &params.agent,
            session.addr,
        ));
        session.pinned = pinned_difficulty(&params.pass);
        let settings = fkfc.live.get();
        let start = session
            .pinned
            .or_else(|| fkfc.stats.remembered_difficulty(&session.name))
            .unwrap_or(settings.start_share_difficulty)
            .max(settings.min_share_difficulty.max(1));
        session.vardiff = Some(VarDiff::new(start, std::time::Instant::now()));
    }

    // `borrow_and_update` marks this work as seen, so the connection is not
    // immediately pushed the job it is about to be given here.
    let current = work.borrow_and_update().clone();

    let Some(current) = current else {
        return serde_json::to_string(&Response::<()>::error(
            id,
            "No work: the bridge has no block template yet".to_string(),
        ));
    };

    let job = match session.issue_job_fkfc(&current, &server.store, server.fkfc.as_ref()) {
        Ok(job) => job,
        Err(error) => {
            tracing::error!(%error, "could not cut a job for a miner that just logged in");
            return serde_json::to_string(&Response::<()>::error(id, "No work".to_string()));
        }
    };

    session.logged_in = true;

    if let Some(fkfc) = &server.fkfc {
        let difficulty = session.vardiff.as_ref().map_or(0, VarDiff::difficulty);
        fkfc.stats
            .connect(&session.name, &printable(&params.agent), session.addr, difficulty);
    }

    tracing::info!(
        miner = %session.label,
        agent = %printable(&params.agent),
        session = %session.id,
        height = job.height,
        "miner logged in",
    );

    serde_json::to_string(&Response::ok(
        id,
        LoginResult {
            id: session.id.clone(),
            job,
            status: "OK",
            extensions: EXTENSIONS,
        },
    ))
}

/// Answers a `submit`, submitting the block if the share is one.
///
/// A bad share counts toward closing the connection (see
/// [`Session::bad_share`]), so that shares which cost the miner nothing cannot
/// keep the hashing thread busy.
async fn submit(request: Request, id: Value, session: &mut Session, server: &Server) -> String {
    let params: SubmitParams = match serde_json::from_value(request.params) {
        Ok(params) => params,
        Err(_) => return malformed(id, server, session),
    };

    if !session.logged_in || params.id != session.id {
        return error_reply(id, "Unauthenticated");
    }

    let algorithm = match &params.algo {
        None => None,
        Some(algo) => match Algorithm::from_name(algo) {
            Some(algorithm) => Some(algorithm),
            None => {
                let algo = printable(algo);
                tracing::warn!(%algo, "a miner submitted a share for another algorithm");
                note_bad_share(server, session);
                return error_reply(id, "Unauthenticated");
            }
        },
    };

    let (Some(nonce), Some(result)) = (
        decode_array::<MINER_NONCE_LEN>(&params.nonce),
        decode_array::<32>(&params.result),
    ) else {
        return malformed(id, server, session);
    };

    let job_id = printable(&params.job_id);

    // The lock is released before hashing and before the node is called, so
    // one slow share cannot hold up every other connection's.
    let claim = server
        .store
        .lock()
        .expect("job store lock is never poisoned")
        .claim(&session.id, &params.job_id, nonce, result, algorithm);

    let claim = match claim {
        Ok(claim) => claim,
        Err(error) => return rejected(id, server, session, &job_id, error),
    };

    let computed = match server
        .verifier
        .check(claim.work.algorithm, claim.work.seed_hash, claim.pow_input)
        .await
    {
        Ok(computed) => computed,
        Err(error) => {
            tracing::error!(%error, "could not recompute the proof of work of a share");

            return error_reply(id, "Server error");
        }
    };

    let claim_target = claim.share_target;
    let share = match claim.judge(&computed) {
        Ok(share) => share,
        Err(error) => return rejected(id, server, session, &job_id, error),
    };

    session.bad_shares = 0;
    server.peers.record_good_share(session.addr);

    if let Some(fkfc) = &server.fkfc {
        fkfc.stats
            .share(&session.name, difficulty_of(claim_target), ShareOutcome::Accepted);
        let settings = fkfc.live.get();
        if settings.var_diff
            && session.pinned.is_none()
            && settings.share_difficulty.is_none()
            && !settings.solo_difficulty
        {
            if let Some(vardiff) = session.vardiff.as_mut() {
                if let Some(new) = vardiff.update(
                    std::time::Instant::now(),
                    true,
                    settings.shares_per_minute,
                    settings.min_share_difficulty,
                ) {
                    tracing::debug!(miner = %session.name, difficulty = new, "share difficulty changed");
                    session.retarget = true;
                }
            }
        }
    }

    let Share::Block(block) = share else {
        tracing::debug!(miner = %session.label, %job_id, "share accepted");

        return ok_reply(id, "OK");
    };

    // One block per template, one at a time: a second winning share on a
    // template is a competing block at the same height, which the node would
    // not take over the first. On a chain whose target is easy, such as
    // Regtest, that keeps a miner from turning every nonce into a
    // `submitblock`.
    let mut submitted = server.submitted.lock().await;

    if submitted.is_some_and(|generation| generation >= block.generation) {
        tracing::info!(
            miner = %session.label,
            height = block.height,
            block = %block.block_hash_display(),
            "a block from this template already went to the node, not submitting another",
        );

        return ok_reply(id, "OK");
    }

    tracing::info!(
        miner = %session.label,
        height = block.height,
        algorithm = %block.algorithm,
        block = %block.block_hash_display(),
        "share meets the network target, submitting the block",
    );

    let outcome = match &server.fkfc {
        Some(fkfc) => fkfc.pool.submit_block(&block.hex).await,
        None => server.node.submit_block(&block.hex).await,
    };

    if let Some(fkfc) = &server.fkfc {
        let taken = match &outcome {
            Ok(SubmitOutcome::Accepted) => Some(true),
            Ok(SubmitOutcome::Rejected) => Some(false),
            _ => None,
        };
        fkfc.stats.block(&session.name, block.height, taken);
        if taken != Some(true) {
            save_block(fkfc, &block);
        }
    }

    // A block the node could not be asked about is not counted, so the next
    // winning share on the template is tried.
    if outcome.is_ok() {
        *submitted = Some(block.generation);
    }

    match outcome {
        Ok(SubmitOutcome::Accepted) => tracing::info!(
            height = block.height,
            block = %block.block_hash_display(),
            "the node accepted the block",
        ),
        Ok(outcome @ SubmitOutcome::Rejected) => tracing::error!(
            height = block.height,
            block = %block.block_hash_display(),
            outcome = outcome.as_str(),
            "the node rejected the block",
        ),
        Ok(outcome) => tracing::warn!(
            height = block.height,
            block = %block.block_hash_display(),
            outcome = outcome.as_str(),
            "the node did not take the block",
        ),
        Err(error) => tracing::error!(
            height = block.height,
            %error,
            "could not submit the block to the node",
        ),
    }

    // The miner is told the share was good whatever the node made of the
    // block: solo mining keeps no share accounting, and a rejection is the
    // operator's to read in this log.
    ok_reply(id, "OK")
}

/// Logs a rejected share and answers it with the message the miner shows its
/// operator.
///
/// A bad share counts toward closing the connection.
fn rejected(
    id: Value,
    server: &Server,
    session: &mut Session,
    job_id: &str,
    error: ShareError,
) -> String {
    tracing::info!(
        miner = %session.label,
        %job_id,
        %error,
        "rejected a share",
    );

    if error.is_bad() {
        note_bad_share(server, session);
    }

    if let Some(fkfc) = &server.fkfc {
        let outcome = if error == ShareError::StaleJob {
            ShareOutcome::Stale
        } else {
            ShareOutcome::Invalid
        };
        fkfc.stats.share(&session.name, 0, outcome);
    }

    error_reply(id, &error.to_string())
}

/// FKFC: keeps a block the node did not take, for inspection.
fn save_block(fkfc: &Fkfc, block: &crate::job::BlockSubmission) {
    let Some(dir) = &fkfc.block_dir else {
        return;
    };
    let path = dir.join(format!("{}-{}.hex", block.height, block.block_hash_display()));
    let result = std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&path, &block.hex));
    match result {
        Ok(()) => tracing::warn!(path = %path.display(), "saved the block the node did not take"),
        Err(error) => tracing::error!(%error, "could not save the block the node did not take"),
    }
}

/// Answers a share whose fields cannot be read, which counts as a bad share.
fn malformed(id: Value, server: &Server, session: &mut Session) -> String {
    note_bad_share(server, session);

    if let Some(fkfc) = &server.fkfc {
        fkfc.stats.share(&session.name, 0, ShareOutcome::Invalid);
    }

    error_reply(id, "Malformed share")
}

/// Counts a bad share against the connection and its source address, closing
/// the connection if either passes its threshold.
fn note_bad_share(server: &Server, session: &mut Session) {
    session.bad_share();

    if server.peers.record_bad_share(session.addr, Instant::now()) {
        tracing::warn!(addr = %session.addr, "banning an address for bad shares");
        session.closing = true;
    }
}

/// Answers a `keepalived`.
fn keepalived(request: Request, id: Value, session: &Session) -> serde_json::Result<String> {
    let params: KeepalivedParams =
        serde_json::from_value(request.params).unwrap_or(KeepalivedParams { id: String::new() });

    if !session.logged_in || params.id != session.id {
        return serde_json::to_string(&Response::<()>::error(id, "Unauthenticated".to_string()));
    }

    serde_json::to_string(&Response::ok(
        id,
        StatusResult {
            status: "KEEPALIVED",
        },
    ))
}

/// A `{"status": ...}` reply.
fn ok_reply(id: Value, status: &'static str) -> String {
    serde_json::to_string(&Response::ok(id, StatusResult { status }))
        .unwrap_or_else(|_| String::from("{}"))
}

/// A rejection, with the message the miner shows its operator.
fn error_reply(id: Value, message: &str) -> String {
    serde_json::to_string(&Response::<()>::error(id, message.to_string()))
        .unwrap_or_else(|_| String::from("{}"))
}

/// Decodes hex into a fixed-size array, or `None` if it is the wrong length.
pub fn decode_array<const N: usize>(hex: &str) -> Option<[u8; N]> {
    let mut bytes = [0u8; N];

    if hex.len() != N * 2 {
        return None;
    }

    hex::decode_to_slice(hex, &mut bytes).ok()?;

    Some(bytes)
}

/// Writes one newline-terminated message, within `timeout`.
///
/// A miner that stops reading backs this write up; the timeout ends it rather
/// than letting the connection be held open for good.
async fn write_line<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    line: &str,
    timeout: Duration,
) -> std::io::Result<()> {
    tokio::time::timeout(timeout, async {
        writer.write_all(line.as_bytes()).await?;
        writer.write_all(b"\n").await?;
        writer.flush().await
    })
    .await
    .map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "writing to the miner timed out",
        )
    })?
}
