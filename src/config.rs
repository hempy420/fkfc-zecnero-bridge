//! The bridge's configuration file.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

#[cfg(test)]
mod tests;

/// The file the bridge reads when no `--config` is given.
pub const DEFAULT_CONFIG_FILE: &str = "fkfc-zecnero-bridge.toml";

/// The configuration `zecnero-bridge generate` prints: every field, its
/// default, and what it does.
///
/// It is the example file shipped in the repository, so the two cannot drift
/// apart, and a test holds it to [`Config::default`].
pub const GENERATED_CONFIG: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/fkfc-zecnero-bridge.toml"));

/// A configuration file that could not be used.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// The file could not be read.
    #[error(
        "could not read {path}: {source}. Check the path, or write a config with: \
         zecnero-bridge generate -o {path}"
    )]
    Read {
        /// The file the bridge looked for.
        path: PathBuf,
        /// Why it could not be read.
        source: std::io::Error,
    },

    /// The file is not valid TOML, or does not describe a configuration.
    #[error(
        "could not parse {path}{location}: {message}. Fix that line, or compare the file with \
         the output of: zecnero-bridge generate"
    )]
    Parse {
        /// The file that was read.
        path: PathBuf,
        /// ` at line N`, when the parser knows where the problem is.
        location: String,
        /// What was wrong, on one line.
        message: String,
    },
}

/// The network a node is on.
///
/// It fixes the proof-of-work limit the bridge holds the node's templates to.
/// The bridge asks the node which network it is on (see
/// [`crate::node::NodeClient::detect_network`]). A configuration may also name
/// it in `node.network`, which then has to agree with the node: that keeps
/// the stricter limit for an operator who wants a misconfigured node refused
/// rather than followed.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub enum Network {
    /// The Zecnero main network.
    Mainnet,

    /// The public test network.
    Testnet,

    /// The private network a node runs for local testing, which the
    /// specification does not describe (section 2).
    Regtest,
}

impl std::fmt::Display for Network {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Mainnet => "Mainnet",
            Self::Testnet => "Testnet",
            Self::Regtest => "Regtest",
        })
    }
}

/// A key the bridge accepts and does not use.
///
/// A top-level `network` is what people write by analogy with `zecnerod.toml`.
/// Refusing it would stop the bridge over a value it has no use for, since the
/// network comes from the node.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Ignored;

impl<'de> Deserialize<'de> for Ignored {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        serde::de::IgnoredAny::deserialize(deserializer)?;

        Ok(Self)
    }
}

/// The bridge's configuration.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// A top-level `network`, which is accepted and ignored: the network comes
    /// from the node.
    #[serde(skip_serializing)]
    pub network: Option<Ignored>,

    /// How to reach the node.
    pub node: NodeConfig,

    /// How to ask the node for work.
    pub mining: MiningConfig,

    /// How to serve miners.
    pub stratum: StratumConfig,

    /// The screen and the stats table (FKFC).
    pub display: DisplayConfig,

    /// The Prometheus metrics endpoint (FKFC).
    pub metrics: MetricsConfig,
}

impl Config {
    /// Reads a configuration file.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let contents = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;

        Self::parse(path, &contents)
    }

    /// Reads the default configuration file if there is one, and otherwise
    /// returns the defaults.
    ///
    /// Returns whether a file was read, so the caller can say which it was.
    pub fn load_or_default(path: &Path) -> Result<(Self, bool), ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(contents) => Ok((Self::parse(path, &contents)?, true)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok((Self::default(), false))
            }
            Err(source) => Err(ConfigError::Read {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    /// Parses the contents of the file at `path`.
    fn parse(path: &Path, contents: &str) -> Result<Self, ConfigError> {
        toml::from_str(contents).map_err(|error| {
            // The parser's own message quotes the offending line over several
            // lines of output; the line number says the same thing in one.
            let location = error
                .span()
                .map(|span| {
                    let line = contents[..span.start.min(contents.len())]
                        .matches('\n')
                        .count()
                        + 1;
                    format!(" at line {line}")
                })
                .unwrap_or_default();

            ConfigError::Parse {
                path: path.to_path_buf(),
                location,
                message: one_line(error.message()),
            }
        })
    }
}

/// Joins a message's lines, so that every error the bridge prints is one line.
pub(crate) fn one_line(message: &str) -> String {
    message
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Where `zecnerod` writes its RPC cookie when `[rpc] cookie_dir` is not set.
///
/// `zecnerod`'s `cookie_dir` defaults to `dirs::cache_dir()` joined with
/// `zebra` on every network (`zebra-chain/src/common.rs`,
/// `default_cache_dir`), and the file in it is `.cookie`
/// (`zebra-rpc/src/server/cookie.rs`). `None` when the platform has no cache
/// directory, where `zecnerod` would fall back to its working directory, which
/// the bridge cannot know.
pub fn default_cookie_path() -> Option<PathBuf> {
    dirs::cache_dir().map(|dir| dir.join("zebra").join(".cookie"))
}

/// How to reach the node.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct NodeConfig {
    /// The network the node must be on, or `None` to take the node's own.
    ///
    /// Set, it has to match the network the node reports, or the bridge stops.
    pub network: Option<Network>,

    /// The node's JSON-RPC endpoint. Plain HTTP: the bridge is a loopback or
    /// local network service and does no TLS.
    pub rpc_url: String,

    /// The node's RPC cookie file, `<cookie_dir>/.cookie`, which `zecnerod`
    /// writes when cookie authentication is on. `None` means the node's
    /// default location, [`default_cookie_path`].
    pub cookie_path: Option<PathBuf>,

    /// A user name, for a node with cookie authentication off.
    pub rpc_user: Option<String>,

    /// A password, for a node with cookie authentication off.
    pub rpc_password: Option<String>,

    /// How long to wait for an ordinary RPC call.
    pub timeout_secs: u64,

    /// How long to let the node hold a long poll open.
    ///
    /// The node holds a long poll until the tip or the mempool changes, or until the template's
    /// `maxtime` is reached, which on a quiet chain is `MTP + 2700` seconds away. A shorter
    /// deadline than that fires on every quiet stretch, which costs nothing but looks like a
    /// failure, so the default outlasts it.
    pub long_poll_timeout_secs: u64,

    /// More nodes, tried in order when the main one is down or not synced
    /// (FKFC). Each uses the main node's login unless its URL carries one,
    /// `http://user:password@host:port`.
    pub backup_urls: Vec<String>,
}

impl Default for NodeConfig {
    fn default() -> Self {
        Self {
            network: None,
            rpc_url: "http://127.0.0.1:8732".to_string(),
            cookie_path: None,
            rpc_user: None,
            rpc_password: None,
            timeout_secs: 10,
            long_poll_timeout_secs: 3600,
            backup_urls: Vec::new(),
        }
    }
}

/// How to ask the node for work.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct MiningConfig {
    /// Whether to pass `longpollid` back to the node, so that it answers as
    /// soon as the template is stale.
    pub long_poll: bool,

    /// How long to wait between templates when long polling is off, and the
    /// shortest gap between templates when it is on.
    pub poll_interval_secs: u64,

    /// How long to wait after a failed call before asking again.
    pub retry_interval_secs: u64,

    /// The FKFC developer fee, percent of the miner's block reward, 0 = off.
    pub dev_fee_percent: f64,

    /// Give miners the network target, so they send only blocks (FKFC).
    pub solo_difficulty: bool,

    /// Where blocks the node refused are saved, as hex, for inspection
    /// (FKFC). Empty = not saved.
    pub block_dir: String,
}

impl Default for MiningConfig {
    fn default() -> Self {
        Self {
            long_poll: true,
            poll_interval_secs: 10,
            retry_interval_secs: 5,
            dev_fee_percent: crate::devfee::DEFAULT_DEV_FEE_PERCENT,
            solo_difficulty: false,
            block_dir: "blocks".to_string(),
        }
    }
}

/// The fewest jobs a connection holds: its current job and the one before, so
/// that a share found just before a new template on the same tip still counts.
pub const MIN_JOBS_PER_CONNECTION: usize = 2;

/// The most nonces one job records before it takes no more, when
/// [`StratumConfig::max_nonces_per_job`] is left at its default.
///
/// A job lives only until the tip changes (about one block time) and is then
/// retired, so an honest miner records far fewer than this even at a low share
/// difficulty. The cap bounds the memory a single job can hold.
pub const DEFAULT_MAX_NONCES_PER_JOB: usize = 100_000;

/// How to serve miners.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct StratumConfig {
    /// Where to listen for miners.
    pub listen_addr: SocketAddr,

    /// How many recent jobs to keep, across every connection.
    ///
    /// Each connection holds an equal part of them, so its own new jobs push
    /// out its own old ones and never another miner's (see
    /// [`StratumConfig::job_limits`]). It must be larger than
    /// `max_connections`. A share for a job that is gone is answered
    /// `Job not found`.
    pub keep_jobs: usize,

    /// How many miners may be connected at once.
    pub max_connections: usize,

    /// An easier target to issue jobs at, as a stratum difficulty.
    ///
    /// Unset means the network target, which is what solo mining wants. A
    /// lower difficulty makes a miner report shares on a chain it would
    /// otherwise take hours to find a block on; those shares are logged and
    /// never submitted.
    pub share_difficulty: Option<u64>,

    /// How many connections one source address may hold at once.
    ///
    /// A home rig runs a handful of miner processes behind one address, so the
    /// default leaves room for several while stopping one address from taking
    /// every slot of `max_connections`.
    pub max_connections_per_address: usize,

    /// Seconds a connection has to send its `login` before it is closed.
    ///
    /// A miner logs in as soon as it connects, so the only connections this
    /// closes are ones that connect and then send nothing.
    pub login_timeout_secs: u64,

    /// Seconds a logged-in connection may send nothing before it is closed.
    ///
    /// The bridge advertises the `keepalive` extension, so XMRig sends a
    /// `keepalived` every 60 seconds even between shares; the default is several
    /// times that, so an honest miner is never dropped while an abandoned
    /// connection is. Raise it for a miner that does not keep the connection
    /// alive and mines solo at the network target.
    pub idle_timeout_secs: u64,

    /// Seconds one write to a miner may take before the connection is closed.
    ///
    /// A miner that stops reading cannot be allowed to hold a connection open
    /// forever; a job or a reply that cannot be written in this time ends it.
    pub write_timeout_secs: u64,

    /// How many bad shares (a wrong proof of work, or an unreadable share) one
    /// source address may send, across its connections, before it is refused
    /// for `ban_secs`. The count survives reconnecting and lapses `ban_secs`
    /// after the address's last bad share; an accepted share clears it.
    pub ban_after_bad_shares: u32,

    /// Seconds a source address is refused after it reaches
    /// `ban_after_bad_shares`.
    pub ban_secs: u64,

    /// The most nonces one job records before it takes no more
    /// ([`DEFAULT_MAX_NONCES_PER_JOB`]). At least one is always taken.
    pub max_nonces_per_job: usize,

    /// Adjust each miner's share difficulty to [`Self::shares_per_minute`]
    /// (FKFC). Off, or with `share_difficulty` set, every miner gets the fixed
    /// difficulty.
    pub var_diff: bool,

    /// How many shares a minute auto-tune aims for, per connection.
    pub shares_per_minute: f64,

    /// The difficulty a new rig starts at. A rig that reconnects starts at the
    /// one it had.
    pub start_share_difficulty: u64,

    /// The lowest difficulty auto-tune goes to.
    pub min_share_difficulty: u64,
}

impl Default for StratumConfig {
    fn default() -> Self {
        Self {
            listen_addr: "127.0.0.1:3333".parse().expect("valid socket address"),
            keep_jobs: 64,
            max_connections: 32,
            share_difficulty: None,
            max_connections_per_address: 8,
            login_timeout_secs: 30,
            idle_timeout_secs: 300,
            write_timeout_secs: 30,
            ban_after_bad_shares: 20,
            ban_secs: 600,
            max_nonces_per_job: DEFAULT_MAX_NONCES_PER_JOB,
            var_diff: true,
            shares_per_minute: 6.0,
            start_share_difficulty: 100_000,
            min_share_difficulty: 1_000,
        }
    }
}

impl StratumConfig {
    /// How many jobs to keep in all, and how many for one connection.
    ///
    /// A connection holds `keep_jobs / max_connections` jobs, and at least
    /// [`MIN_JOBS_PER_CONNECTION`]. A `keep_jobs` too small for that, such as
    /// the 32 jobs for 32 connections that `generate` wrote before 0.1.2, is
    /// raised to it rather than refused, so that an existing configuration
    /// keeps working.
    pub fn job_limits(&self) -> (usize, usize) {
        let connections = self.max_connections.max(1);
        let per_connection = (self.keep_jobs / connections).max(MIN_JOBS_PER_CONNECTION);

        (
            self.keep_jobs.max(per_connection * connections),
            per_connection,
        )
    }
}

/// The screen and the stats table (FKFC).
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayConfig {
    /// Full-screen text interface when started in a terminal.
    pub tui: bool,

    /// Colours: "auto", "true" or "false".
    pub color: String,

    /// Seconds between stats tables in the log when there is no screen.
    pub stats_interval_secs: u64,

    /// Share counts cover the last 24 h instead of since the start.
    pub rolling_stats: bool,

    /// Drop a rig from the table as soon as it disconnects.
    pub remove_disconnected: bool,

    /// The log file while the screen is up (it gets every line either way).
    /// Empty = no file.
    pub log_file: String,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            tui: true,
            color: "auto".to_string(),
            stats_interval_secs: 10,
            rolling_stats: false,
            remove_disconnected: false,
            log_file: "fkfc-zecnero-bridge.log".to_string(),
        }
    }
}

/// The Prometheus metrics endpoint (FKFC).
#[derive(Clone, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct MetricsConfig {
    /// Where to serve `/metrics`. Unset = off.
    pub listen_addr: Option<SocketAddr>,
}
