//! `zecnero-bridge` serves Zecnero block templates to RandomX miners.
//!
//! It polls `zecnerod` for a block template, assembles the 140-byte
//! proof-of-work input of specification section 5.4.3, serves it to a miner as
//! a stratum job, and turns a winning nonce back into a block for
//! `submitblock`.
//!
//! The two interfaces are written down in `docs/plans/bridge-node-contract.md`
//! and `docs/plans/bridge-miner-contract.md`.

pub mod config;
pub mod error;
pub mod job;
pub mod node;
