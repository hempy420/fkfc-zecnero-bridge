//! Tests for the developer fee, against a real Mainnet template (height 4520,
//! fetched from zecnerod 1.0.0, with its one mempool transaction left out and
//! the merkle root set to the coinbase ID to match).

use super::*;
use crate::job::header::check_template;

const TEMPLATE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/data/mainnet-template-4520-coinbase-only.json"
));

/// The address the node's coinbase in [`TEMPLATE`] pays (a throwaway test key).
const MINER: &str = "N16QT74bUwZbzLDEUBucnLjtCTmfFwLY6Gs";

fn template() -> BlockTemplate {
    serde_json::from_str(TEMPLATE).unwrap()
}

#[test]
fn the_node_s_coinbase_id_is_recomputed_exactly() {
    let template = template();
    let coinbase = Coinbase::parse(&template.coinbase_txn.data.0).unwrap();

    assert_eq!(coinbase.txid(), template.coinbase_txn.hash.internal_order());
    assert_eq!(coinbase.serialize(), template.coinbase_txn.data.0);
    assert_eq!(coinbase.outputs.len(), 2);
}

#[test]
fn a_mainnet_address_decodes_to_the_script_the_node_pays() {
    let template = template();
    let coinbase = Coinbase::parse(&template.coinbase_txn.data.0).unwrap();

    assert_eq!(
        address_script(MINER, Network::Mainnet).unwrap(),
        coinbase.outputs[0].1
    );
}

#[test]
fn bad_addresses_are_refused() {
    assert!(address_script(MINER, Network::Testnet).is_err());
    assert!(address_script("N16QT74bUwZbzLDEUBucnLjtCTmfFwLY6Gt", Network::Mainnet).is_err());
    assert!(address_script("", Network::Mainnet).is_err());
    assert!(address_script("0OIl", Network::Mainnet).is_err());
}

#[test]
fn the_fee_comes_out_of_the_miner_s_output_and_the_total_is_kept() {
    let template = template();
    let fee_script = address_script(MINER, Network::Mainnet).unwrap();
    let before = Coinbase::parse(&template.coinbase_txn.data.0).unwrap();

    let changed = apply(&template, &fee_script, 5_000).unwrap();
    let after = Coinbase::parse(&changed.coinbase_txn.data.0).unwrap();

    let total = |c: &Coinbase| c.outputs.iter().map(|(v, _)| v).sum::<i64>();
    assert_eq!(total(&before), total(&after));
    assert_eq!(after.outputs.len(), 3);
    // 0.5% of 606_340_000 zatoshi.
    assert_eq!(after.outputs[2].0, 3_031_700);
    assert_eq!(after.outputs[0].0, 606_340_000 - 3_031_700);
    // The funding stream output is untouched.
    assert_eq!(after.outputs[1], before.outputs[1]);
    assert_eq!(fee_value(&changed, &fee_script), Some(3_031_700));

    // The changed template is self-consistent: ID, merkle root, target.
    assert_eq!(after.txid(), changed.coinbase_txn.hash.internal_order());
    check_template(&changed, Network::Mainnet).unwrap();
    assert_ne!(changed.default_roots.merkle_root, template.default_roots.merkle_root);
    assert_eq!(changed.block_commitments_hash, template.block_commitments_hash);
}

#[test]
fn a_wrong_node_hash_leaves_the_template_alone() {
    let mut template = template();
    template.coinbase_txn.hash = Hash32::from_internal_order([7; 32]);
    let fee_script = address_script(MINER, Network::Mainnet).unwrap();

    assert!(matches!(
        apply(&template, &fee_script, 5_000),
        Err(DevFeeError::TxidMismatch { .. })
    ));
}

#[test]
fn shielded_or_odd_coinbases_are_not_touched() {
    let template = template();
    let mut bytes = template.coinbase_txn.data.0.clone();
    *bytes.last_mut().unwrap() = 1;
    assert!(Coinbase::parse(&bytes).is_err());

    bytes = template.coinbase_txn.data.0.clone();
    bytes[0] = 4;
    assert!(Coinbase::parse(&bytes).is_err());

    assert!(Coinbase::parse(&template.coinbase_txn.data.0[..50]).is_err());
}

#[test]
fn the_fee_is_off_without_an_address_or_at_zero_and_capped_at_five_percent() {
    assert!(!DevFee::with_address(0.5, Network::Mainnet, "").active());
    assert!(!DevFee::with_address(0.0, Network::Mainnet, MINER).active());
    assert!(!DevFee::with_address(0.5, Network::Testnet, MINER).active());
    assert_eq!(DevFee::with_address(50.0, Network::Mainnet, MINER).ppm, 50_000);
    assert_eq!(DevFee::with_address(f64::NAN, Network::Mainnet, MINER).ppm, 0);

    let fee = DevFee::with_address(0.5, Network::Mainnet, MINER);
    assert!(fee.active());
    assert_eq!(fee.percent(), 0.5);
    fee.mark_broken();
    assert!(!fee.active());
    assert_eq!(fee.percent(), 0.0);
}

#[test]
fn built_in_address_is_a_mainnet_transparent_address() {
    assert!(address_script(FKFC_DEV_FEE_ADDRESS, Network::Mainnet).is_ok());
    assert!(address_script(FKFC_DEV_FEE_ADDRESS, Network::Testnet).is_err());
    assert!(DevFee::with_address(0.5, Network::Mainnet, FKFC_DEV_FEE_ADDRESS).active());
}
