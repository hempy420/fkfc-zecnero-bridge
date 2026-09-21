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

    /// The task that keeps the current work up to date stopped, so the bridge
    /// would serve the same template until it was restarted.
    #[error("the template task stopped, so there is no new work to serve")]
    TemplateTaskStopped,

    /// The stratum listener could not be bound, or a connection failed in a
    /// way that is not the miner's fault.
    #[error("{0}")]
    Io(#[from] std::io::Error),
}
