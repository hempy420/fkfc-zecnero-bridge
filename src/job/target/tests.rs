//! Tests for `nBits` expansion and the stratum target form.

use super::*;

/// The genesis target of specification section 5.2.
fn genesis_target() -> U256 {
    U256::one() << 236usize
}

#[test]
fn spec_compact_values_expand() {
    // Specification section 5.5.1, note: ToCompact(GenesisTarget) = 0x1e100000
    // and ToCompact(PoWLimit) = 0x1f07ffff, the second slightly below PoWLimit
    // because the compact form discards low bits.
    assert_eq!(to_target(0x1e10_0000).unwrap(), genesis_target());

    let pow_limit_compact = to_target(0x1f07_ffff).unwrap();
    assert_eq!(pow_limit_compact, U256::from(0x0007_ffffu32) << 224usize);
    assert!(pow_limit_compact < pow_limit());
    assert!(pow_limit_compact > pow_limit() - (U256::one() << 225usize));
}

#[test]
fn small_exponents_shift_right() {
    // The `s <= 3` branch of specification section 5.5.1.
    assert_eq!(to_target(0x0112_3456).unwrap(), U256::from(0x12u32));
    assert_eq!(to_target(0x0200_8000).unwrap(), U256::from(0x80u32));
    assert_eq!(to_target(0x0312_3456).unwrap(), U256::from(0x0012_3456u32));
    assert_eq!(to_target(0x0400_1234).unwrap(), U256::from(0x0012_3400u32));
}

#[test]
fn sign_bit_is_rejected_not_masked() {
    // Bit 23 set. Masking it away would give 0x123456 << 8 instead of an error.
    assert_eq!(
        to_target(0x0492_3456),
        Err(TargetError::SignBitSet(0x0492_3456))
    );
}

#[test]
fn zero_targets_are_rejected() {
    assert_eq!(to_target(0x0000_0000), Err(TargetError::Zero(0x0000_0000)));
    assert_eq!(to_target(0x0100_0000), Err(TargetError::Zero(0x0100_0000)));

    // A mantissa shifted entirely off the bottom by the `s <= 3` branch.
    assert_eq!(to_target(0x0000_00ff), Err(TargetError::Zero(0x0000_00ff)));
}

#[test]
fn targets_above_pow_limit_are_rejected() {
    // One bit of mantissa more than 0x1f07ffff, which is about 2^247.
    assert_eq!(
        to_target(0x1f7f_ffff),
        Err(TargetError::AboveLimit(0x1f7f_ffff))
    );

    // An exponent large enough that the shift alone would leave 256 bits.
    assert_eq!(
        to_target(0x2001_0000),
        Err(TargetError::AboveLimit(0x2001_0000))
    );
    assert_eq!(
        to_target(0xff01_0000),
        Err(TargetError::AboveLimit(0xff01_0000))
    );
}

#[test]
fn stratum_target_matches_the_contract_fixtures() {
    // docs/plans/bridge-miner-contract.md section 5.
    assert_eq!(
        hex::encode(stratum_target(genesis_target()).unwrap()),
        "0000000000100000"
    );
    assert_eq!(
        hex::encode(stratum_target(to_target(0x1f07_ffff).unwrap()).unwrap()),
        "00000000ffff0700"
    );
}

#[test]
fn stratum_target_is_the_top_64_bits_little_endian() {
    // What XMRig does with the field: `Job::setTarget`'s 8-byte arm reads it as
    // a little-endian u64, and the worker compares it with the top 8 bytes of
    // the hash.
    for target in [
        genesis_target(),
        to_target(0x1f07_ffff).unwrap(),
        pow_limit(),
        U256::one() << 192usize,
    ] {
        let field = stratum_target(target).unwrap();
        assert_eq!(u64::from_le_bytes(field), (target >> 192usize).low_u64());
    }
}

#[test]
fn a_target_below_two_to_the_192_has_no_stratum_form() {
    let target = (U256::one() << 192usize) - U256::one();

    assert_eq!(
        stratum_target(target),
        Err(TargetError::NoStratumForm(target))
    );
}

#[test]
fn hashes_are_compared_little_endian_and_the_boundary_is_inclusive() {
    let target = genesis_target();

    // 2^236 little-endian: the byte holding bit 236 is byte 29, bit 4.
    let mut equal = [0u8; 32];
    equal[29] = 0x10;
    assert_eq!(U256::from_little_endian(&equal), target);

    // Specification section 5.4.3 is `<=`, so an equal hash meets the target.
    assert!(hash_meets_target(&equal, target));

    let mut above = equal;
    above[0] = 0x01;
    assert!(!hash_meets_target(&above, target));

    let mut below = equal;
    below[29] = 0x0f;
    below[0] = 0xff;
    assert!(hash_meets_target(&below, target));

    // A hash that is large in display order but small as a little-endian
    // integer: the leading bytes are the least significant ones.
    let mut low = [0u8; 32];
    low[0] = 0xff;
    low[1] = 0xff;
    assert!(hash_meets_target(&low, target));
}
