//! Tests for the template's field types and byte orders.

use super::*;

use crate::job::header::tests::{template, TEMPLATE_JSON};

// One test per row of the table of specification section 5.4.2, rather than
// one loop over all of them: a loop stops at the first row that breaks, and
// the rule these rows spell out has been written down wrongly more than once.

#[test]
fn the_seed_height_of_the_genesis_block_is_0() {
    assert_eq!(seed_height(0), 0);
}

#[test]
fn the_seed_height_of_block_1_is_0() {
    assert_eq!(seed_height(1), 0);
}

#[test]
fn the_seed_height_of_block_2112_is_0() {
    // The last height of the first epoch: `h <= E + L`, so still the genesis
    // block's hash, and not the all-zero key, which is height 0's alone.
    assert_eq!(seed_height(2112), 0);
}

#[test]
fn the_seed_height_of_block_2113_is_2048() {
    assert_eq!(seed_height(2113), 2048);
}

#[test]
fn the_seed_height_of_block_4160_is_2048() {
    assert_eq!(seed_height(4160), 2048);
}

#[test]
fn the_seed_height_of_block_4161_is_4096() {
    assert_eq!(seed_height(4161), 4096);
}

#[test]
fn the_seed_height_of_block_6209_is_6144() {
    assert_eq!(seed_height(6209), 6144);
}

#[test]
fn a_seed_block_is_never_less_than_64_below_the_block_it_keys() {
    // The key changes every 2048 blocks and is fixed 64 blocks before its
    // first use, so the seed block is never less than 64 below the tip the
    // template extends. That is what makes caching it safe under the
    // 20-block reorganization limit of specification section 8.1.
    for height in [2113u32, 4161, 6209, 100_001] {
        assert!(height - 1 - seed_height(height) >= 64, "at height {height}");
    }
}

#[test]
fn seed_heights_are_multiples_of_the_epoch_length() {
    for height in (1u32..20_000).step_by(37) {
        assert_eq!(seed_height(height) % SEED_EPOCH_BLOCKS, 0);
        assert!(seed_height(height) < height);
    }
}

#[test]
fn hashes_are_reversed_out_of_the_node_s_hex() {
    let display = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    let hash: Hash32 = serde_json::from_value(serde_json::json!(display)).unwrap();

    let mut expected = hex::decode(display).unwrap();
    expected.reverse();

    assert_eq!(hash.internal_order().as_slice(), expected.as_slice());
    assert_eq!(hash.display_hex(), display);
    assert_eq!(hash.to_string(), display);
}

#[test]
fn a_seed_hash_is_not_reversed() {
    // The one 32-byte field of the template that is already in the order
    // RandomX consumes (`docs/plans/bridge-node-contract.md` section 3).
    let hex_string = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    let seed: SeedHash = serde_json::from_value(serde_json::json!(hex_string)).unwrap();

    assert_eq!(seed.0.as_slice(), hex::decode(hex_string).unwrap());

    let hash: Hash32 = serde_json::from_value(serde_json::json!(hex_string)).unwrap();
    assert_ne!(seed.0, hash.internal_order());
}

#[test]
fn hashes_of_the_wrong_length_are_refused() {
    for bad in ["", "00", "00112233", &"ab".repeat(31), &"ab".repeat(33)] {
        assert!(serde_json::from_value::<Hash32>(serde_json::json!(bad)).is_err());
    }
}

#[test]
fn compact_and_expanded_targets_are_big_endian() {
    let bits: CompactDifficulty = serde_json::from_value(serde_json::json!("1e100000")).unwrap();
    assert_eq!(bits.0, 0x1e10_0000);

    let target: ExpandedTarget = serde_json::from_value(serde_json::json!(
        "0000000000000000000000000000000000000000000000000000000000000100"
    ))
    .unwrap();
    assert_eq!(target.0, U256::from(256u32));

    // Round trips, so a fixture written by the bridge is one the node would
    // have printed.
    assert_eq!(serde_json::to_value(bits).unwrap(), "1e100000");
}

#[test]
fn the_fixture_parses_and_keeps_the_fields_the_bridge_needs() {
    let template = template();

    assert_eq!(template.version, 4);
    assert_eq!(template.height, 4161);
    assert_eq!(template.bits.0, 0x1e10_0000);
    assert_eq!(template.transactions.len(), 2);
    assert_eq!(template.size_limit, 2_000_000);
    assert_eq!(template.submit_old, Some(true));
    assert!(template.long_poll_id.is_some());

    // The node extension of `docs/plans/bridge-node-contract.md` section 3 is
    // absent until M2, and the bridge must cope.
    assert_eq!(template.seed_hash, None);
    assert_eq!(template.seed_height, None);
}

#[test]
fn a_template_without_a_size_limit_is_refused() {
    // Skipping the size check for a node that did not say what its limit is
    // would hide the one thing the check is for.
    let mut value: serde_json::Value = serde_json::from_str(TEMPLATE_JSON).unwrap();
    value.as_object_mut().unwrap().remove("sizelimit");

    let error = serde_json::from_value::<BlockTemplate>(value)
        .expect_err("a template without a size limit is not usable");

    assert!(error.to_string().contains("sizelimit"), "{error}");
}

#[test]
fn unknown_template_fields_are_ignored() {
    // The fixture already carries fields the bridge does not read, such as
    // `mutable` and `sigoplimit`. A node that adds another must not break it.
    let mut value: serde_json::Value = serde_json::from_str(TEMPLATE_JSON).unwrap();
    value["somethingnew"] = serde_json::json!({ "added": "by a later node" });

    let template: BlockTemplate = serde_json::from_value(value).unwrap();

    assert_eq!(template.height, 4161);
}

#[test]
fn the_seed_fields_are_read_when_the_node_has_them() {
    let mut value: serde_json::Value = serde_json::from_str(TEMPLATE_JSON).unwrap();
    value["seedhash"] = serde_json::json!("ff".repeat(32));
    value["seedheight"] = serde_json::json!(4096);

    let template: BlockTemplate = serde_json::from_value(value).unwrap();

    assert_eq!(template.seed_hash, Some(SeedHash([0xff; 32])));
    assert_eq!(template.seed_height, Some(seed_height(template.height)));
}

#[test]
fn a_template_without_algo_is_rx_zecnero() {
    // A node that predates NU2 sends no `algo`: its work is RandomX v1.
    let template = template();
    assert_eq!(template.algo, None);
    assert_eq!(template.algorithm(), Ok(Algorithm::V1));
}

#[test]
fn the_template_s_algo_is_read_as_the_node_sends_it() {
    for (name, algorithm) in [
        ("rx/zecnero", Algorithm::V1),
        ("rx/zecnero2", Algorithm::V2),
    ] {
        let mut json: serde_json::Value = serde_json::from_str(TEMPLATE_JSON).unwrap();
        json["algo"] = name.into();
        let template: BlockTemplate = serde_json::from_value(json).unwrap();

        assert_eq!(template.algo.as_deref(), Some(name));
        assert_eq!(template.algorithm(), Ok(algorithm));
        assert!(
            crate::job::header::check_template(&template, crate::config::Network::Mainnet).is_ok()
        );
    }
}

#[test]
fn a_template_with_an_algo_the_bridge_does_not_know_is_refused() {
    let mut json: serde_json::Value = serde_json::from_str(TEMPLATE_JSON).unwrap();
    json["algo"] = "rx/zecnero3".into();
    let template: BlockTemplate = serde_json::from_value(json).unwrap();

    assert_eq!(template.algorithm(), Err("rx/zecnero3".to_string()));
    let error =
        crate::job::header::check_template(&template, crate::config::Network::Mainnet).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the template's algo \"rx/zecnero3\" is not rx/zecnero or rx/zecnero2: update the bridge"
    );
}
