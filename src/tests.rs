//! Tests for the work the bridge builds from a node's template.

use super::*;

use crate::config::NodeConfig;
use crate::job::header::tests::template;
use crate::node::template::SeedHash;

/// The seed height of the fixture's block, 4161 (specification section 5.4.2).
const FIXTURE_SEED_HEIGHT: u32 = 4096;

/// A client for a node that these tests never call: every one of them is
/// refused, or answered from the cache, before any request.
fn unused_node() -> NodeClient {
    NodeClient::new(&NodeConfig {
        rpc_user: Some("zecnero".to_string()),
        rpc_password: Some("test".to_string()),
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

    let mut seeds = HashMap::new();
    let key = seed_hash(&unused_node(), &template, &mut seeds)
        .await
        .unwrap();

    assert_eq!(key, [0xab; 32]);
    assert_eq!(seeds.get(&FIXTURE_SEED_HEIGHT), Some(&[0xab; 32]));
}

#[tokio::test]
async fn a_second_key_for_one_seed_height_refuses_the_template() {
    let mut template = template();
    template.seed_hash = Some(SeedHash([0xab; 32]));

    // The key the bridge already has for this epoch, from `getblockhash` or
    // from an earlier template. A key is fixed for its whole epoch, so the two
    // cannot both be right.
    let mut seeds = HashMap::from([(FIXTURE_SEED_HEIGHT, [0x11; 32])]);

    let error = seed_hash(&unused_node(), &template, &mut seeds)
        .await
        .expect_err("the node contradicted itself about the key");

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
}
