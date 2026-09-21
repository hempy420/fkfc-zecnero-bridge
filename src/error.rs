//! The error type the bridge stops on.

use thiserror::Error;

use crate::config::ConfigError;
use crate::job::header::AssemblyError;
use crate::node::NodeError;

/// Something that stops the bridge, rather than one call or one share.
#[derive(Debug, Error)]
pub enum BridgeError {
    /// The configuration file could not be used.
    #[error(transparent)]
    Config(#[from] ConfigError),

    /// The node could not be reached or did not answer as it should.
    #[error(transparent)]
    Node(#[from] NodeError),

    /// A template could not be turned into work.
    #[error(transparent)]
    Assembly(#[from] AssemblyError),

    /// The node rejected the block that `--check-template` proposed
    /// (`docs/plans/bridge-node-contract.md` section 9).
    #[error("the node rejected the proposed block: {0}")]
    ProposalRejected(String),

    /// The node's `seedheight` is not the seed height `s(h)` of specification
    /// section 5.4.2 for the block it issued a template for.
    #[error(
        "the node says the RandomX key for block {block} is the block at height {node}, \
         but specification section 5.4.2 says {bridge}"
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
         but the block at that height hashes to {block_hash}"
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
    #[error("the template task stopped, so there is no new work to serve")]
    TemplateTaskStopped,

    /// The stratum listener could not be bound, or a connection failed in a
    /// way that is not the miner's fault.
    #[error("{0}")]
    Io(#[from] std::io::Error),
}
