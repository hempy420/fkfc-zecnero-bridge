//! FKFC backup nodes: the main node and any backups, one of them in use.
//!
//! Every node is checked every [`CHECK_INTERVAL`]. A node is ready when it
//! answers, can serve work (see [`serves_work`]), and (on Mainnet) has a peer. The bridge leaves the
//! node in use after [`FAILS_TO_LEAVE`] failed checks in a row, for the first
//! ready node in the list, and goes back to a node higher in the list only
//! after [`GOODS_TO_RETURN`] good checks in a row, so a node that flaps does not
//! make the rigs jump. With no node ready, the one in use is kept.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::watch;

use crate::config::{Network, NodeConfig};
use crate::node::{BlockchainInfo, NodeClient, NodeError, SubmitOutcome};
use crate::stats::{NodeStatus, Stats};

/// How often each node is checked.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// Failed checks in a row before the node in use is left.
pub const FAILS_TO_LEAVE: u32 = 2;

/// Good checks in a row before a node higher in the list is used again.
pub const GOODS_TO_RETURN: u32 = 3;

/// How often the network figures are refreshed, in checks.
const NETWORK_EVERY: u64 = 6;

#[derive(Clone, Debug, Default)]
struct Health {
    up: bool,
    ready: bool,
    fails: u32,
    goods: u32,
    peers: Option<u64>,
    latency_ms: Option<u64>,
    wrong_network: bool,
}

/// The nodes and which one is in use.
#[derive(Debug)]
pub struct NodePool {
    nodes: Vec<Arc<NodeClient>>,
    active: AtomicUsize,
    changed: watch::Sender<usize>,
    health: Mutex<Vec<Health>>,
    switches: AtomicU64,
    network: Network,
}

/// Splits `http://user:password@host:port` into the URL without the login
/// and the login.
pub fn split_login(url: &str) -> (String, Option<(String, String)>) {
    let Some((scheme, rest)) = url.split_once("://") else {
        return (url.to_string(), None);
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let Some((login, host)) = authority.rsplit_once('@') else {
        return (url.to_string(), None);
    };
    let (user, password) = login.split_once(':').unwrap_or((login, ""));
    (
        format!("{scheme}://{host}{path}"),
        Some((user.to_string(), password.to_string())),
    )
}

/// A URL as the screen and log may show it: without any login.
pub fn shown_url(url: &str) -> String {
    split_login(url).0
}

impl NodePool {
    /// The main node plus the configured backups.
    pub fn new(main: Arc<NodeClient>, config: &NodeConfig, network: Network) -> Result<Self, NodeError> {
        let mut nodes = vec![main];

        for url in &config.backup_urls {
            let (plain, login) = split_login(url);
            let mut backup = config.clone();
            backup.rpc_url = plain;
            backup.backup_urls.clear();
            if let Some((user, password)) = login {
                backup.rpc_user = Some(user);
                backup.rpc_password = Some(password);
                backup.cookie_path = None;
            }
            nodes.push(Arc::new(NodeClient::new(&backup)?));
        }

        let health = vec![Health { up: true, ready: true, ..Health::default() }; nodes.len()];
        let (changed, _) = watch::channel(0);

        Ok(Self {
            nodes,
            active: AtomicUsize::new(0),
            changed,
            health: Mutex::new(health),
            switches: AtomicU64::new(0),
            network,
        })
    }

    /// The node in use.
    pub fn active(&self) -> Arc<NodeClient> {
        self.nodes[self.active.load(Ordering::Relaxed).min(self.nodes.len() - 1)].clone()
    }

    /// Whether the node in use is a backup.
    pub fn on_backup(&self) -> bool {
        self.active.load(Ordering::Relaxed) != 0
    }

    /// Says when the node in use changes.
    pub fn subscribe(&self) -> watch::Receiver<usize> {
        self.changed.subscribe()
    }

    /// How many nodes there are.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether there are none (never: the main node is always there).
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Submits a block to the node in use, and if that node cannot be asked,
    /// to every other node that answers, so a found block is not lost.
    pub async fn submit_block(&self, hex: &str) -> Result<SubmitOutcome, NodeError> {
        let first = self.active.load(Ordering::Relaxed);
        let mut last_error = None;
        let order = std::iter::once(first).chain((0..self.nodes.len()).filter(|&i| i != first));

        for index in order {
            match self.nodes[index].submit_block(hex).await {
                Ok(outcome) => {
                    if index != first {
                        tracing::warn!(
                            node = %shown_url(self.nodes[index].url()),
                            "the node in use could not take the block, a backup did: {}",
                            outcome.as_str()
                        );
                    }
                    return Ok(outcome);
                }
                Err(error) => {
                    tracing::error!(node = %shown_url(self.nodes[index].url()), %error, "could not submit the block");
                    last_error = Some(error);
                }
            }
        }

        Err(last_error.expect("at least one node"))
    }

    /// Checks every node forever, switching when needed, and keeps `stats`'s
    /// node and network figures current.
    pub async fn health_task(self: Arc<Self>, stats: Arc<Stats>) {
        let mut round: u64 = 0;
        loop {
            self.check_all().await;
            self.publish(&stats);

            if round.is_multiple_of(NETWORK_EVERY) {
                refresh_network(&self.active(), &stats).await;
            }
            round += 1;

            tokio::time::sleep(CHECK_INTERVAL).await;
        }
    }

    async fn check_all(&self) {
        let mut results = Vec::with_capacity(self.nodes.len());
        for node in &self.nodes {
            results.push(check(node, self.network).await);
        }

        let mut health = self.health.lock().expect("health lock is never poisoned");
        for (state, (up, ready, peers, latency, wrong)) in health.iter_mut().zip(results) {
            state.up = up;
            state.ready = ready && !wrong;
            state.peers = peers;
            state.latency_ms = latency;
            if wrong && !state.wrong_network {
                tracing::error!("a backup node is on another network; it will not be used");
            }
            state.wrong_network = wrong;
            if state.ready {
                state.goods += 1;
                state.fails = 0;
            } else {
                state.fails += 1;
                state.goods = 0;
            }
        }

        let current = self.active.load(Ordering::Relaxed);
        let next = choose(&health, current);
        drop(health);

        if next != current {
            self.active.store(next, Ordering::Relaxed);
            self.switches.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                from = %shown_url(self.nodes[current].url()),
                to = %shown_url(self.nodes[next].url()),
                "switching node{}",
                if next == 0 { " (back to the main node)" } else { "" },
            );
            let _ = self.changed.send(next);
        }
    }

    fn publish(&self, stats: &Stats) {
        let health = self.health.lock().expect("health lock is never poisoned");
        let active = self.active.load(Ordering::Relaxed);
        let mut status = NodeStatus {
            url: shown_url(self.nodes[active].url()),
            main: active == 0,
            synced: health[active].ready,
            peers: health[active].peers,
            latency_ms: health[active].latency_ms,
            switches: self.switches.load(Ordering::Relaxed),
            ..NodeStatus::default()
        };
        for (i, h) in health.iter().enumerate() {
            if i != active {
                if h.ready {
                    status.others_ready += 1;
                } else {
                    status.others_down += 1;
                }
            }
            status
                .nodes
                .push((shown_url(self.nodes[i].url()), h.up, h.ready, i == active));
        }
        drop(health);
        stats.set_node(status);
    }
}

/// Which node to use, given every node's checks and the one in use.
fn choose(health: &[Health], current: usize) -> usize {
    // A node above the current one that has been good long enough wins.
    if let Some(better) = (0..current).find(|&i| health[i].ready && health[i].goods >= GOODS_TO_RETURN) {
        return better;
    }

    if health[current].fails < FAILS_TO_LEAVE {
        return current;
    }

    // The current node is failing: the first ready node, else stay.
    (0..health.len()).find(|&i| i != current && health[i].ready).unwrap_or(current)
}

/// One check: (answers, ready, peers, latency ms, wrong network).
async fn check(node: &NodeClient, network: Network) -> (bool, bool, Option<u64>, Option<u64>, bool) {
    let started = Instant::now();
    let info = match node.blockchain_info().await {
        Ok(info) => info,
        Err(_) => return (false, false, None, None, false),
    };
    let latency = started.elapsed().as_millis() as u64;

    let wrong = match node.network() {
        Some(n) => n != network,
        None => match node.detect_network().await {
            Ok((n, _)) => n != network,
            Err(_) => false,
        },
    };

    let peers = node
        .request::<Value>("getnetworkinfo", serde_json::json!([]))
        .await
        .ok()
        .and_then(|v| v.get("connections").and_then(Value::as_u64));

    let has_peers = network != Network::Mainnet || peers.unwrap_or(0) > 0;

    let ready = has_peers && serves_work(node, &info).await;

    (true, ready, peers, Some(latency), wrong)
}

/// Whether a node that answers can hand out work.
///
/// `estimatedheight` in `getblockchaininfo` is worked out from the clock, so
/// it keeps rising while the network waits for a slow block: a node at the
/// real tip then looks several blocks behind it. On Mainnet, with 75 s blocks,
/// that was three blocks or more about 9% of the time (2026-12-17), and the
/// screen and the `zmr_node_synced` metric flickered to "not ready" while work
/// and blocks carried on. So within two blocks of the estimate a node is ready
/// at once, and further out the node is asked for a template: `zecnerod`
/// refuses one while it is really behind (its own sync status, and an
/// estimate more than 100 blocks ahead), so its own answer decides.
pub async fn serves_work(node: &NodeClient, info: &BlockchainInfo) -> bool {
    info.is_at_tip() || node.block_template(None).await.is_ok()
}

/// Network hashrate and difficulty from the node in use.
async fn refresh_network(node: &NodeClient, stats: &Stats) {
    let hashrate = node
        .request::<Value>("getmininginfo", serde_json::json!([]))
        .await
        .ok()
        .and_then(|v| v.get("networkhashps").and_then(Value::as_f64));
    let difficulty = node
        .request::<f64>("getdifficulty", serde_json::json!([]))
        .await
        .ok();
    stats.set_network(hashrate, difficulty);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(ready: bool, fails: u32, goods: u32) -> Health {
        Health { up: ready, ready, fails, goods, ..Health::default() }
    }

    #[test]
    fn logins_are_split_from_urls() {
        assert_eq!(
            split_login("http://u:p@10.0.0.2:8732"),
            ("http://10.0.0.2:8732".to_string(), Some(("u".into(), "p".into())))
        );
        assert_eq!(split_login("http://10.0.0.2:8732"), ("http://10.0.0.2:8732".to_string(), None));
        assert_eq!(shown_url("http://u:p@h:1/x"), "http://h:1/x");
    }

    #[test]
    fn the_node_in_use_is_kept_through_one_failure() {
        assert_eq!(choose(&[h(false, 1, 0), h(true, 0, 9)], 0), 0);
        assert_eq!(choose(&[h(false, 2, 0), h(true, 0, 9)], 0), 1);
    }

    #[test]
    fn the_main_node_is_used_again_after_three_good_checks() {
        assert_eq!(choose(&[h(true, 0, 2), h(true, 0, 9)], 1), 1);
        assert_eq!(choose(&[h(true, 0, 3), h(true, 0, 9)], 1), 0);
    }

    #[test]
    fn with_nothing_ready_the_node_in_use_stays() {
        assert_eq!(choose(&[h(false, 5, 0), h(false, 5, 0)], 0), 0);
        assert_eq!(choose(&[h(false, 5, 0)], 0), 0);
    }
}
