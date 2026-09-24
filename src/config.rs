//! The bridge's configuration file.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[cfg(test)]
mod tests;

/// A configuration file that could not be used.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// The file could not be read.
    #[error("could not read {path}: {source}")]
    Read {
        /// The file the bridge looked for.
        path: PathBuf,
        /// Why it could not be read.
        source: std::io::Error,
    },

    /// The file is not valid TOML, or does not describe a configuration.
    #[error("could not parse {path}: {source}")]
    Parse {
        /// The file that was read.
        path: PathBuf,
        /// What was wrong with it.
        source: toml::de::Error,
    },
}

/// The network a node is on.
///
/// The bridge is told this rather than asking the node. `getblocktemplate`
/// does not carry the network, and the one call that does would be a fourth
/// method in a contract that has three; more to the point, a consensus limit
/// taken from a node's own word can be relaxed by misconfiguring that node.
/// Mainnet is the default because it is the strictest of the three.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
pub enum Network {
    /// The Zecnero main network.
    #[default]
    Mainnet,

    /// The public test network.
    Testnet,

    /// The private network a node runs for local testing, which the
    /// specification does not describe (section 2).
    Regtest,
}

/// The bridge's configuration.
#[derive(Clone, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// How to reach the node.
    pub node: NodeConfig,

    /// How to ask the node for work.
    pub mining: MiningConfig,

    /// How to serve miners.
    pub stratum: StratumConfig,
}

impl Config {
    /// Reads a configuration file.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let contents = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;

        toml::from_str(&contents).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// How to reach the node.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct NodeConfig {
    /// The network the node is on, which fixes the proof-of-work limit its
    /// templates are held to.
    ///
    /// Regtest's limit is far above the `PoWLimit` of specification section
    /// 5.2, so a Regtest template is refused on any other setting
    /// (`docs/plans/spec-revision-regtest.md`).
    pub network: Network,

    /// The node's JSON-RPC endpoint. Plain HTTP: the bridge is a loopback or
    /// local network service and does no TLS.
    pub rpc_url: String,

    /// The node's RPC cookie file, `<cookie_dir>/.cookie`, which Zebra writes
    /// when cookie authentication is on.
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
}

impl Default for NodeConfig {
    fn default() -> Self {
        Self {
            network: Network::Mainnet,
            rpc_url: "http://127.0.0.1:18732".to_string(),
            cookie_path: None,
            rpc_user: None,
            rpc_password: None,
            timeout_secs: 10,
            long_poll_timeout_secs: 3600,
        }
    }
}

/// How to ask the node for work.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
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
}

impl Default for MiningConfig {
    fn default() -> Self {
        Self {
            long_poll: true,
            poll_interval_secs: 10,
            retry_interval_secs: 5,
        }
    }
}

/// How to serve miners.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct StratumConfig {
    /// Where to listen for miners.
    pub listen_addr: SocketAddr,

    /// How many recent jobs to keep, across every connection. A share for an
    /// older job is answered `Invalid job id`.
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
}

impl Default for StratumConfig {
    fn default() -> Self {
        Self {
            listen_addr: "127.0.0.1:3333".parse().expect("valid socket address"),
            keep_jobs: 32,
            max_connections: 32,
            share_difficulty: None,
        }
    }
}
