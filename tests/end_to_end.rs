//! End to end: a mock node, the bridge, and a scripted miner.
//!
//! This is the test that would catch the bridge submitting work it should not,
//! or submitting a block that is not the one the miner hashed.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use zecnero_bridge::config::{Config, MiningConfig, Network, NodeConfig, StratumConfig};
use zecnero_bridge::error::{BridgeError, EXIT_SYNCING, EXIT_UNREACHABLE};
use zecnero_bridge::job::target::{hash_meets_target, regtest_pow_limit};
use zecnero_bridge::job::u256::U256;
use zecnero_bridge::node::{NodeClient, TESTNET_GENESIS_HASH};
use zecnero_bridge::pow::{build_cache, build_vm};
use zecnero_bridge::stratum::messages::Algorithm;

/// The template fixture, the same one the unit tests use.
const TEMPLATE_JSON: &str = include_str!("data/template.json");

/// The hash of the seed block at height 4096, as `getblockhash` prints it.
const SEED_BLOCK_HASH_DISPLAY: &str =
    "00000000000000000123456789abcdef0123456789abcdef0123456789abcdef";

/// A hash that meets any target: zero as a little-endian integer. No RandomX
/// hash is zero, so the bridge refuses it as a claim it cannot reproduce.
const WINNING_RESULT: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// A hash that meets no target a Zecnero chain can have.
const LOSING_RESULT: &str = "00000000000000000000000000000000000000000000000000000000000000ff";

/// The blocks a mock node was asked to accept.
type Submitted = Arc<Mutex<Vec<String>>>;

#[tokio::test]
async fn a_miner_logs_in_hashes_and_the_bridge_submits_the_block() {
    let (node_addr, submitted) = regtest_node(MockNodeOptions::default()).await;
    let stratum_addr = bridge(node_addr).await;

    let mut miner = Miner::connect(stratum_addr).await;
    let job = miner.login().await;

    // The job is the one of `docs/plans/bridge-miner-contract.md` section 3.
    assert_eq!(job["algo"], "rx/zecnero");
    assert_eq!(job["height"], 4161);

    let blob = job["blob"].as_str().unwrap().to_string();
    assert_eq!(blob.len(), 280, "the blob is 140 bytes");

    // Bytes 108 to 111 are zero, or XMRig would switch to nicehash mode and
    // cut its nonce range to 2^24 without saying so.
    assert_eq!(&blob[216..224], "00000000");

    // Bytes 112 to 139 are this connection's extra nonce, and are not zero.
    assert_ne!(&blob[224..280], &"0".repeat(56));

    // The seed hash is the `getblockhash` result reversed: the node prints in
    // display order, RandomX consumes the other (specification section 5.4.2).
    let mut seed = hex::decode(SEED_BLOCK_HASH_DISPLAY).unwrap();
    seed.reverse();
    assert_eq!(job["seed_hash"], hex::encode(&seed));

    // A share that does not meet the target is rejected, and nothing reaches
    // the node.
    let job_id = job["job_id"].as_str().unwrap().to_string();
    let reply = miner.submit(&job_id, "02000000", LOSING_RESULT).await;

    assert_eq!(reply["error"]["message"], "Low difficulty share");
    assert!(reply["result"].is_null());
    assert!(
        submitted.lock().unwrap().is_empty(),
        "a losing share must not reach the node",
    );

    // A share whose RandomX hash meets it is accepted, and the node gets the
    // block.
    let (nonce, hash) = mine(&job, regtest_block);
    let reply = miner.submit(&job_id, &nonce, &hex::encode(hash)).await;

    assert_eq!(reply["result"]["status"], "OK", "{reply}");
    assert!(reply["error"].is_null());

    let block = wait_for_a_block(&submitted).await;

    // The block is the header the miner hashed, with its nonce at offset 108
    // and the bridge's extra nonce untouched, then the empty solution and the
    // template's own transactions.
    assert_eq!(&block[..216], &blob[..216], "the header before the nonce");
    assert_eq!(&block[216..224], nonce, "the miner's nonce at 108");
    assert_eq!(&block[224..280], &blob[224..280], "the extra nonce");
    assert_eq!(&block[280..282], "00", "an empty solution");
    assert_eq!(&block[282..284], "03", "three transactions");

    let template: Value = serde_json::from_str(TEMPLATE_JSON).unwrap();
    assert!(block.ends_with(template["transactions"][1]["data"].as_str().unwrap()));
    assert!(block.contains(template["coinbasetxn"]["data"].as_str().unwrap()));
}

#[tokio::test]
async fn a_claimed_hash_the_bridge_cannot_reproduce_is_refused_and_never_submitted() {
    let (node_addr, submitted) = mock_node().await;
    let stratum_addr = bridge(node_addr).await;

    let mut miner = Miner::connect(stratum_addr).await;
    let job = miner.login().await;
    assert_eq!(job["target"], "0000000000100000");

    // A zero hash meets every target, so every check that needs no hashing
    // passes. It is not the RandomX hash of the job's blob with any of these
    // nonces: each share is refused, the fifth bad one in a row closes the
    // connection, and nothing reaches the node.
    let job_id = job["job_id"].as_str().unwrap().to_string();

    for nonce in ["01000000", "02000000", "03000000", "04000000", "05000000"] {
        let reply = miner.submit(&job_id, nonce, WINNING_RESULT).await;
        assert_eq!(reply["error"]["message"], "Invalid share");
    }

    assert!(
        miner.closed().await,
        "the fifth bad share in a row closes the connection",
    );

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        submitted.lock().unwrap().is_empty(),
        "a hash the bridge did not reproduce must not reach the node",
    );
}

#[tokio::test]
async fn a_second_block_from_one_template_is_not_submitted() {
    let (node_addr, submitted) = regtest_node(MockNodeOptions::default()).await;
    let stratum_addr = bridge(node_addr).await;

    let mut miner = Miner::connect(stratum_addr).await;
    let job = miner.login().await;
    let job_id = job["job_id"].as_str().unwrap().to_string();

    // Two nonces whose hashes both meet Regtest's target: two blocks at the
    // same height, from the same template.
    let (first, first_hash) = mine(&job, regtest_block);
    let (second, second_hash) = mine_from(&job, nonce_after(&first), regtest_block);

    let reply = miner
        .submit(&job_id, &first, &hex::encode(first_hash))
        .await;
    assert_eq!(reply["result"]["status"], "OK", "{reply}");
    let reply = miner
        .submit(&job_id, &second, &hex::encode(second_hash))
        .await;
    assert_eq!(reply["result"]["status"], "OK", "{reply}");

    // Only the first went to the node.
    let block = wait_for_a_block(&submitted).await;
    assert_eq!(&block[216..224], first);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(submitted.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_share_difficulty_gives_shares_that_are_accepted_and_not_submitted() {
    // The fixture's network target is 2^236, which XMRig shows as difficulty
    // 2^20. A share difficulty of 16 is far easier, and takes about 16 hashes.
    let (node_addr, submitted) = mock_node().await;
    let stratum_addr = bridge_with(node_addr, 3600, Some(16)).await;

    let mut miner = Miner::connect(stratum_addr).await;
    let job = miner.login().await;

    // The job carries the share target, which XMRig reads back as the share
    // difficulty: 0xffffffffffffffff / target.
    let target = u64::from_le_bytes(
        hex::decode(job["target"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap(),
    );
    assert_eq!(target, u64::MAX / 16);
    assert_eq!(u64::MAX / target, 16);

    // A hash under the share target and over the network target: a share, not
    // a block.
    let share_target = zecnero_bridge::job::share_target(U256::one() << 236usize, Some(16));
    let (nonce, hash) = mine(&job, |hash| hash_meets_target(hash, share_target));
    let job_id = job["job_id"].as_str().unwrap().to_string();

    let reply = miner.submit(&job_id, &nonce, &hex::encode(hash)).await;
    assert_eq!(reply["result"]["status"], "OK", "{reply}");
    assert!(reply["error"].is_null());

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        submitted.lock().unwrap().is_empty(),
        "a share that is not a block must not reach the node",
    );

    // A hash over the share target is still refused.
    let reply = miner.submit(&job_id, "07000000", LOSING_RESULT).await;
    assert_eq!(reply["error"]["message"], "Low difficulty share");
}

#[tokio::test]
async fn a_share_for_an_unknown_job_is_rejected() {
    let (node_addr, submitted) = mock_node().await;
    let stratum_addr = bridge(node_addr).await;

    let mut miner = Miner::connect(stratum_addr).await;
    miner.login().await;

    let reply = miner.submit("not a job", "01000000", WINNING_RESULT).await;

    assert_eq!(reply["error"]["message"], "Invalid job id");
    assert!(submitted.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_submit_before_a_login_is_refused() {
    let (node_addr, _submitted) = mock_node().await;
    let stratum_addr = bridge(node_addr).await;

    let mut miner = Miner::connect(stratum_addr).await;
    let reply = miner.submit("1", "01000000", WINNING_RESULT).await;

    assert_eq!(reply["error"]["message"], "Unauthenticated");
}

#[tokio::test]
async fn two_miners_are_given_different_extra_nonces_for_one_template() {
    let (node_addr, _submitted) = mock_node().await;
    let stratum_addr = bridge(node_addr).await;

    let mut first = Miner::connect(stratum_addr).await;
    let mut second = Miner::connect(stratum_addr).await;

    let one = first.login().await;
    let two = second.login().await;

    let one_blob = one["blob"].as_str().unwrap();
    let two_blob = two["blob"].as_str().unwrap();

    // Same template, so everything up to the nonce field matches.
    assert_eq!(&one_blob[..216], &two_blob[..216]);

    // Different extra nonce, so they do not search the same space.
    assert_ne!(&one_blob[224..], &two_blob[224..]);
    assert_ne!(one["job_id"], two["job_id"]);
}

#[tokio::test]
async fn a_new_tip_pushes_a_job_and_retires_the_old_one() {
    let (node_addr, submitted) = regtest_node(MockNodeOptions::default()).await;
    let stratum_addr = bridge_polling_every(node_addr, 1).await;

    let mut miner = Miner::connect(stratum_addr).await;
    let first = miner.login().await;
    let first_id = first["job_id"].as_str().unwrap().to_string();

    // The mock node extends a different tip from its second template on, so
    // the bridge pushes new work without being asked.
    let second = miner.next_job().await;

    assert_ne!(second["job_id"], first["job_id"]);
    assert_ne!(second["blob"], first["blob"]);
    assert_eq!(second["algo"], "rx/zecnero");

    // Work for the replaced tip is refused, and told apart from a job that
    // never existed.
    let reply = miner.submit(&first_id, "01000000", WINNING_RESULT).await;

    assert_eq!(reply["error"]["message"], "Job not found");
    assert!(submitted.lock().unwrap().is_empty());

    // The new job still wins blocks.
    let second_id = second["job_id"].as_str().unwrap().to_string();
    let (nonce, hash) = mine(&second, regtest_block);
    let reply = miner.submit(&second_id, &nonce, &hex::encode(hash)).await;

    assert_eq!(reply["result"]["status"], "OK", "{reply}");
    wait_for_a_block(&submitted).await;
}

#[tokio::test]
async fn a_rejected_proposal_fails_the_template_check() {
    // `--check-template` is the gate of `docs/plans/bridge-node-contract.md`
    // section 9: if it reported a rejection as success it would certify a
    // header serialization the node will not take.
    let reason = "bad-txnmrklroot";
    let (node_addr, _submitted) = mock_node_with(MockNodeOptions {
        rejection: Some(reason),
        ..MockNodeOptions::default()
    })
    .await;

    let config = Config {
        node: node_config(node_addr),
        ..Config::default()
    };

    let error = zecnero_bridge::check_template(&config)
        .await
        .expect_err("a rejected proposal is not a successful check");

    // The operator has to be able to read why the node refused the block.
    assert!(error.to_string().contains(reason), "{error}");
}

#[tokio::test]
async fn an_accepted_proposal_passes_the_template_check() {
    let (node_addr, _submitted) = mock_node().await;

    let config = Config {
        node: node_config(node_addr),
        // the mock coinbase is not a real transaction, so the dev fee block can't be built from it
        mining: MiningConfig {
            dev_fee_percent: 0.0,
            ..MiningConfig::default()
        },
        ..Config::default()
    };

    zecnero_bridge::check_template(&config).await.unwrap();
}

#[tokio::test]
async fn a_regtest_template_passes_the_check_on_regtest() {
    // The seam this exists for: until the limit became per network, no Regtest
    // template could be checked at all, because `0x207fffff` is above the
    // PoWLimit of specification section 5.2.
    let (node_addr, _submitted) = mock_node_with(MockNodeOptions {
        template_target: TemplateTarget::Regtest,
        chain: MockChain::Regtest,
        ..MockNodeOptions::default()
    })
    .await;

    // Taken from the node, and also when the configuration names it.
    for network in [None, Some(Network::Regtest)] {
        let config = Config {
            node: NodeConfig {
                network,
                ..node_config(node_addr)
            },
            ..Config::default()
        };

        zecnero_bridge::check_template(&config).await.unwrap();
    }
}

#[tokio::test]
async fn a_regtest_template_is_refused_on_mainnet() {
    // A node on the wrong network, or a configuration that names the wrong
    // one, must not get an easier target past the check.
    let (node_addr, _submitted) = mock_node_with(MockNodeOptions {
        template_target: TemplateTarget::Regtest,
        ..MockNodeOptions::default()
    })
    .await;

    let config = Config {
        node: node_config(node_addr),
        ..Config::default()
    };

    assert_eq!(
        config.node.network, None,
        "the network is the node's: Mainnet"
    );

    let error = zecnero_bridge::check_template(&config)
        .await
        .expect_err("Regtest's nBits is not valid on Mainnet");

    assert!(error.to_string().contains("0x207fffff"), "{error}");
}

#[tokio::test]
async fn a_template_above_the_pow_limit_is_refused_on_every_specified_network() {
    // Specification section 5.5.1 on the networks the specification describes,
    // which the Regtest limit must not have loosened.
    for chain in [MockChain::Mainnet, MockChain::Testnet] {
        let (node_addr, _submitted) = mock_node_with(MockNodeOptions {
            template_target: TemplateTarget::AbovePowLimit,
            chain,
            ..MockNodeOptions::default()
        })
        .await;

        let config = Config {
            node: node_config(node_addr),
            ..Config::default()
        };

        let error = zecnero_bridge::check_template(&config)
            .await
            .expect_err("a target above PoWLimit is valid on no specified network");

        assert!(error.to_string().contains("0x1f7fffff"), "{error}");
    }
}

#[tokio::test]
async fn long_polling_against_a_node_without_a_longpollid_still_paces_itself() {
    // Without a `longpollid` the node answers at once, so the bridge has to
    // fall back to the poll interval rather than spinning on it.
    let (node_addr, _submitted, counts) = mock_node_counting(MockNodeOptions {
        without_long_poll_id: true,
        ..MockNodeOptions::default()
    })
    .await;

    let listen_addr = free_port().await;
    let config = Config {
        node: node_config(node_addr),
        network: None,
        mining: MiningConfig {
            long_poll: true,
            poll_interval_secs: 60,
            retry_interval_secs: 1,
            ..MiningConfig::default()
        },
        stratum: StratumConfig {
            listen_addr,
            ..StratumConfig::default()
        },
        ..Config::default()
    };

    tokio::spawn(async move {
        zecnero_bridge::run(config).await.unwrap();
    });

    // One template is enough to serve work, and the miner gets it.
    let mut miner = Miner::connect(listen_addr).await;
    miner.login().await;

    tokio::time::sleep(Duration::from_millis(500)).await;

    let asked = counts.templates();
    assert!(
        asked <= 2,
        "the bridge asked for {asked} templates in half a second",
    );
}

#[tokio::test]
async fn a_node_whose_seedhash_is_byte_reversed_is_refused() {
    // The failure the cross-check exists for: the node sends the seed block's
    // hash in display order, the same in every template, so it never
    // contradicts itself. Only the chain shows the key is wrong.
    let (node_addr, _submitted, counts) = mock_node_counting(MockNodeOptions {
        seed_hash: SeedHashAnswer::Reversed,
        ..MockNodeOptions::default()
    })
    .await;
    let stratum_addr = bridge_polling_every(node_addr, 1).await;

    // Several templates, each one refused, and each one the same wrong key.
    counts.wait_for_templates(3).await;

    let mut miner = Miner::connect(stratum_addr).await;
    let job = miner.try_login().await;

    assert!(job.is_none(), "work issued under a reversed key: {job:?}");

    // The chain was asked once, and its answer, not the node's, is what every
    // later template was held to.
    assert_eq!(counts.block_hashes(), 1);
}

#[tokio::test]
async fn a_node_whose_seedhash_is_some_other_key_is_refused() {
    let (node_addr, _submitted, counts) = mock_node_counting(MockNodeOptions {
        seed_hash: SeedHashAnswer::Wrong,
        ..MockNodeOptions::default()
    })
    .await;
    let stratum_addr = bridge_polling_every(node_addr, 1).await;

    counts.wait_for_templates(2).await;

    let mut miner = Miner::connect(stratum_addr).await;
    let job = miner.try_login().await;

    assert!(job.is_none(), "work issued under a wrong key: {job:?}");
    assert_eq!(counts.block_hashes(), 1);
}

#[tokio::test]
async fn a_correct_seedhash_is_checked_once_per_epoch() {
    let (node_addr, _submitted, counts) = mock_node_counting(MockNodeOptions {
        seed_hash: SeedHashAnswer::Correct,
        ..MockNodeOptions::default()
    })
    .await;
    let stratum_addr = bridge_polling_every(node_addr, 1).await;

    let mut miner = Miner::connect(stratum_addr).await;
    let first = miner.login().await;

    let mut key = hex::decode(SEED_BLOCK_HASH_DISPLAY).unwrap();
    key.reverse();
    assert_eq!(first["seed_hash"], hex::encode(&key));
    assert_eq!(first["height"], 4161);

    // The next template is for another height in the same epoch. Its job
    // arriving means the bridge has checked its key, from the cache.
    let second = miner.next_job().await;

    assert_eq!(second["height"], 4162);
    assert_eq!(second["seed_hash"], hex::encode(&key));
    assert_eq!(
        counts.block_hashes(),
        1,
        "one getblockhash per seed epoch, none per template",
    );
}

#[tokio::test]
async fn a_cross_check_the_node_cannot_answer_still_issues_work() {
    // The policy chosen over failing closed: a `getblockhash` outage must not
    // stop mining, so the node's key is used unchecked. The key here is the
    // reversed one, to show that it really is used as sent rather than
    // corrected or dropped.
    let (node_addr, _submitted, counts) = mock_node_counting(MockNodeOptions {
        seed_hash: SeedHashAnswer::Reversed,
        block_hash_fails: true,
        ..MockNodeOptions::default()
    })
    .await;
    let stratum_addr = bridge(node_addr).await;

    let mut miner = Miner::connect(stratum_addr).await;
    let job = miner.login().await;

    assert_eq!(job["seed_hash"], SEED_BLOCK_HASH_DISPLAY);
    assert!(counts.block_hashes() >= 1, "the check was attempted");
}

#[tokio::test]
async fn the_network_comes_from_the_node_s_chain_and_genesis() {
    // `zecnerod` says `test` on Regtest as well as the Testnet, so the
    // genesis block tells them apart.
    for (chain, expected) in [
        (MockChain::Mainnet, Network::Mainnet),
        (MockChain::Testnet, Network::Testnet),
        (MockChain::Regtest, Network::Regtest),
    ] {
        let (node_addr, _submitted) = mock_node_with(MockNodeOptions {
            chain,
            ..MockNodeOptions::default()
        })
        .await;

        let node = NodeClient::new(&node_config(node_addr)).unwrap();
        let network = zecnero_bridge::connect(&node, None).await.unwrap();

        assert_eq!(network, expected);
        assert_eq!(node.network(), Some(expected));
    }
}

#[tokio::test]
async fn a_configured_network_the_node_is_not_on_stops_the_bridge() {
    let (node_addr, _submitted) = mock_node_with(MockNodeOptions {
        chain: MockChain::Regtest,
        ..MockNodeOptions::default()
    })
    .await;

    let config = Config {
        node: NodeConfig {
            network: Some(Network::Testnet),
            ..node_config(node_addr)
        },
        ..Config::default()
    };

    let error = zecnero_bridge::check_template(&config).await.unwrap_err();

    assert!(matches!(
        error,
        BridgeError::NetworkMismatch {
            configured: Network::Testnet,
            node: Network::Regtest,
        }
    ));
    assert!(error.to_string().contains("remove node.network"), "{error}");
    assert_eq!(error.exit_code(), 1);

    // The run mode stops too, rather than waiting on a node that will never
    // be on the right network.
    let run = tokio::time::timeout(
        Duration::from_secs(5),
        zecnero_bridge::run(Config {
            stratum: StratumConfig {
                listen_addr: free_port().await,
                ..StratumConfig::default()
            },
            ..config
        }),
    )
    .await
    .expect("the bridge stops at once");

    assert!(matches!(run, Err(BridgeError::NetworkMismatch { .. })));
}

#[tokio::test]
async fn the_template_check_on_a_syncing_node_says_how_far_it_is() {
    let (node_addr, _submitted) = mock_node_with(MockNodeOptions {
        failing_templates: usize::MAX,
        ..MockNodeOptions::default()
    })
    .await;

    let config = Config {
        node: node_config(node_addr),
        ..Config::default()
    };

    let error = zecnero_bridge::check_template(&config).await.unwrap_err();

    assert_eq!(
        error.to_string(),
        "Node is still syncing: height 4160 / 5000 (83%). Wait, then run --check-template again.",
    );
    assert_eq!(error.exit_code(), EXIT_SYNCING);
}

#[tokio::test]
async fn the_template_check_on_a_synced_node_waiting_for_its_mempool_says_so() {
    // `zecnerod` refuses templates for a minute or two after it reaches the
    // tip, until its mempool starts.
    let (node_addr, _submitted) = mock_node_with(MockNodeOptions {
        failing_templates: usize::MAX,
        at_tip: true,
        ..MockNodeOptions::default()
    })
    .await;

    let config = Config {
        node: node_config(node_addr),
        ..Config::default()
    };

    let error = zecnero_bridge::check_template(&config).await.unwrap_err();

    assert_eq!(
        error.to_string(),
        "Node synced, waiting for the mempool to start (height 5000). Wait, then run \
         --check-template again.",
    );
    assert_eq!(error.exit_code(), EXIT_SYNCING);
}

#[tokio::test]
async fn the_template_check_on_a_node_that_is_not_running_says_to_start_it() {
    let config = Config {
        node: node_config(free_port().await),
        ..Config::default()
    };

    let error = zecnero_bridge::check_template(&config).await.unwrap_err();
    let message = error.to_string();

    assert!(
        message.starts_with("Can't reach zecnerod at http://127.0.0.1:"),
        "{message}"
    );
    assert!(
        message.ends_with(&format!(
            "Start it, with listen_addr = \"{}\" under [rpc] in zecnerod.toml.",
            config
                .node
                .rpc_url
                .trim_start_matches("http://")
                .trim_end_matches('/'),
        )),
        "{message}",
    );
    assert!(!message.contains('\n'));
    assert_eq!(error.exit_code(), EXIT_UNREACHABLE);
}

#[tokio::test]
async fn the_template_check_on_a_node_without_a_miner_address_names_the_setting() {
    let (node_addr, _submitted) = mock_node_with(MockNodeOptions {
        no_miner_address: true,
        ..MockNodeOptions::default()
    })
    .await;

    let config = Config {
        node: node_config(node_addr),
        ..Config::default()
    };

    let error = zecnero_bridge::check_template(&config).await.unwrap_err();

    assert_eq!(
        error.to_string(),
        "The node has no miner address: set miner_address under [mining] in zecnerod.toml \
         (for example miner_address = \"nm...\") and restart zecnerod",
    );
    assert_eq!(error.exit_code(), 1);
}

#[tokio::test]
async fn the_bridge_waits_for_a_syncing_node_instead_of_exiting() {
    // The tester's bridge exited on `mempool is not active`, and a retry a few
    // seconds later worked.
    let (node_addr, _submitted, counts) = mock_node_counting(MockNodeOptions {
        failing_templates: 2,
        ..MockNodeOptions::default()
    })
    .await;
    let stratum_addr = bridge(node_addr).await;

    let mut miner = Miner::connect(stratum_addr).await;
    let job = miner.login().await;

    assert_eq!(job["height"], 4161);
    assert_eq!(counts.failed_templates(), 2);
}

#[tokio::test]
async fn a_node_with_cookie_authentication_off_needs_no_credentials() {
    let (node_addr, _submitted, counts) = mock_node_counting(MockNodeOptions::default()).await;

    let config = Config {
        node: NodeConfig {
            rpc_url: format!("http://{node_addr}"),
            cookie_path: Some(temp_path("no-cookie").join(".cookie")),
            timeout_secs: 5,
            ..NodeConfig::default()
        },
        mining: MiningConfig {
            dev_fee_percent: 0.0,
            ..MiningConfig::default()
        },
        ..Config::default()
    };

    zecnero_bridge::check_template(&config).await.unwrap();

    assert!(counts.requests() > 0);
    assert_eq!(
        counts.authorized(),
        0,
        "no Authorization header without credentials"
    );
}

#[tokio::test]
async fn a_cookie_written_after_the_bridge_started_is_picked_up() {
    // The bridge may start before the node, which writes its cookie when its
    // RPC server starts. The first call is refused, and the retry reads it.
    let (node_addr, _submitted, counts) = mock_node_counting(MockNodeOptions {
        required_auth: Some(("__cookie__", "c2VjcmV0")),
        ..MockNodeOptions::default()
    })
    .await;

    let dir = temp_path("late-cookie");
    let cookie = dir.join(".cookie");
    let config = Config {
        node: NodeConfig {
            rpc_url: format!("http://{node_addr}"),
            cookie_path: Some(cookie.clone()),
            timeout_secs: 5,
            ..NodeConfig::default()
        },
        ..Config::default()
    };

    let node = NodeClient::new(&config.node).unwrap();

    // No cookie yet: refused, with the path to fix.
    let error = zecnero_bridge::connect(&node, None).await.unwrap_err();
    let message = error.to_string();
    assert!(message.contains(&cookie.display().to_string()), "{message}");
    assert!(message.contains("node.cookie_path"), "{message}");

    std::fs::write(&cookie, "__cookie__:c2VjcmV0").unwrap();

    assert_eq!(
        zecnero_bridge::connect(&node, None).await.unwrap(),
        Network::Mainnet
    );
    assert!(counts.authorized() > 0);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_request_for_another_method_goes_through_the_same_client() {
    let (node_addr, _submitted, counts) = mock_node_counting(MockNodeOptions {
        required_auth: Some(("__cookie__", "c2VjcmV0")),
        ..MockNodeOptions::default()
    })
    .await;

    let dir = temp_path("request");
    let cookie = dir.join(".cookie");
    std::fs::write(&cookie, "__cookie__:c2VjcmV0").unwrap();

    let node = NodeClient::new(&NodeConfig {
        rpc_url: format!("http://{node_addr}"),
        cookie_path: Some(cookie),
        timeout_secs: 5,
        ..NodeConfig::default()
    })
    .unwrap();

    let info: Value = node.request("getblockchaininfo", json!([])).await.unwrap();
    assert_eq!(info["estimatedheight"], 5000);
    assert!(counts.authorized() > 0);

    let hash: String = node.request("getblockhash", json!([4096])).await.unwrap();
    assert_eq!(hash, SEED_BLOCK_HASH_DISPLAY);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_node_at_its_estimated_tip_serves_work_without_a_template_request() {
    let (node_addr, _submitted, counts) = mock_node_counting(MockNodeOptions {
        at_tip: true,
        failing_templates: usize::MAX,
        ..MockNodeOptions::default()
    })
    .await;
    let node = NodeClient::new(&node_config(node_addr)).unwrap();

    let info = node.blockchain_info().await.unwrap();
    assert!(info.is_at_tip());
    assert!(zecnero_bridge::nodes::serves_work(&node, &info).await);
    assert_eq!(counts.failed_templates(), 0);
}

#[tokio::test]
async fn a_node_behind_the_clock_estimate_that_hands_out_templates_serves_work() {
    // A slow block: the estimate has run ahead of the node's tip, but the node
    // still gives templates, so it is ready.
    let (node_addr, _submitted) = mock_node_with(MockNodeOptions::default()).await;
    let node = NodeClient::new(&node_config(node_addr)).unwrap();

    let info = node.blockchain_info().await.unwrap();
    assert!(!info.is_at_tip());
    assert!(zecnero_bridge::nodes::serves_work(&node, &info).await);
}

#[tokio::test]
async fn a_node_behind_its_estimate_that_refuses_templates_does_not_serve_work() {
    let (node_addr, _submitted) = mock_node_with(MockNodeOptions {
        failing_templates: usize::MAX,
        ..MockNodeOptions::default()
    })
    .await;
    let node = NodeClient::new(&node_config(node_addr)).unwrap();

    let info = node.blockchain_info().await.unwrap();
    assert!(!info.is_at_tip());
    assert!(!zecnero_bridge::nodes::serves_work(&node, &info).await);
}

/// A fresh directory under the system's temporary directory.
fn temp_path(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "zecnero-bridge-{name}-{}-{}",
        std::process::id(),
        rand_suffix(),
    ));
    std::fs::create_dir_all(&dir).unwrap();

    dir
}

/// A suffix that keeps concurrent tests apart.
fn rand_suffix() -> u64 {
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    NEXT.fetch_add(1, AtomicOrdering::SeqCst) as u64
}

/// A scripted miner.
struct Miner {
    /// Lines from the bridge.
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,

    /// Requests to the bridge.
    writer: tokio::net::tcp::OwnedWriteHalf,

    /// The session identifier from the login reply.
    session: String,

    /// Counts requests.
    next_id: u64,
}

impl Miner {
    /// Connects to the bridge, waiting for it to bind.
    async fn connect(addr: SocketAddr) -> Self {
        for _ in 0..100 {
            if let Ok(stream) = TcpStream::connect(addr).await {
                let (reader, writer) = stream.into_split();

                return Self {
                    reader: BufReader::new(reader),
                    writer,
                    session: String::new(),
                    next_id: 0,
                };
            }

            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        panic!("the bridge never accepted a connection");
    }

    /// Logs in once and returns the job, or `None` if the bridge has no work.
    async fn try_login(&mut self) -> Option<Value> {
        let reply = self
            .call(
                "login",
                json!({"login": "zecnero", "pass": "x", "agent": "XMRig/6.26.0"}),
            )
            .await;

        reply["result"]["job"]
            .as_object()
            .cloned()
            .map(Value::Object)
    }

    /// Logs in and returns the first job, waiting for the bridge to have work.
    async fn login(&mut self) -> Value {
        // Long enough for a bridge that retries a syncing node every second.
        for _ in 0..300 {
            let reply = self
                .call(
                    "login",
                    json!({"login": "zecnero", "pass": "x", "agent": "XMRig/6.26.0"}),
                )
                .await;

            if let Some(job) = reply["result"]["job"].as_object() {
                self.session = reply["result"]["id"].as_str().unwrap().to_string();

                assert_eq!(reply["result"]["status"], "OK");
                assert_eq!(reply["result"]["extensions"], json!(["algo", "keepalive"]));

                return Value::Object(job.clone());
            }

            // The bridge has no template yet.
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        panic!("the bridge never had any work");
    }

    /// Reads the next job the bridge pushes.
    async fn next_job(&mut self) -> Value {
        loop {
            let mut line = String::new();
            self.reader.read_line(&mut line).await.unwrap();

            let message: Value = serde_json::from_str(line.trim()).unwrap();

            if message["method"] == "job" {
                assert!(message.get("id").is_none(), "a job is a notification");

                return message["params"].clone();
            }
        }
    }

    /// Submits a share.
    async fn submit(&mut self, job_id: &str, nonce: &str, result: &str) -> Value {
        let session = if self.session.is_empty() {
            "not a session".to_string()
        } else {
            self.session.clone()
        };

        self.call(
            "submit",
            json!({
                "id": session,
                "job_id": job_id,
                "nonce": nonce,
                "result": result,
                "algo": "rx/zecnero",
            }),
        )
        .await
    }

    /// Whether the bridge has closed the connection, after any line it still
    /// had to send.
    async fn closed(&mut self) -> bool {
        loop {
            let mut line = String::new();

            match tokio::time::timeout(Duration::from_secs(5), self.reader.read_line(&mut line))
                .await
            {
                Ok(Ok(0)) => return true,
                Ok(Ok(_)) => continue,
                _ => return false,
            }
        }
    }

    /// Sends a request and reads the reply, skipping any job notification.
    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;

        let request = json!({
            "id": id,
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });

        self.writer
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();

        loop {
            let mut line = String::new();
            self.reader.read_line(&mut line).await.unwrap();

            let message: Value = serde_json::from_str(line.trim()).unwrap();

            if message["id"] == json!(id) {
                return message;
            }
        }
    }
}

/// Whether a hash meets Regtest's target, which about every other hash does.
fn regtest_block(hash: &[u8; 32]) -> bool {
    hash_meets_target(hash, regtest_pow_limit())
}

/// A nonce for `job` whose RandomX hash `wanted` takes, found the way a miner
/// finds one: as `submit` sends it, with the hash the bridge recomputes for it.
///
/// The search starts above the small nonces the tests send by hand.
fn mine(job: &Value, wanted: impl Fn(&[u8; 32]) -> bool) -> (String, [u8; 32]) {
    mine_from(job, 1_000, wanted)
}

/// [`mine`], starting at `first`.
fn mine_from(job: &Value, first: u32, wanted: impl Fn(&[u8; 32]) -> bool) -> (String, [u8; 32]) {
    let key: [u8; 32] = hex::decode(job["seed_hash"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let mut input = hex::decode(job["blob"].as_str().unwrap()).unwrap();
    let vm = build_vm(Algorithm::V1, build_cache(&key).unwrap()).unwrap();

    for nonce in first..first + 10_000 {
        input[108..112].copy_from_slice(&nonce.to_le_bytes());
        let hash = zecnero_bridge::pow::hash(&vm, &input).unwrap();

        if wanted(&hash) {
            return (hex::encode(nonce.to_le_bytes()), hash);
        }
    }

    panic!("no nonce from {first} gave a wanted hash");
}

/// The nonce after one `submit` sends, as a search start.
fn nonce_after(nonce: &str) -> u32 {
    u32::from_le_bytes(hex::decode(nonce).unwrap().try_into().unwrap()) + 1
}

/// A mock node on Regtest, whose templates carry Regtest's target, so that a
/// test can mine a real block in a few hashes.
async fn regtest_node(options: MockNodeOptions) -> (SocketAddr, Submitted) {
    mock_node_with(MockNodeOptions {
        template_target: TemplateTarget::Regtest,
        chain: MockChain::Regtest,
        ..options
    })
    .await
}

/// Starts the bridge against a mock node, and returns its stratum address.
///
/// One template only: the poll interval is long enough that no test races a
/// refresh it did not ask for.
async fn bridge(node_addr: SocketAddr) -> SocketAddr {
    bridge_polling_every(node_addr, 3600).await
}

/// Starts the bridge with a poll interval of its own.
async fn bridge_polling_every(node_addr: SocketAddr, poll_interval_secs: u64) -> SocketAddr {
    bridge_with(node_addr, poll_interval_secs, None).await
}

/// Starts the bridge with a poll interval and a share difficulty.
async fn bridge_with(
    node_addr: SocketAddr,
    poll_interval_secs: u64,
    share_difficulty: Option<u64>,
) -> SocketAddr {
    let listen_addr = free_port().await;

    let config = Config {
        node: node_config(node_addr),
        network: None,
        mining: MiningConfig {
            long_poll: false,
            poll_interval_secs,
            retry_interval_secs: 1,
            ..MiningConfig::default()
        },
        stratum: StratumConfig {
            listen_addr,
            share_difficulty,
            ..StratumConfig::default()
        },
        ..Config::default()
    };

    tokio::spawn(async move {
        zecnero_bridge::run(config).await.unwrap();
    });

    listen_addr
}

/// How to reach a mock node.
fn node_config(node_addr: SocketAddr) -> NodeConfig {
    NodeConfig {
        rpc_url: format!("http://{node_addr}"),
        rpc_user: Some("zecnero".to_string()),
        rpc_password: Some("test".to_string()),
        timeout_secs: 5,
        ..NodeConfig::default()
    }
}

/// A port nothing is listening on.
async fn free_port() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);

    addr
}

/// Waits for the mock node to be given a block.
async fn wait_for_a_block(submitted: &Submitted) -> String {
    for _ in 0..200 {
        if let Some(block) = submitted.lock().unwrap().first() {
            return block.clone();
        }

        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    panic!("the bridge never submitted a block");
}

/// What a mock node puts in a template's `seedhash`.
#[derive(Clone, Copy, Default)]
enum SeedHashAnswer {
    /// No `seedhash` at all, as a node before M2 sends.
    #[default]
    Absent,

    /// The key of `docs/plans/bridge-node-contract.md` section 3: the seed
    /// block's hash in the order RandomX consumes, which is the reverse of what
    /// `getblockhash` prints.
    Correct,

    /// The seed block's hash as `getblockhash` prints it, which is the same key
    /// byte-reversed. The same wrong key in every template, so the node never
    /// contradicts itself.
    Reversed,

    /// A key that is not the seed block's hash in either order.
    Wrong,
}

/// The proof-of-work target a mock node's templates carry.
#[derive(Clone, Copy, Default)]
enum TemplateTarget {
    /// The fixture's own, `0x1e100000`: the genesis target of specification
    /// section 5.2.
    #[default]
    Genesis,

    /// Regtest's, `0x207fffff`, which is Regtest's `PoWLimit` and above the one
    /// of specification section 5.2 (`docs/plans/spec-revision-regtest.md`).
    Regtest,

    /// `0x1f7fffff`, about `2^247`: above `PoWLimit` on every network the
    /// specification describes, and below Regtest's.
    AbovePowLimit,
}

impl TemplateTarget {
    /// The `bits` and `target` fields a template carries for this target.
    fn fields(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Genesis => None,
            Self::Regtest => Some((
                "207fffff",
                "7fffff0000000000000000000000000000000000000000000000000000000000",
            )),
            Self::AbovePowLimit => Some((
                "1f7fffff",
                "007fffff00000000000000000000000000000000000000000000000000000000",
            )),
        }
    }
}

/// The ways a mock node can answer other than the plain one.
#[derive(Clone, Copy, Default)]
struct MockNodeOptions {
    /// The reason proposal mode gives, or `None` to accept the block.
    rejection: Option<&'static str>,

    /// The `bits` and `target` every template carries.
    template_target: TemplateTarget,

    /// Whether to leave `longpollid` out of every template, as a node that
    /// does not long poll does.
    without_long_poll_id: bool,

    /// What every template carries as its `seedhash`.
    seed_hash: SeedHashAnswer,

    /// Whether `getblockhash` fails, as it does while the node is unwell.
    block_hash_fails: bool,

    /// The network `getblockchaininfo` and the genesis block say the node is on.
    chain: MockChain,

    /// How many template requests fail with `mempool is not active` before
    /// the node has synced.
    failing_templates: usize,

    /// Whether the node has no `miner_address`.
    no_miner_address: bool,

    /// Whether `getblockchaininfo` puts the node at its estimated tip.
    at_tip: bool,

    /// The user and password the node insists on, or `None` for a node with
    /// cookie authentication off.
    required_auth: Option<(&'static str, &'static str)>,
}

/// The network a mock node is on.
#[derive(Clone, Copy, Default)]
enum MockChain {
    /// `chain: "main"`.
    #[default]
    Mainnet,

    /// `chain: "test"`, with the Testnet's genesis block.
    Testnet,

    /// `chain: "test"`, with some other genesis block, as `zecnerod` reports Regtest.
    Regtest,
}

/// How often a mock node has answered the calls a test watches.
#[derive(Clone, Default)]
struct Counts {
    /// Templates served in template mode.
    templates: Arc<AtomicUsize>,

    /// `getblockhash` calls for the seed block, answered or failed.
    block_hashes: Arc<AtomicUsize>,

    /// Template requests refused because the node is syncing.
    failed_templates: Arc<AtomicUsize>,

    /// Requests of any kind.
    requests: Arc<AtomicUsize>,

    /// Requests that carried an Authorization header.
    authorized: Arc<AtomicUsize>,
}

impl Counts {
    /// Templates served so far.
    fn templates(&self) -> usize {
        self.templates.load(AtomicOrdering::SeqCst)
    }

    /// `getblockhash` calls so far.
    fn block_hashes(&self) -> usize {
        self.block_hashes.load(AtomicOrdering::SeqCst)
    }

    /// Template requests refused so far.
    fn failed_templates(&self) -> usize {
        self.failed_templates.load(AtomicOrdering::SeqCst)
    }

    /// Requests so far.
    fn requests(&self) -> usize {
        self.requests.load(AtomicOrdering::SeqCst)
    }

    /// Requests with an Authorization header so far.
    fn authorized(&self) -> usize {
        self.authorized.load(AtomicOrdering::SeqCst)
    }

    /// Waits for the node to have served `count` templates.
    async fn wait_for_templates(&self, count: usize) {
        for _ in 0..300 {
            if self.templates() >= count {
                return;
            }

            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        panic!("the bridge never asked for {count} templates");
    }
}

/// A node that answers the three calls the bridge makes, and records the
/// blocks it is given.
async fn mock_node() -> (SocketAddr, Submitted) {
    mock_node_with(MockNodeOptions::default()).await
}

/// A node like [`mock_node`], answering as `options` says.
async fn mock_node_with(options: MockNodeOptions) -> (SocketAddr, Submitted) {
    let (addr, submitted, _) = mock_node_counting(options).await;

    (addr, submitted)
}

/// A node like [`mock_node_with`], with counts of the calls it has answered,
/// so that a test can watch how often the bridge asks.
async fn mock_node_counting(options: MockNodeOptions) -> (SocketAddr, Submitted, Counts) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let submitted: Submitted = Arc::new(Mutex::new(Vec::new()));

    let recorded = submitted.clone();
    let counts = Counts::default();
    let served = counts.clone();

    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };

            let recorded = recorded.clone();
            let counts = counts.clone();
            tokio::spawn(async move { serve_node(stream, recorded, counts, options).await });
        }
    });

    (addr, submitted, served)
}

/// Answers every JSON-RPC request on one connection.
async fn serve_node(
    mut stream: TcpStream,
    submitted: Submitted,
    counts: Counts,
    options: MockNodeOptions,
) {
    loop {
        let Some((headers, request)) = read_http_request(&mut stream).await else {
            return;
        };

        counts.requests.fetch_add(1, AtomicOrdering::SeqCst);
        let authorization = headers
            .lines()
            .find_map(|line| line.strip_prefix("authorization: basic "))
            .map(|value| value.trim().to_string());

        if authorization.is_some() {
            counts.authorized.fetch_add(1, AtomicOrdering::SeqCst);
        }

        if let Some((user, password)) = options.required_auth {
            let expected = base64_encode(format!("{user}:{password}").as_bytes()).to_lowercase();

            if authorization.as_deref() != Some(expected.as_str()) {
                let response = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n";

                if stream.write_all(response.as_bytes()).await.is_err() {
                    return;
                }

                continue;
            }
        }

        let method = request["method"].as_str().unwrap_or_default();
        let params = &request["params"];
        let mut error = Value::Null;

        let result = match method {
            "getblockchaininfo" => json!({
                "chain": match options.chain {
                    MockChain::Mainnet => "main",
                    MockChain::Testnet | MockChain::Regtest => "test",
                },
                "blocks": if options.at_tip { 5000 } else { 4160 },
                "estimatedheight": 5000,
            }),
            "getblocktemplate"
                if params[0]["mode"] != "proposal"
                    && counts.failed_templates.load(AtomicOrdering::SeqCst)
                        < options.failing_templates =>
            {
                counts.failed_templates.fetch_add(1, AtomicOrdering::SeqCst);
                error = json!({
                    "code": 0,
                    "message": "mempool is not active: wait for Zebra to sync to the tip",
                });
                Value::Null
            }
            "getblocktemplate" if params[0]["mode"] != "proposal" && options.no_miner_address => {
                error = json!({
                    "code": 0,
                    "message": "set miner_address under [mining] in zecnerod.toml (for example miner_address = \"nm...\") and restart zecnerod",
                });
                Value::Null
            }
            "getblockhash" if params[0] == 0 => match options.chain {
                MockChain::Testnet => json!(TESTNET_GENESIS_HASH),
                MockChain::Mainnet | MockChain::Regtest => json!("0e".repeat(32)),
            },
            "getblocktemplate" => {
                if params[0]["mode"] == "proposal" {
                    match options.rejection {
                        Some(reason) => json!(reason),
                        None => Value::Null,
                    }
                } else {
                    let mut template: Value = serde_json::from_str(TEMPLATE_JSON).unwrap();

                    // The bridge must cope without the M2 seed fields.
                    template.as_object_mut().unwrap().remove("seedhash");

                    let mut key = hex::decode(SEED_BLOCK_HASH_DISPLAY).unwrap();
                    key.reverse();

                    match options.seed_hash {
                        SeedHashAnswer::Absent => {}
                        SeedHashAnswer::Correct => template["seedhash"] = json!(hex::encode(&key)),
                        SeedHashAnswer::Reversed => {
                            template["seedhash"] = json!(SEED_BLOCK_HASH_DISPLAY)
                        }
                        SeedHashAnswer::Wrong => template["seedhash"] = json!("ab".repeat(32)),
                    }

                    if options.without_long_poll_id {
                        template.as_object_mut().unwrap().remove("longpollid");
                    }

                    if let Some((bits, target)) = options.template_target.fields() {
                        template["bits"] = json!(bits);
                        template["target"] = json!(target);
                    }

                    // Every template after the first extends a different tip,
                    // one block higher, so a test can watch the bridge push new
                    // work and retire the old. Heights up to 6208 stay in the
                    // epoch keyed by the block at 4096.
                    let served = counts.templates.fetch_add(1, AtomicOrdering::SeqCst);

                    if served > 0 {
                        template["previousblockhash"] = json!(format!("{served:064x}"));
                        template["height"] = json!(4161 + served);
                    }

                    template
                }
            }
            "getblockhash" => {
                assert_eq!(params[0], 4096, "the seed height of 4161");
                counts.block_hashes.fetch_add(1, AtomicOrdering::SeqCst);

                if options.block_hash_fails {
                    error = json!({ "code": -8, "message": "Block height out of range" });
                    Value::Null
                } else {
                    json!(SEED_BLOCK_HASH_DISPLAY)
                }
            }
            "submitblock" => {
                submitted
                    .lock()
                    .unwrap()
                    .push(params[0].as_str().unwrap().to_string());

                Value::Null
            }
            // FKFC: the health and screen figures.
            "getnetworkinfo" => json!({ "connections": 3 }),
            "getmininginfo" => json!({ "networkhashps": 1000.0 }),
            "getdifficulty" => json!(1.0),
            other => panic!("the bridge called {other}, which the contract does not have"),
        };

        let body = json!({
            "jsonrpc": "2.0",
            "id": request["id"],
            "error": error,
            "result": result,
        })
        .to_string();

        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body,
        );

        if stream.write_all(response.as_bytes()).await.is_err() {
            return;
        }
    }
}

/// Reads one HTTP request and returns its lower-cased headers and its JSON body.
async fn read_http_request(stream: &mut TcpStream) -> Option<(String, Value)> {
    let mut buffer = Vec::new();

    let headers_end = loop {
        if let Some(at) = find(&buffer, b"\r\n\r\n") {
            break at + 4;
        }

        let mut chunk = [0u8; 1024];
        let read = stream.read(&mut chunk).await.ok()?;

        if read == 0 {
            return None;
        }

        buffer.extend_from_slice(&chunk[..read]);
    };

    let headers = String::from_utf8_lossy(&buffer[..headers_end]).to_lowercase();
    let length: usize = headers
        .split("content-length:")
        .nth(1)?
        .split("\r\n")
        .next()?
        .trim()
        .parse()
        .ok()?;

    while buffer.len() < headers_end + length {
        let mut chunk = [0u8; 1024];
        let read = stream.read(&mut chunk).await.ok()?;

        if read == 0 {
            return None;
        }

        buffer.extend_from_slice(&chunk[..read]);
    }

    let body = serde_json::from_slice(&buffer[headers_end..headers_end + length]).ok()?;

    Some((headers, body))
}

/// Standard base64, for the Authorization header a mock node expects.
fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();

    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, byte)| n | u32::from(*byte) << (16 - 8 * i));

        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }

    out
}

/// The first index of `needle` in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// FKFC: starts the bridge with the fork's features on, as the binary does.
async fn fkfc_bridge(node_addr: SocketAddr, stratum: StratumConfig) -> SocketAddr {
    let listen_addr = free_port().await;
    let config = Config {
        node: node_config(node_addr),
        mining: MiningConfig {
            poll_interval_secs: 3600,
            retry_interval_secs: 1,
            ..MiningConfig::default()
        },
        stratum: StratumConfig {
            listen_addr,
            ..stratum
        },
        ..Config::default()
    };

    tokio::spawn(async move {
        zecnero_bridge::run_with(
            config,
            zecnero_bridge::RunOptions {
                fkfc: true,
                ..zecnero_bridge::RunOptions::default()
            },
        )
        .await
        .unwrap();
    });

    listen_addr
}

/// The stratum target a job at `difficulty` carries against the mock node's
/// template: the share target, never harder than the network's.
fn expected_target(_network_job_target: &str, difficulty: u64) -> String {
    use zecnero_bridge::job::target::stratum_target;
    let template: Value =
        serde_json::from_str(include_str!("data/template.json")).unwrap();
    let network =
        U256::from_big_endian(&hex::decode(template["target"].as_str().unwrap()).unwrap());
    let share = zecnero_bridge::job::share_target(network, Some(difficulty));
    hex::encode(stratum_target(share).unwrap())
}

#[tokio::test]
async fn fkfc_rigs_start_at_the_start_difficulty_or_the_one_they_pin() {
    let (node_addr, _submitted) = mock_node().await;
    let stratum_addr = fkfc_bridge(
        node_addr,
        StratumConfig {
            start_share_difficulty: 100_000,
            ..StratumConfig::default()
        },
    )
    .await;

    let mut miner = Miner::connect(stratum_addr).await;
    let job = miner.login().await;
    let network_target = "0000000000100000";
    assert_ne!(job["target"], network_target, "auto-tune serves its own target");
    assert_eq!(job["target"], expected_target(network_target, 100_000));

    let mut pinned = Miner::connect(stratum_addr).await;
    let reply = pinned
        .call(
            "login",
            json!({"login": "x.rig2", "pass": "d=400000", "agent": "SRBMiner-MULTI/3.9.5"}),
        )
        .await;
    assert_eq!(
        reply["result"]["job"]["target"],
        expected_target(network_target, 400_000)
    );
}

#[tokio::test]
async fn fkfc_without_auto_tune_serves_the_upstream_target() {
    let (node_addr, _submitted) = mock_node().await;
    let stratum_addr = fkfc_bridge(
        node_addr,
        StratumConfig {
            var_diff: false,
            ..StratumConfig::default()
        },
    )
    .await;

    let mut miner = Miner::connect(stratum_addr).await;
    let job = miner.login().await;
    assert_eq!(job["target"], "0000000000100000");
}

#[tokio::test]
async fn fkfc_bad_shares_are_still_refused_and_never_submitted() {
    let (node_addr, submitted) = mock_node().await;
    let stratum_addr = fkfc_bridge(
        node_addr,
        StratumConfig {
            var_diff: false,
            ..StratumConfig::default()
        },
    )
    .await;

    let mut miner = Miner::connect(stratum_addr).await;
    let job = miner.login().await;
    let job_id = job["job_id"].as_str().unwrap().to_string();

    for nonce in ["01000000", "02000000", "03000000", "04000000", "05000000"] {
        let reply = miner.submit(&job_id, nonce, WINNING_RESULT).await;
        assert_eq!(reply["error"]["message"], "Invalid share");
    }
    assert!(miner.closed().await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(submitted.lock().unwrap().is_empty());
}
