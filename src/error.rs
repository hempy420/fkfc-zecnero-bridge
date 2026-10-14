//! The error type the bridge stops on.

use std::net::SocketAddr;

use thiserror::Error;

use crate::config::{ConfigError, Network};
use crate::job::header::AssemblyError;
use crate::node::NodeError;
use crate::pow::VerifyError;

/// Something that stops the bridge, rather than one call or one share.
///
/// Every message is one line that says what to do next.
#[derive(Debug, Error)]
pub enum BridgeError {
    /// The configuration file could not be used.
    #[error(transparent)]
    Config(#[from] ConfigError),

    /// The node could not be reached or did not answer as it should.
    #[error(transparent)]
    Node(#[from] NodeError),

    /// A template could not be turned into work.
    #[error(
        "zecnerod's block template can't be used: {0}. Check that zecnerod and zecnero-bridge \
         are the same release"
    )]
    Assembly(#[from] AssemblyError),

    /// The configuration names a network the node is not on.
    #[error(
        "node.network in the bridge config says {configured}, but zecnerod is on {node}: remove \
         node.network from the bridge config, or point node.rpc_url at a {configured} node"
    )]
    NetworkMismatch {
        /// The network the configuration names.
        configured: Network,
        /// The network the node reported.
        node: Network,
    },

    /// The node is still syncing, or synced with its mempool not started yet,
    /// so it has no template to check.
    #[error("{status}. Wait, then run --check-template again.")]
    Syncing {
        /// `Node is still syncing: height X / Y (Z%)`, or `Node synced,
        /// waiting for the mempool to start (height X)`.
        status: String,
    },

    /// The stratum listener could not be bound.
    #[error(
        "could not listen for miners on {addr}: {source}. Stop whatever is using it (another \
         zecnero-bridge?), or set listen_addr under [stratum] in the bridge config"
    )]
    StratumBind {
        /// The address in `stratum.listen_addr`.
        addr: SocketAddr,
        /// Why it could not be bound.
        source: std::io::Error,
    },

    /// The node rejected the block that `--check-template` proposed
    /// (`docs/plans/bridge-node-contract.md` section 9).
    #[error(
        "the node rejected the proposed block: {0}. Check that zecnerod and zecnero-bridge are \
         the same release"
    )]
    ProposalRejected(String),

    /// The node's `seedheight` is not the seed height `s(h)` of specification
    /// section 5.4.2 for the block it issued a template for.
    #[error(
        "the node says the RandomX key for block {block} is the block at height {node}, \
         but specification section 5.4.2 says {bridge}. Check that zecnerod and zecnero-bridge \
         are the same release"
    )]
    SeedHeightMismatch {
        /// The height of the block the template is for.
        block: u32,
        /// The seed height the node sent.
        node: u32,
        /// The seed height of specification section 5.4.2.
        bridge: u32,
    },

    /// The node's `seedhash` is not the hash of the block at its seed height,
    /// so it is not the RandomX key of specification section 5.4.2.
    #[error(
        "the node's RandomX key for seed height {height} is {template}, \
         but the block at that height hashes to {block_hash}. Check that zecnerod and \
         zecnero-bridge are the same release"
    )]
    SeedHashMismatch {
        /// The seed height both keys are for.
        height: u32,
        /// The hash of the block at that height, in the order RandomX
        /// consumes it, which is what `getblockhash` prints reversed.
        block_hash: String,
        /// The key the template carries, in the same order.
        template: String,
    },

    /// The task that keeps the current work up to date stopped, so the bridge
    /// would serve the same template until it was restarted.
    #[error("the template task stopped, so there is no new work to serve. Restart the bridge")]
    TemplateTaskStopped,

    /// The RandomX library cannot recompute a share's proof of work.
    #[error(transparent)]
    Verify(#[from] VerifyError),

    /// Some other I/O failure, such as the interrupt handler failing to install.
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// `--check-template`'s exit status when the node is still syncing.
pub const EXIT_SYNCING: u8 = 3;

/// `--check-template`'s exit status when the node cannot be reached.
pub const EXIT_UNREACHABLE: u8 = 4;

impl BridgeError {
    /// The exit status for this error: [`EXIT_SYNCING`] and
    /// [`EXIT_UNREACHABLE`] for a node that is not ready yet, so a script can
    /// wait and retry, and 1 for anything that needs a change.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Syncing { .. } => EXIT_SYNCING,
            Self::Node(error) if error.is_syncing() => EXIT_SYNCING,
            Self::Node(error) if error.is_unreachable() => EXIT_UNREACHABLE,
            _ => 1,
        }
    }
}
