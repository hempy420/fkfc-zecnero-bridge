//! The stratum server the miner connects to.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rand::{rng, RngCore};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::config::StratumConfig;
use crate::job::header::{AssemblyError, HeaderPrefix, EXTRA_NONCE_LEN, MINER_NONCE_LEN};
use crate::job::{target, JobStore, Share, ShareError, Work};
use crate::node::{NodeClient, SubmitOutcome};
use crate::pow::Verifier;

use self::messages::{
    JobParams, KeepalivedParams, LoginParams, LoginResult, Notification, Request, Response,
    StatusResult, SubmitParams, ALGORITHM, EXTENSIONS,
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

/// How many bad shares in a row close a connection.
pub const MAX_BAD_SHARES: u32 = 5;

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

    /// How many miners are connected.
    connections: AtomicUsize,

    /// The generation of the last work a block went to the node for. Held
    /// while a block is submitted, so blocks go to the node one at a time.
    submitted: tokio::sync::Mutex<Option<u64>>,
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
        Self {
            store,
            work,
            node,
            config,
            verifier,
            connections: AtomicUsize::new(0),
            submitted: tokio::sync::Mutex::new(None),
        }
    }
}

/// Serves miners until the listener fails.
pub async fn serve(listener: TcpListener, server: Arc<Server>) -> std::io::Result<()> {
    tracing::info!(addr = ?listener.local_addr()?, "listening for miners");

    loop {
        let (stream, peer) = listener.accept().await?;

        let connections = server.connections.fetch_add(1, Ordering::SeqCst) + 1;

        if connections > server.config.max_connections {
            server.connections.fetch_sub(1, Ordering::SeqCst);
            tracing::warn!(%peer, "refusing a miner: max_connections reached");
            continue;
        }

        let server = server.clone();

        tokio::spawn(async move {
            tracing::info!(%peer, connections, "miner connected");

            let mut connection = Session::new();

            if let Err(error) = session(stream, &server, &mut connection).await {
                tracing::debug!(%peer, %error, "miner disconnected");
            }

            // A closed connection's jobs are worthless, and would hold room that
            // the configured connections are owed.
            server
                .store
                .lock()
                .expect("job store lock is never poisoned")
                .remove_owner(&connection.id);
            server.connections.fetch_sub(1, Ordering::SeqCst);
            tracing::info!(%peer, "miner disconnected");
        });
    }
}

/// One miner's connection.
struct Session {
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
}

impl Session {
    /// A session with a fresh identifier and extra nonce prefix.
    fn new() -> Self {
        let mut random = [0u8; 12];
        rng().fill_bytes(&mut random);

        Self {
            id: hex::encode(&random[..8]),
            extra_nonce_prefix: random[8..].try_into().expect("four bytes"),
            jobs_issued: 0,
            label: String::new(),
            logged_in: false,
            job: None,
            closing: false,
            bad_shares: 0,
        }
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

    /// Cuts a job for this connection from the current work, and records it.
    fn issue_job(
        &mut self,
        work: &Arc<Work>,
        store: &Mutex<JobStore>,
    ) -> Result<JobParams, AssemblyError> {
        let prefix = HeaderPrefix::new(&work.template, self.next_extra_nonce())?;
        let blob = hex::encode(prefix.job_blob()?);
        let target = hex::encode(target::stratum_target(work.share_target)?);

        let job_id = store
            .lock()
            .expect("job store lock is never poisoned")
            .insert(&self.id, work.clone(), prefix);

        let job = JobParams {
            job_id,
            algo: ALGORITHM,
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

    loop {
        tokio::select! {
            line = read_line_bounded(&mut reader, &mut buffer) => {
                let Some(line) = line? else {
                    return Ok(());
                };

                if line.trim().is_empty() {
                    continue;
                }

                let reply = handle_request(&line, session, server, &mut work).await;

                if let Some(reply) = reply {
                    write_line(&mut writer, &reply).await?;
                }

                if session.closing {
                    return Ok(());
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

                match session.issue_job(&current, &server.store) {
                    Ok(job) => {
                        tracing::debug!(
                            miner = %session.label,
                            job_id = %job.job_id,
                            height = job.height,
                            "pushing a new job",
                        );

                        let notification = Notification::job(job);
                        write_line(&mut writer, &serde_json::to_string(&notification)?).await?;
                    }
                    Err(error) => {
                        tracing::error!(%error, "could not cut a job from the new template");
                    }
                }
            }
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

    // `borrow_and_update` marks this work as seen, so the connection is not
    // immediately pushed the job it is about to be given here.
    let current = work.borrow_and_update().clone();

    let Some(current) = current else {
        return serde_json::to_string(&Response::<()>::error(
            id,
            "No work: the bridge has no block template yet".to_string(),
        ));
    };

    let job = match session.issue_job(&current, &server.store) {
        Ok(job) => job,
        Err(error) => {
            tracing::error!(%error, "could not cut a job for a miner that just logged in");
            return serde_json::to_string(&Response::<()>::error(id, "No work".to_string()));
        }
    };

    session.logged_in = true;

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
        Err(_) => return malformed(id, session),
    };

    if !session.logged_in || params.id != session.id {
        return error_reply(id, "Unauthenticated");
    }

    if let Some(algo) = &params.algo {
        if algo != ALGORITHM {
            let algo = printable(algo);
            tracing::warn!(%algo, "a miner submitted a share for another algorithm");
            session.bad_share();
            return error_reply(id, "Unauthenticated");
        }
    }

    let (Some(nonce), Some(result)) = (
        decode_array::<MINER_NONCE_LEN>(&params.nonce),
        decode_array::<32>(&params.result),
    ) else {
        return malformed(id, session);
    };

    let job_id = printable(&params.job_id);

    // The lock is released before hashing and before the node is called, so
    // one slow share cannot hold up every other connection's.
    let claim = server
        .store
        .lock()
        .expect("job store lock is never poisoned")
        .claim(&session.id, &params.job_id, nonce, result);

    let claim = match claim {
        Ok(claim) => claim,
        Err(error) => return rejected(id, session, &job_id, error),
    };

    let computed = match server
        .verifier
        .check(claim.work.seed_hash, claim.pow_input)
        .await
    {
        Ok(computed) => computed,
        Err(error) => {
            tracing::error!(%error, "could not recompute the proof of work of a share");

            return error_reply(id, "Server error");
        }
    };

    let share = match claim.judge(&computed) {
        Ok(share) => share,
        Err(error) => return rejected(id, session, &job_id, error),
    };

    session.bad_shares = 0;

    let Share::Block(block) = share else {
        tracing::info!(miner = %session.label, %job_id, "share accepted");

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
        block = %block.block_hash_display(),
        "share meets the network target, submitting the block",
    );

    let outcome = server.node.submit_block(&block.hex).await;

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
fn rejected(id: Value, session: &mut Session, job_id: &str, error: ShareError) -> String {
    tracing::info!(
        miner = %session.label,
        %job_id,
        %error,
        "rejected a share",
    );

    if error.is_bad() {
        session.bad_share();
    }

    error_reply(id, &error.to_string())
}

/// Answers a share whose fields cannot be read, which counts as a bad share.
fn malformed(id: Value, session: &mut Session) -> String {
    session.bad_share();

    error_reply(id, "Malformed share")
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

/// Writes one newline-terminated message.
async fn write_line<W: AsyncWriteExt + Unpin>(writer: &mut W, line: &str) -> std::io::Result<()> {
    writer.write_all(line.as_bytes()).await?;
    writer.write_all(b"\n").await?;

    writer.flush().await
}
