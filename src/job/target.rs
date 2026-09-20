//! Conversions between the compact `nBits` encoding of a target, the 256-bit
//! target it stands for, and the 64-bit form a stratum miner is sent.
//!
//! Specification sections 5.1, 5.4.3 and 5.5.1.

use thiserror::Error;

use super::u256::U256;

#[cfg(test)]
mod tests;

/// The number of bits of a target that the stratum `target` field keeps.
///
/// XMRig holds a 64-bit target and compares it against the most significant 64
/// bits of the hash, so the field carries `floor(target / 2^192)`. See
/// `docs/plans/bridge-miner-contract.md` section 5.
const STRATUM_TARGET_SHIFT: usize = 192;

/// The number of bits in `PoWLimit`, the largest valid target (specification
/// section 5.2).
const POW_LIMIT_BITS: u32 = 243;

/// `PoWLimit`, the largest target any block may have (specification section
/// 5.2): `2^243 - 1`.
pub fn pow_limit() -> U256 {
    (U256::one() << POW_LIMIT_BITS) - U256::one()
}

/// An `nBits` field, or a target, that no block may have.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum TargetError {
    /// Bit 23 of `nBits` is set, which specification section 5.5.1 forbids.
    #[error("nBits {0:#010x} has bit 23 set")]
    SignBitSet(u32),

    /// The target is zero, which specification section 5.5.1 forbids.
    #[error("nBits {0:#010x} expands to a zero target")]
    Zero(u32),

    /// The target is above `PoWLimit`, which specification section 5.5.1
    /// forbids.
    #[error("nBits {0:#010x} expands to a target above PoWLimit")]
    AboveLimit(u32),

    /// The target is below `2^192`, so its stratum form would be zero, which
    /// XMRig rejects. This means a difficulty above `2^64`.
    #[error("target {0:#x} is below 2^192 and has no stratum form")]
    NoStratumForm(U256),
}

/// Expands the compact `nBits` field of a block header into its target, and
/// applies the consensus rule of specification section 5.5.1.
pub fn to_target(n_bits: u32) -> Result<U256, TargetError> {
    // Specification section 5.5.1 takes the mantissa as `nBits mod 2^23` and
    // requires bit 23 to be zero, so a set bit 23 is rejected rather than
    // masked away: it would otherwise change the target silently.
    if n_bits & 0x0080_0000 != 0 {
        return Err(TargetError::SignBitSet(n_bits));
    }

    let size = n_bits >> 24;
    let mantissa = n_bits & 0x007f_ffff;

    if mantissa == 0 {
        return Err(TargetError::Zero(n_bits));
    }

    let target = if size <= 3 {
        // At most a 24-bit shift of a 23-bit mantissa, so this cannot overflow,
        // but it can reach zero, which the check below catches.
        U256::from(mantissa) >> (8 * (3 - size)) as usize
    } else {
        let shift = 8 * (size - 3) as usize;

        // The mantissa holds at most 23 significant bits. Anything shifted past
        // PoWLimit's 243 is out of range, and rejecting it here also keeps the
        // shift below inside 256 bits.
        if shift + bit_length(mantissa) > POW_LIMIT_BITS as usize {
            return Err(TargetError::AboveLimit(n_bits));
        }

        U256::from(mantissa) << shift
    };

    if target.is_zero() {
        return Err(TargetError::Zero(n_bits));
    }

    if target > pow_limit() {
        return Err(TargetError::AboveLimit(n_bits));
    }

    Ok(target)
}

/// The `target` field of a stratum job: the most significant 64 bits of
/// `target`, little-endian.
///
/// The truncation is downward, so a hash that meets this target also meets
/// `target` itself. See `docs/plans/bridge-miner-contract.md` section 5.
pub fn stratum_target(target: U256) -> Result<[u8; 8], TargetError> {
    let truncated = target >> STRATUM_TARGET_SHIFT;

    if truncated.is_zero() {
        return Err(TargetError::NoStratumForm(target));
    }

    Ok(truncated.low_u64().to_le_bytes())
}

/// Whether a proof-of-work hash meets a target.
///
/// Specification section 5.4.3: the hash read as a little-endian 256-bit
/// integer, as specification section 5.1 defines it, must be less than or equal
/// to the target. The boundary is inclusive, unlike the strict comparison a
/// stratum miner makes against the truncated target.
pub fn hash_meets_target(hash: &[u8; 32], target: U256) -> bool {
    U256::from_little_endian(hash) <= target
}

/// The number of significant bits in `value`.
fn bit_length(value: u32) -> usize {
    (u32::BITS - value.leading_zeros()) as usize
}
