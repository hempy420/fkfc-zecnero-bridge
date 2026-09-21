//! Tests for the work the bridge builds from a node's template.

use super::*;

use crate::config::NodeConfig;
use crate::job::header::tests::template;
use crate::node::template::SeedHash;

/// The seed height of the fixture's block, 4161 (specification section 5.4.2).
const FIXTURE_SEED_HEIGHT: u32 = 4096;

/// The genesis block's hash, which is the RandomX key of every block of the
/// first epoch. It is deliberately not zeros: the all-zero key of
/// specification section 5.4.2 is the genesis block's own and no other's.
const GENESIS_KEY: [u8; 32] = [0x6a; 32];

/// The hash of the block at height 2048, the key of the second epoch.
const SECOND_EPOCH_KEY: [u8; 32] = [0x20; 32];

/// The hash of the block at height 4096, the key of the third epoch.
const THIRD_EPOCH_KEY: [u8; 32] = [0x40; 32];

/// A client for a node that is not listening.
///
/// Most of these tests are answered from the cache or refused before any
/// request; the ones that do reach for the node are testing what happens when
/// it cannot be reached.
fn unused_node() -> NodeClient {
    NodeClient::new(&NodeConfig {
        // Port 1: nothing serves it, and a refused connection is immediate.
        rpc_url: "http://127.0.0.1:1".to_string(),
        rpc_user: Some("zecnero".to_string()),
        rpc_password: Some("test".to_string()),
        timeout_secs: 5,
        ..NodeConfig::default()
    })
    .expect("a user and a password are credentials")
}

#[tokio::test]
async fn a_node_seed_height_that_disagrees_refuses_the_template() {
    let mut template = template();
    template.seed_hash = Some(SeedHash([0xab; 32]));
    template.seed_height = Some(2048);

    let error = seed_hash(&unused_node(), &template, &mut HashMap::new())
        .await
        .expect_err("a key from the wrong epoch mines blocks that never land");

    assert!(
        matches!(
            error,
            BridgeError::SeedHeightMismatch {
                block: 4161,
                node: 2048,
                bridge: FIXTURE_SEED_HEIGHT,
            }
        ),
        "{error}",
    );

    // Both heights are in the message, or the operator cannot tell which side
    // is wrong.
    let message = error.to_string();
    assert!(
        message.contains("2048") && message.contains("4096"),
        "{message}"
    );
}

#[tokio::test]
async fn a_node_seed_height_that_agrees_gives_the_node_s_key() {
    let mut template = template();
    template.seed_hash = Some(SeedHash([0xab; 32]));
    template.seed_height = Some(FIXTURE_SEED_HEIGHT);

    // The chain agrees that this is the hash of the block at the seed height.
    let mut seeds = HashMap::from([(FIXTURE_SEED_HEIGHT, [0xab; 32])]);

    let key = seed_hash(&unused_node(), &template, &mut seeds)
        .await
        .unwrap();

    assert_eq!(key, [0xab; 32]);
}

#[tokio::test]
async fn a_key_that_is_not_the_seed_block_s_hash_refuses_the_template() {
    let mut template = template();
    template.seed_hash = Some(SeedHash([0xab; 32]));

    // What `getblockhash` said the block at this seed height hashes to. A key
    // is fixed for its whole epoch, so the two cannot both be right.
    let mut seeds = HashMap::from([(FIXTURE_SEED_HEIGHT, [0x11; 32])]);

    let error = seed_hash(&unused_node(), &template, &mut seeds)
        .await
        .expect_err("the node's key is not the seed block's hash");

    assert!(
        matches!(
            error,
            BridgeError::SeedHashMismatch {
                height: FIXTURE_SEED_HEIGHT,
                ..
            }
        ),
        "{error}",
    );

    // Both keys are in the message, or the operator cannot see which is which.
    let message = error.to_string();
    assert!(
        message.contains(&hex::encode([0xab; 32])) && message.contains(&hex::encode([0x11; 32])),
        "{message}",
    );
}

#[tokio::test]
async fn a_key_that_cannot_be_checked_is_used_unchecked() {
    let mut template = template();
    template.seed_hash = Some(SeedHash([0xab; 32]));
    template.seed_height = Some(FIXTURE_SEED_HEIGHT);

    // Nothing cached and no node to ask: the bridge warns and mines on, which
    // is the policy a `getblockhash` outage is meant to get.
    let mut seeds = HashMap::new();

    let key = seed_hash(&unused_node(), &template, &mut seeds)
        .await
        .expect("a check that cannot be made does not stop the bridge");

    assert_eq!(key, [0xab; 32]);

    // The unchecked key is not cached, so the next template checks again.
    assert_eq!(seeds.get(&FIXTURE_SEED_HEIGHT), None);
}

// Key selection, one test per height of the table of specification section
// 5.4.2. Height 0 is not among them: the all-zero key belongs to the genesis
// block alone, which the node produces and the bridge never mines
// (`docs/plans/bridge-node-contract.md` section 3, CLAUDE.md invariant 6), so
// the bridge has no branch that selects it and none is invented here to be
// tested. That `s(0) = 0` is asserted in `node::template::tests`.

/// The keys of the three epochs a test height can fall in, as the bridge
/// caches them by seed height.
fn cached_keys() -> HashMap<u32, [u8; 32]> {
    HashMap::from([
        (0, GENESIS_KEY),
        (2048, SECOND_EPOCH_KEY),
        (4096, THIRD_EPOCH_KEY),
    ])
}

/// The key the bridge selects for a block, out of a cache that holds a
/// different key for every seed height it could pick.
async fn selected_key(height: u32) -> [u8; 32] {
    let mut template = template();
    template.height = height;

    seed_hash(&unused_node(), &template, &mut cached_keys())
        .await
        .expect("the fixture carries no seed fields of its own")
}

#[tokio::test]
async fn block_1_keys_on_the_genesis_block_hash_and_not_on_zeros() {
    let key = selected_key(1).await;

    assert_eq!(key, GENESIS_KEY);
    assert_ne!(key, [0u8; 32]);
}

#[tokio::test]
async fn block_2112_keys_on_the_genesis_block_hash_and_not_on_zeros() {
    // The last block of the first epoch, and the one the vector generator of
    // `docs/plans/vectors.md` section 4 has had wrong.
    let key = selected_key(2112).await;

    assert_eq!(key, GENESIS_KEY);
    assert_ne!(key, [0u8; 32]);
}

#[tokio::test]
async fn block_2113_keys_on_the_block_at_height_2048() {
    assert_eq!(selected_key(2113).await, SECOND_EPOCH_KEY);
}

#[tokio::test]
async fn block_4160_keys_on_the_block_at_height_2048() {
    assert_eq!(selected_key(4160).await, SECOND_EPOCH_KEY);
}

#[tokio::test]
async fn block_4161_keys_on_the_block_at_height_4096() {
    assert_eq!(selected_key(4161).await, THIRD_EPOCH_KEY);
}
