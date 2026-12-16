//! Per-rig and bridge-wide figures for the screen, the log table and the
//! metrics endpoint.
//!
//! Rigs are keyed by name (see [`rig_name`]), so several connections from one
//! rig, and a rig that reconnects, add up in one row. Hashrates come from the
//! difficulty of accepted shares, which for RandomX is the number of hashes a
//! share takes on average, kept in one-minute buckets for a day.

use std::collections::{BTreeMap, VecDeque};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// How long the per-minute history goes back.
const HISTORY_MINUTES: u64 = 24 * 60;

/// How long a disconnected rig stays in the table (unless removal is on).
pub const OFFLINE_KEEP: Duration = Duration::from_secs(24 * 3600);

/// A rig with no share for this long is flagged on the screen.
pub const QUIET_AFTER: Duration = Duration::from_secs(120);

/// One minute of a rig's shares.
#[derive(Clone, Copy, Debug, Default)]
struct Bucket {
    minute: u64,
    difficulty_sum: u128,
    accepted: u64,
    stale: u64,
    invalid: u64,
}

/// What happened to one share.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShareOutcome {
    /// Accepted (including one that was a block).
    Accepted,
    /// For a job that was no longer current.
    Stale,
    /// Wrong proof of work, unreadable, low difficulty, duplicate.
    Invalid,
}

/// One rig.
#[derive(Clone, Debug)]
struct Rig {
    agent: String,
    ip: Option<IpAddr>,
    difficulty: u64,
    connections: u32,
    online_since: Instant,
    offline_since: Option<Instant>,
    last_share: Option<Instant>,
    accepted: u64,
    stale: u64,
    invalid: u64,
    blocks: u64,
    buckets: VecDeque<Bucket>,
}

/// The node as the bridge last saw it.
#[derive(Clone, Debug, Default)]
pub struct NodeStatus {
    /// The URL of the node in use.
    pub url: String,
    /// Whether it is the main node (not a backup).
    pub main: bool,
    /// Whether it was synced at the last check.
    pub synced: bool,
    /// Its peer count.
    pub peers: Option<u64>,
    /// Round trip of the last health call, in milliseconds.
    pub latency_ms: Option<u64>,
    /// How many other configured nodes are ready / not ready.
    pub others_ready: usize,
    /// How many other configured nodes are down or not synced.
    pub others_down: usize,
    /// How many times the bridge switched nodes.
    pub switches: u64,
    /// Per node: url, up, synced, active (for metrics).
    pub nodes: Vec<(String, bool, bool, bool)>,
}

/// The network as the node reports it.
#[derive(Clone, Debug, Default)]
pub struct NetworkStatus {
    /// Height of the block being mined.
    pub height: u32,
    /// Network hashrate, hashes per second.
    pub hashrate: f64,
    /// Network difficulty.
    pub difficulty: f64,
    /// The proof-of-work algorithm of the current work.
    pub algorithm: String,
}

/// Bridge-wide block figures.
#[derive(Clone, Debug, Default)]
pub struct BlockStatus {
    /// Blocks found and taken by the node.
    pub accepted: u64,
    /// Blocks found that the node refused.
    pub refused: u64,
    /// Blocks found that could not be handed over or were inconclusive.
    pub other: u64,
    /// The last block: when, by which rig, at which height.
    pub last: Option<(SystemTime, String, u32)>,
    /// Sum of share difficulty since start divided by network difficulty
    /// at the time: the number of blocks the shares were expected to find.
    pub expected: f64,
}

/// A rig as the screen shows it.
#[derive(Clone, Debug)]
pub struct RigRow {
    /// Name.
    pub name: String,
    /// Mining program and version.
    pub agent: String,
    /// Address the rig connects from.
    pub ip: Option<IpAddr>,
    /// Current share difficulty.
    pub difficulty: u64,
    /// Hashrate over 10 minutes, 1 hour, 24 hours (H/s).
    pub hashrate: [f64; 3],
    /// Accepted, stale, invalid (since start, or over 24 h if rolling).
    pub accepted: u64,
    /// See `accepted`.
    pub stale: u64,
    /// See `accepted`.
    pub invalid: u64,
    /// Blocks found.
    pub blocks: u64,
    /// Time since the last share.
    pub last_share: Option<Duration>,
    /// Time since the rig connected, or `None` when offline.
    pub online: Option<Duration>,
    /// Connections it holds.
    pub connections: u32,
}

impl RigRow {
    /// Stale shares in percent of all shares.
    pub fn stale_percent(&self) -> f64 {
        let all = self.accepted + self.stale + self.invalid;
        if all == 0 {
            0.0
        } else {
            self.stale as f64 * 100.0 / all as f64
        }
    }

    /// Invalid shares in percent of all shares.
    pub fn invalid_percent(&self) -> f64 {
        let all = self.accepted + self.stale + self.invalid;
        if all == 0 {
            0.0
        } else {
            self.invalid as f64 * 100.0 / all as f64
        }
    }
}

/// Everything the screen shows, copied out of the lock.
#[derive(Clone, Debug)]
pub struct Snapshot {
    /// Time since the bridge started.
    pub uptime: Duration,
    /// Rigs, sorted by name.
    pub rigs: Vec<RigRow>,
    /// Node.
    pub node: NodeStatus,
    /// Network.
    pub network: NetworkStatus,
    /// Blocks.
    pub blocks: BlockStatus,
    /// Bridge-wide hashrate over 10 min, 1 h, 24 h.
    pub hashrate: [f64; 3],
    /// Totals since start.
    pub accepted: u64,
    /// See `accepted`.
    pub stale: u64,
    /// See `accepted`.
    pub invalid: u64,
}

#[derive(Debug)]
struct Inner {
    rigs: BTreeMap<String, Rig>,
    node: NodeStatus,
    network: NetworkStatus,
    blocks: BlockStatus,
    accepted: u64,
    stale: u64,
    invalid: u64,
}

/// The figures, behind one lock. Every call is short.
#[derive(Debug)]
pub struct Stats {
    started: Instant,
    inner: Mutex<Inner>,
}

impl Default for Stats {
    fn default() -> Self {
        Self::new()
    }
}

/// The name a rig is shown under: XMRig's `rigid`, else the part of the login
/// after the last `.` (`address.worker`), else the login, else the agent.
pub fn rig_name(login: &str, rigid: Option<&str>, agent: &str, ip: IpAddr) -> String {
    if let Some(rigid) = rigid.filter(|r| !r.is_empty()) {
        return rigid.to_string();
    }

    if let Some((_, worker)) = login.rsplit_once('.') {
        if !worker.is_empty() {
            return worker.to_string();
        }
    }

    if !login.is_empty() && login.len() <= 24 {
        return login.to_string();
    }

    if !agent.is_empty() {
        return format!("{} {}", agent.split('/').next().unwrap_or(agent), ip);
    }

    ip.to_string()
}

fn minute_of(now: Instant, started: Instant) -> u64 {
    now.saturating_duration_since(started).as_secs() / 60
}

impl Stats {
    /// Empty figures, starting now.
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            inner: Mutex::new(Inner {
                rigs: BTreeMap::new(),
                node: NodeStatus::default(),
                network: NetworkStatus::default(),
                blocks: BlockStatus::default(),
                accepted: 0,
                stale: 0,
                invalid: 0,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("stats lock is never poisoned")
    }

    /// A connection of `name` logged in.
    pub fn connect(&self, name: &str, agent: &str, ip: IpAddr, difficulty: u64) {
        let now = Instant::now();
        let mut inner = self.lock();
        let rig = inner.rigs.entry(name.to_string()).or_insert_with(|| Rig {
            agent: String::new(),
            ip: None,
            difficulty,
            connections: 0,
            online_since: now,
            offline_since: None,
            last_share: None,
            accepted: 0,
            stale: 0,
            invalid: 0,
            blocks: 0,
            buckets: VecDeque::new(),
        });

        if rig.connections == 0 {
            rig.online_since = now;
        }
        rig.connections += 1;
        rig.offline_since = None;
        // "XMRig/6.26.0-zmr (Linux x86_64) libuv/1.51.0 gcc/12.2.1": the program
        // and version are what the table needs.
        rig.agent = agent.split_whitespace().next().unwrap_or("").to_string();
        rig.ip = Some(ip);
        rig.difficulty = difficulty;
    }

    /// A connection of `name` closed.
    pub fn disconnect(&self, name: &str) {
        let mut inner = self.lock();
        if let Some(rig) = inner.rigs.get_mut(name) {
            rig.connections = rig.connections.saturating_sub(1);
            if rig.connections == 0 {
                rig.offline_since = Some(Instant::now());
            }
        }
    }

    /// The difficulty `name` had last, so a reconnecting rig starts there.
    pub fn remembered_difficulty(&self, name: &str) -> Option<u64> {
        self.lock().rigs.get(name).map(|rig| rig.difficulty)
    }

    /// `name`'s share difficulty changed.
    pub fn set_difficulty(&self, name: &str, difficulty: u64) {
        if let Some(rig) = self.lock().rigs.get_mut(name) {
            rig.difficulty = difficulty;
        }
    }

    /// A share from `name` at `difficulty`.
    pub fn share(&self, name: &str, difficulty: u64, outcome: ShareOutcome) {
        let now = Instant::now();
        let minute = minute_of(now, self.started);
        let mut inner = self.lock();

        match outcome {
            ShareOutcome::Accepted => {
                inner.accepted += 1;
                // Expected blocks: share hashes over the hashes a block takes.
                let per_block = network_hashes_per_block(&inner.network);
                if per_block > 0.0 {
                    inner.blocks.expected += difficulty as f64 / per_block;
                }
            }
            ShareOutcome::Stale => inner.stale += 1,
            ShareOutcome::Invalid => inner.invalid += 1,
        }

        let Some(rig) = inner.rigs.get_mut(name) else {
            return;
        };

        if rig.buckets.back().is_none_or(|b| b.minute != minute) {
            rig.buckets.push_back(Bucket {
                minute,
                ..Bucket::default()
            });
        }
        while rig
            .buckets
            .front()
            .is_some_and(|b| b.minute + HISTORY_MINUTES < minute)
        {
            rig.buckets.pop_front();
        }
        let bucket = rig.buckets.back_mut().expect("just pushed");

        match outcome {
            ShareOutcome::Accepted => {
                rig.accepted += 1;
                rig.last_share = Some(now);
                bucket.accepted += 1;
                bucket.difficulty_sum += u128::from(difficulty);
            }
            ShareOutcome::Stale => {
                rig.stale += 1;
                bucket.stale += 1;
            }
            ShareOutcome::Invalid => {
                rig.invalid += 1;
                bucket.invalid += 1;
            }
        }
    }

    /// A block found by `name` at `height`, and whether the node took it.
    pub fn block(&self, name: &str, height: u32, accepted: Option<bool>) {
        let mut inner = self.lock();
        match accepted {
            Some(true) => inner.blocks.accepted += 1,
            Some(false) => inner.blocks.refused += 1,
            None => inner.blocks.other += 1,
        }
        inner.blocks.last = Some((SystemTime::now(), name.to_string(), height));
        if let Some(rig) = inner.rigs.get_mut(name) {
            rig.blocks += 1;
        }
    }

    /// The node in use and its state.
    pub fn set_node(&self, node: NodeStatus) {
        self.lock().node = node;
    }

    /// The network figures.
    pub fn set_network(&self, hashrate: Option<f64>, difficulty: Option<f64>) {
        let mut inner = self.lock();
        if let Some(hashrate) = hashrate {
            inner.network.hashrate = hashrate;
        }
        if let Some(difficulty) = difficulty {
            inner.network.difficulty = difficulty;
        }
    }

    /// The height and algorithm of the current work.
    pub fn set_work(&self, height: u32, algorithm: &str) {
        let mut inner = self.lock();
        inner.network.height = height;
        inner.network.algorithm = algorithm.to_string();
    }

    /// Copies everything out for the screen. `rolling` counts shares over the
    /// last 24 h instead of since the start; `drop_offline` leaves out rigs
    /// that have disconnected.
    pub fn snapshot(&self, rolling: bool, drop_offline: bool) -> Snapshot {
        let now = Instant::now();
        let minute = minute_of(now, self.started);
        let uptime = now.saturating_duration_since(self.started);
        let mut inner = self.lock();

        inner.rigs.retain(|_, rig| {
            rig.offline_since
                .is_none_or(|at| now.saturating_duration_since(at) < OFFLINE_KEEP)
        });

        let windows = [10u64, 60, HISTORY_MINUTES];
        let mut total = [0f64; 3];
        let mut rigs = Vec::new();

        for (name, rig) in &inner.rigs {
            if drop_offline && rig.connections == 0 {
                continue;
            }

            let mut hashrate = [0f64; 3];
            for (i, &window) in windows.iter().enumerate() {
                let from = minute.saturating_sub(window - 1);
                let sum: u128 = rig
                    .buckets
                    .iter()
                    .filter(|b| b.minute >= from)
                    .map(|b| b.difficulty_sum)
                    .sum();
                // The window is cut to the time the bridge has run and, for a
                // connected rig, the time since it connected, so the first
                // minutes are not diluted by time it was not mining.
                let alive = if rig.connections > 0 {
                    now.saturating_duration_since(rig.online_since).as_secs()
                } else {
                    u64::MAX
                };
                let seconds = (window * 60).min(uptime.as_secs()).min(alive).max(1);
                hashrate[i] = sum as f64 / seconds as f64;
                total[i] += hashrate[i];
            }

            let (accepted, stale, invalid) = if rolling {
                let from = minute.saturating_sub(HISTORY_MINUTES - 1);
                rig.buckets
                    .iter()
                    .filter(|b| b.minute >= from)
                    .fold((0, 0, 0), |(a, s, i), b| {
                        (a + b.accepted, s + b.stale, i + b.invalid)
                    })
            } else {
                (rig.accepted, rig.stale, rig.invalid)
            };

            rigs.push(RigRow {
                name: name.clone(),
                agent: rig.agent.clone(),
                ip: rig.ip,
                difficulty: rig.difficulty,
                hashrate,
                accepted,
                stale,
                invalid,
                blocks: rig.blocks,
                last_share: rig.last_share.map(|at| now.saturating_duration_since(at)),
                online: (rig.connections > 0)
                    .then(|| now.saturating_duration_since(rig.online_since)),
                connections: rig.connections,
            });
        }

        Snapshot {
            uptime,
            rigs,
            node: inner.node.clone(),
            network: inner.network.clone(),
            blocks: inner.blocks.clone(),
            hashrate: total,
            accepted: inner.accepted,
            stale: inner.stale,
            invalid: inner.invalid,
        }
    }
}

/// The average number of hashes one block takes at the network's current
/// rate: network hashrate times the 75 s block time.
///
/// The node's `difficulty` is in Zcash units, which are not hash counts for
/// RandomX, so the hashrate the node estimates is used instead.
pub fn network_hashes_per_block(network: &NetworkStatus) -> f64 {
    network.hashrate * BLOCK_SECONDS
}

/// Target block spacing, seconds.
pub const BLOCK_SECONDS: f64 = 75.0;

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    const IP: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 50));

    #[test]
    fn names_come_from_rigid_then_worker_then_login() {
        assert_eq!(rig_name("x.cpu-01", Some("rig7"), "XMRig/6", IP), "rig7");
        assert_eq!(rig_name("N1abc.cpu-01", None, "XMRig/6", IP), "cpu-01");
        assert_eq!(rig_name("x", None, "XMRig/6", IP), "x");
        assert_eq!(
            rig_name("", None, "SRBMiner-MULTI/3.9.5", IP),
            "SRBMiner-MULTI 10.0.0.50"
        );
        assert_eq!(rig_name("", None, "", IP), "10.0.0.50");
    }

    #[test]
    fn shares_add_up_per_rig_and_in_total() {
        let stats = Stats::new();
        stats.connect("a", "XMRig/6.22", IP, 1000);
        stats.connect("a", "XMRig/6.22", IP, 1000);
        stats.connect("b", "SRBMiner/3.9.5", IP, 2000);
        stats.share("a", 1000, ShareOutcome::Accepted);
        stats.share("a", 1000, ShareOutcome::Stale);
        stats.share("b", 2000, ShareOutcome::Accepted);
        stats.share("b", 2000, ShareOutcome::Invalid);
        stats.block("b", 10, Some(true));

        let snap = stats.snapshot(false, false);
        assert_eq!(snap.rigs.len(), 2);
        assert_eq!(snap.rigs[0].connections, 2);
        assert_eq!((snap.accepted, snap.stale, snap.invalid), (2, 1, 1));
        assert_eq!(snap.rigs[1].blocks, 1);
        assert_eq!(snap.blocks.accepted, 1);
        assert!(snap.hashrate[0] > 0.0);
        assert!((snap.rigs[0].stale_percent() - 50.0).abs() < 1e-9);
    }

    #[test]
    fn a_rig_goes_offline_with_its_last_connection_and_can_be_hidden() {
        let stats = Stats::new();
        stats.connect("a", "XMRig", IP, 1000);
        stats.connect("a", "XMRig", IP, 1000);
        stats.disconnect("a");
        assert!(stats.snapshot(false, false).rigs[0].online.is_some());
        stats.disconnect("a");
        assert!(stats.snapshot(false, false).rigs[0].online.is_none());
        assert!(stats.snapshot(false, true).rigs.is_empty());
        assert_eq!(stats.remembered_difficulty("a"), Some(1000));
    }

    #[test]
    fn expected_blocks_follow_share_difficulty_over_block_work() {
        let stats = Stats::new();
        stats.set_network(Some(1000.0), Some(1.0));
        stats.connect("a", "XMRig", IP, 7500);
        stats.share("a", 7500, ShareOutcome::Accepted);
        // 7500 hashes over 1000 H/s * 75 s = 0.1 blocks.
        assert!((stats.snapshot(false, false).blocks.expected - 0.1).abs() < 1e-9);
    }
}
