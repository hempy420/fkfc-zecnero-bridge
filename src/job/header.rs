//! Assembly of the 140-byte proof-of-work input, and of the block that carries
//! it.
//!
//! Specification sections 5.4.3 and 5.6, and
//! `docs/plans/bridge-node-contract.md` section 5.

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::config::Network;
use crate::job::target::{self, TargetError};
use crate::job::u256::U256;
use crate::node::template::BlockTemplate;

#[cfg(test)]
pub mod tests;

/// The length of the proof-of-work input: every header field before
/// `solutionSize` (specification section 5.4.3).
pub const POW_INPUT_LEN: usize = 140;

/// The length of a serialized header: [`POW_INPUT_LEN`], then a `solutionSize`
/// of `0x00` and an empty solution (specification section 5.6).
pub const HEADER_LEN: usize = 141;

/// The offset of the 32-byte `nNonce` field in the header (specification
/// section 5.6).
pub const NONCE_OFFSET: usize = 108;

/// The number of nonce bytes a miner varies, at [`NONCE_OFFSET`]
/// (specification section 5.4.3, note).
pub const MINER_NONCE_LEN: usize = 4;

/// The offset of the extra nonce, the part of `nNonce` the bridge assigns.
pub const EXTRA_NONCE_OFFSET: usize = NONCE_OFFSET + MINER_NONCE_LEN;

/// The number of extra nonce bytes.
pub const EXTRA_NONCE_LEN: usize = 28;

/// A template that cannot be turned into a block, or a blob that must not be
/// sent to a miner.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum AssemblyError {
    /// The template's merkle root disagrees with the transaction IDs in the
    /// same template.
    #[error("the template's merkle root {template} is not the root {computed} of its own transaction hashes")]
    MerkleRootMismatch {
        /// The root the template gave.
        template: String,
        /// The root its transaction IDs actually produce.
        computed: String,
    },

    /// The template's `target` field disagrees with its `bits` field.
    #[error("the template's target {target:#x} is not nBits {bits:#010x}, which expands to {expanded:#x}")]
    TargetMismatch {
        /// The target the template gave.
        target: U256,
        /// The compact target the template gave.
        bits: u32,
        /// What `bits` expands to.
        expanded: U256,
    },

    /// The template's `bits` field is not a valid compact target.
    #[error("the template's nBits is invalid: {0}")]
    Target(#[from] TargetError),

    /// The template's time bounds are empty.
    #[error("the template's mintime {min_time} is after its maxtime {max_time}")]
    EmptyTimeRange {
        /// The earliest time the node will accept.
        min_time: u32,
        /// The latest time the node will accept.
        max_time: u32,
    },

    /// The four miner nonce bytes of a job blob are not zero.
    #[error("job blob bytes {NONCE_OFFSET}..{EXTRA_NONCE_OFFSET} are {0}, which must be zero")]
    NonZeroMinerNonce(String),

    /// The template's `algo` is not an algorithm the bridge can serve.
    #[error("the template's algo {0:?} is not rx/zecnero or rx/zecnero2: update the bridge")]
    UnknownAlgorithm(String),

    /// The assembled block is larger than the node will accept.
    #[error("the assembled block is {size} bytes, over the template's limit of {limit}")]
    BlockTooLarge {
        /// The size of the block the bridge assembled.
        size: usize,
        /// The node's limit.
        limit: u64,
    },
}

/// The 140-byte proof-of-work input of a block, with the miner's four nonce
/// bytes left zero.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HeaderPrefix([u8; POW_INPUT_LEN]);

impl HeaderPrefix {
    /// Assembles the proof-of-work input of specification section 5.4.3 from a
    /// template and an extra nonce.
    ///
    /// The layout is the one of `docs/plans/bridge-node-contract.md` section 5.
    /// The four hash fields arrive from the node in display order and are held
    /// by [`Hash32`](crate::node::template::Hash32) in the order a header uses,
    /// so they are copied in as they are.
    pub fn new(
        template: &BlockTemplate,
        extra_nonce: [u8; EXTRA_NONCE_LEN],
    ) -> Result<Self, AssemblyError> {
        let mut bytes = [0u8; POW_INPUT_LEN];

        bytes[0..4].copy_from_slice(&template.version.to_le_bytes());
        bytes[4..36].copy_from_slice(&template.previous_block_hash.internal_order());
        bytes[36..68].copy_from_slice(&template.default_roots.merkle_root.internal_order());
        bytes[68..100].copy_from_slice(&template.block_commitments_hash.internal_order());
        bytes[100..104].copy_from_slice(&n_time(template)?.to_le_bytes());
        bytes[104..108].copy_from_slice(&template.bits.0.to_le_bytes());

        // Bytes 108 to 111 stay zero: they are the miner's, and a non-zero
        // value there changes how XMRig reads the job. See `job_blob`.
        bytes[EXTRA_NONCE_OFFSET..].copy_from_slice(&extra_nonce);

        Ok(Self(bytes))
    }

    /// The proof-of-work input, with the miner nonce still zero.
    pub fn as_bytes(&self) -> &[u8; POW_INPUT_LEN] {
        &self.0
    }

    /// The `blob` of a stratum job.
    ///
    /// The four miner nonce bytes must be zero, and this returns an error
    /// rather than a warning when they are not. `Job::setBlob` in XMRig turns
    /// on nicehash mode when the nonce field of a blob is non-zero, which
    /// narrows the miner's nonce range from `2^32` to `2^24` and pins the top
    /// byte to whatever was sent. Nothing reports that: the miner runs at full
    /// speed and finds blocks 256 times more rarely. Zecnero partitions work
    /// with the extra nonce at [`EXTRA_NONCE_OFFSET`] instead, so the field has
    /// no legitimate non-zero value here.
    pub fn job_blob(&self) -> Result<&[u8; POW_INPUT_LEN], AssemblyError> {
        let miner_nonce = &self.0[NONCE_OFFSET..EXTRA_NONCE_OFFSET];

        if miner_nonce != [0u8; MINER_NONCE_LEN] {
            return Err(AssemblyError::NonZeroMinerNonce(hex::encode(miner_nonce)));
        }

        Ok(&self.0)
    }

    /// The proof-of-work input with a miner's nonce in place.
    ///
    /// The four bytes are copied to offset [`NONCE_OFFSET`] in the order the
    /// miner sent them, which is the order they sit in its own blob. Nothing
    /// else changes, and in particular the extra nonce is untouched.
    pub fn with_miner_nonce(&self, nonce: [u8; MINER_NONCE_LEN]) -> [u8; POW_INPUT_LEN] {
        let mut bytes = self.0;
        bytes[NONCE_OFFSET..EXTRA_NONCE_OFFSET].copy_from_slice(&nonce);

        bytes
    }
}

/// The `nTime` for a template: the node's current time, held inside the bounds
/// the node gave.
///
/// The bridge never chooses a time of its own, so the timestamp rules of
/// specification section 5.7 stay the node's.
pub fn n_time(template: &BlockTemplate) -> Result<u32, AssemblyError> {
    if template.min_time > template.max_time {
        return Err(AssemblyError::EmptyTimeRange {
            min_time: template.min_time,
            max_time: template.max_time,
        });
    }

    Ok(template
        .cur_time
        .clamp(template.min_time, template.max_time))
}

/// Checks a template against itself, before any work is issued from it.
///
/// Both checks are cheap and catch a class of bug that is otherwise invisible
/// until the node rejects a mined block: a merkle root or a target that does
/// not describe the template it arrived in. A template whose `algo` the
/// bridge does not know is refused too: its work could not be served under
/// the right algorithm.
///
/// `network` is the configured one rather than anything the template says, so
/// that a node cannot widen the proof-of-work limit it is held to.
pub fn check_template(template: &BlockTemplate, network: Network) -> Result<U256, AssemblyError> {
    template
        .algorithm()
        .map_err(AssemblyError::UnknownAlgorithm)?;

    let computed = merkle_root(&transaction_ids(template));
    let claimed = template.default_roots.merkle_root.internal_order();

    if computed != claimed {
        return Err(AssemblyError::MerkleRootMismatch {
            template: template.default_roots.merkle_root.display_hex(),
            computed: hex::encode(reversed(computed)),
        });
    }

    let expanded = target::to_target(template.bits.0, network)?;

    if expanded != template.target.0 {
        return Err(AssemblyError::TargetMismatch {
            target: template.target.0,
            bits: template.bits.0,
            expanded,
        });
    }

    n_time(template)?;

    let size = block_size(template);

    if size as u64 > template.size_limit {
        return Err(AssemblyError::BlockTooLarge {
            size,
            limit: template.size_limit,
        });
    }

    Ok(expanded)
}

/// Serializes the block a proof-of-work input belongs to, as `submitblock`
/// takes it (specification section 5.6).
pub fn serialize_block(pow_input: &[u8; POW_INPUT_LEN], template: &BlockTemplate) -> Vec<u8> {
    let mut block = Vec::with_capacity(block_size(template));

    block.extend_from_slice(pow_input);

    // `solutionSize` is a compactSize of zero, and the solution is empty
    // (specification section 5.6).
    block.push(0x00);

    write_compact_size(&mut block, 1 + template.transactions.len() as u64);
    block.extend_from_slice(&template.coinbase_txn.data.0);

    for transaction in &template.transactions {
        block.extend_from_slice(&transaction.data.0);
    }

    block
}

/// The serialized size of a template's block, which does not depend on the
/// nonce.
pub fn block_size(template: &BlockTemplate) -> usize {
    let mut count = Vec::with_capacity(9);
    write_compact_size(&mut count, 1 + template.transactions.len() as u64);

    HEADER_LEN
        + count.len()
        + template.coinbase_txn.data.0.len()
        + template
            .transactions
            .iter()
            .map(|transaction| transaction.data.0.len())
            .sum::<usize>()
}

/// The block identifier of specification section 5.6: `SHA256d` of the
/// 141-byte serialized header.
///
/// This is not the proof-of-work hash, which is `RandomX` over the first 140
/// bytes and is unrelated to it.
pub fn block_hash(pow_input: &[u8; POW_INPUT_LEN]) -> [u8; 32] {
    let mut header = [0u8; HEADER_LEN];
    header[..POW_INPUT_LEN].copy_from_slice(pow_input);

    sha256d(&header)
}

/// The transaction IDs of a template, coinbase first, in the order they are
/// serialized.
pub fn transaction_ids(template: &BlockTemplate) -> Vec<[u8; 32]> {
    let mut ids = Vec::with_capacity(1 + template.transactions.len());

    ids.push(template.coinbase_txn.hash.internal_order());
    ids.extend(
        template
            .transactions
            .iter()
            .map(|transaction| transaction.hash.internal_order()),
    );

    ids
}

/// The merkle root of a block's transaction IDs, as Zcash computes it: a
/// `SHA256d` tree whose last node is duplicated when a level has an odd number
/// of them.
pub fn merkle_root(leaves: &[[u8; 32]]) -> [u8; 32] {
    let mut level = leaves.to_vec();

    if level.is_empty() {
        return [0u8; 32];
    }

    while level.len() > 1 {
        if level.len() % 2 == 1 {
            let last = level[level.len() - 1];
            level.push(last);
        }

        level = level
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let mut both = [0u8; 64];
                both[..32].copy_from_slice(&pair[0]);
                both[32..].copy_from_slice(&pair[1]);

                sha256d(&both)
            })
            .collect();
    }

    level[0]
}

/// Appends a Bitcoin `compactSize` to `out`.
pub fn write_compact_size(out: &mut Vec<u8>, value: u64) {
    match value {
        0..=0xfc => out.push(value as u8),
        0xfd..=0xffff => {
            out.push(0xfd);
            out.extend_from_slice(&(value as u16).to_le_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(0xfe);
            out.extend_from_slice(&(value as u32).to_le_bytes());
        }
        _ => {
            out.push(0xff);
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
}

/// `SHA256d`, two rounds of SHA-256.
fn sha256d(data: &[u8]) -> [u8; 32] {
    let once = Sha256::digest(data);

    Sha256::digest(once).into()
}

/// Reverses 32 bytes, to print an internal-order value the way the node would.
fn reversed(mut bytes: [u8; 32]) -> [u8; 32] {
    bytes.reverse();

    bytes
}
