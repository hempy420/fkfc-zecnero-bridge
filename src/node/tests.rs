//! Tests for the node client's credentials and response handling.

use super::*;

use crate::config::NodeConfig;

#[test]
fn a_cookie_is_read_as_a_basic_credential() {
    // Zebra writes `__cookie__:<base64>`, which is the whole user:password
    // pair (`zecnerod/zebra-rpc/src/server/cookie.rs`).
    let dir = std::env::temp_dir().join(format!("zecnero-bridge-cookie-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let path = dir.join(".cookie");
    std::fs::write(&path, "__cookie__:c2VjcmV0Cg==\n").unwrap();

    let credentials = read_cookie(&path).unwrap();

    assert_eq!(credentials.user, "__cookie__");
    assert_eq!(credentials.password, "c2VjcmV0Cg==");

    // A password containing a colon survives: only the first one separates.
    std::fs::write(&path, "__cookie__:a:b:c").unwrap();
    assert_eq!(read_cookie(&path).unwrap().password, "a:b:c");

    std::fs::write(&path, "no separator here").unwrap();
    assert!(matches!(
        read_cookie(&path),
        Err(NodeError::MalformedCookie(_))
    ));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_missing_cookie_names_the_path_it_looked_for() {
    let path = PathBuf::from("/nonexistent/.cookie");
    let error = read_cookie(&path).unwrap_err();

    assert!(
        error.to_string().contains("/nonexistent/.cookie"),
        "{error}"
    );
}

#[test]
fn a_missing_cookie_means_no_credentials_rather_than_an_error() {
    // A node with `enable_cookie_auth = false` writes no cookie and wants no
    // credentials, and a node that has not started yet has not written one.
    let config = NodeConfig {
        cookie_path: Some(PathBuf::from("/nonexistent/.cookie")),
        ..NodeConfig::default()
    };

    let client = NodeClient::new(&config).unwrap();

    assert!(client.credentials.read().unwrap().is_none());
    assert!(
        client.network().is_none(),
        "the network comes from the node"
    );
}

#[test]
fn half_a_user_and_password_is_refused() {
    let config = NodeConfig {
        rpc_user: Some("zecnero".to_string()),
        ..NodeConfig::default()
    };

    assert!(matches!(
        NodeClient::new(&config),
        Err(NodeError::HalfCredentials)
    ));
}

#[test]
fn rpc_errors_are_sorted_into_what_a_user_can_do() {
    // The launch build's text, and the one that names the setting.
    for message in [
        "miner parameters are required for get_block_template",
        "set miner_address under [mining] in zecnerod.toml (for example miner_address = \"nm...\") and restart zecnerod",
    ] {
        let error = NodeError::from_rpc("getblocktemplate", 0, message.to_string());
        assert!(matches!(error, NodeError::NoMinerAddress), "{error}");
        assert!(error.to_string().contains("set miner_address under [mining]"));
    }

    for (code, message) in [
        (
            0,
            "mempool is not active: wait for Zebra to sync to the tip",
        ),
        (
            -10,
            "Zebra has not synced to the chain tip, estimated distance: 5",
        ),
        (0, "no chain tip available yet"),
        (
            0,
            "state is empty: wait for Zebra to sync before submitting a proposal",
        ),
    ] {
        let error = NodeError::from_rpc("getblocktemplate", code, message.to_string());
        assert!(error.is_syncing(), "{message}");
    }

    let error = NodeError::from_rpc("getblockhash", -8, "Block not found".to_string());
    assert!(matches!(error, NodeError::Rpc { code: -8, .. }));
}

#[test]
fn sync_progress_never_claims_100_percent() {
    let info = |blocks, estimated_height| BlockchainInfo {
        chain: "test".to_string(),
        blocks,
        estimated_height,
    };

    assert_eq!(info(250, Some(1000)).progress(), "height 250 / 1000 (25%)");

    // At or past the estimate, the node may still be catching up: only a
    // template says it is done.
    assert_eq!(
        info(1000, Some(1000)).progress(),
        "height 1000 / 1000 (99%)"
    );
    assert_eq!(
        info(1010, Some(1000)).progress(),
        "height 1010 / 1010 (99%)"
    );
    assert_eq!(info(0, None).progress(), "height 0 / 0 (0%)");
}

#[test]
fn a_synced_node_whose_mempool_has_not_started_is_not_shown_as_syncing() {
    let info = |blocks, estimated_height| BlockchainInfo {
        chain: "test".to_string(),
        blocks,
        estimated_height: Some(estimated_height),
    };
    let mempool = NodeError::from_rpc(
        "getblocktemplate",
        0,
        "mempool is not active: wait for Zebra to sync to the tip".to_string(),
    );
    assert!(mempool.is_mempool_inactive());

    // At the estimate, or within two blocks of it: synced.
    for (blocks, estimate) in [(5000, 5000), (4998, 5000), (5003, 5000)] {
        let state = info(blocks, estimate).sync_state(mempool.is_mempool_inactive());

        assert_eq!(state, SyncState::MempoolStarting { height: blocks });
        assert_eq!(
            state.waiting_line(),
            format!("Node synced, waiting for the mempool to start (height {blocks})"),
        );
        assert_eq!(state.status(), state.waiting_line());
    }

    // Further behind: still syncing, with the percentage.
    let state = info(4997, 5000).sync_state(true);
    assert_eq!(
        state.waiting_line(),
        "Waiting for node to sync: height 4997 / 5000 (99%)"
    );
    assert_eq!(
        state.status(),
        "Node is still syncing: height 4997 / 5000 (99%)"
    );

    // Not synced for another reason: the percentage, even at the estimate.
    let not_synced = NodeError::from_rpc("getblocktemplate", -10, "not synced".to_string());
    assert!(!not_synced.is_mempool_inactive());
    assert_eq!(
        info(5000, 5000).sync_state(false).waiting_line(),
        "Waiting for node to sync: height 5000 / 5000 (99%)"
    );
}

#[test]
fn every_node_error_a_new_user_can_hit_is_one_line_saying_what_to_do() {
    let errors = [
        NodeError::Unreachable {
            url: "http://127.0.0.1:18732".to_string(),
            reason: "Connection refused (os error 111)".to_string(),
        },
        NodeError::NoMinerAddress,
        NodeError::HalfCredentials,
        NodeError::MalformedCookie(PathBuf::from("/x/.cookie")),
        NodeError::Unauthorized("set node.cookie_path".to_string()),
        NodeError::UnknownChain("zcash".to_string()),
        NodeError::Syncing("mempool is not active".to_string()),
    ];

    for error in errors {
        let message = error.to_string();
        assert!(!message.contains('\n'), "{message}");
        assert!(
            ["Start", "set", "Set", "Use", "Wait"]
                .iter()
                .any(|verb| message.contains(verb)),
            "{message} does not say what to do",
        );
    }

    assert_eq!(
        NodeError::Unreachable {
            url: "http://127.0.0.1:18732".to_string(),
            reason: "Connection refused (os error 111)".to_string(),
        }
        .to_string(),
        "Can't reach zecnerod at http://127.0.0.1:18732: Connection refused (os error 111). \
         Start it, with listen_addr = \"127.0.0.1:18732\" under [rpc] in zecnerod.toml.",
    );

    // The hint names the address the bridge was pointed at.
    assert!(NodeError::Unreachable {
        url: "http://127.0.0.1:38742/".to_string(),
        reason: "Connection refused (os error 111)".to_string(),
    }
    .to_string()
    .ends_with("Start it, with listen_addr = \"127.0.0.1:38742\" under [rpc] in zecnerod.toml."));
}

#[test]
fn a_user_and_password_are_used_instead_of_a_cookie() {
    let config = NodeConfig {
        rpc_user: Some("zecnero".to_string()),
        rpc_password: Some("hunter2".to_string()),
        cookie_path: Some(PathBuf::from("/nonexistent/.cookie")),
        ..NodeConfig::default()
    };

    // The cookie path is not read when both are set, so this does not fail.
    assert!(NodeClient::new(&config).is_ok());
}

#[test]
fn submit_outcomes_are_the_node_s_own_strings() {
    // `zecnerod/zebra-rpc/src/methods/types/submit_block.rs`.
    for outcome in [
        SubmitOutcome::Duplicate,
        SubmitOutcome::DuplicateInconclusive,
        SubmitOutcome::Inconclusive,
        SubmitOutcome::Rejected,
    ] {
        assert!(!outcome.is_accepted(), "{outcome:?}");
    }

    assert!(SubmitOutcome::Accepted.is_accepted());
    assert_eq!(
        SubmitOutcome::DuplicateInconclusive.as_str(),
        "duplicate-inconclusive"
    );
}

#[test]
fn a_proposal_refused_because_the_tip_moved_is_a_stale_tip() {
    // The reason zecnerod 1.0.0 gave on Mainnet, 2026-12-16 09:20 UTC.
    let outcome = ProposalOutcome::Rejected(
        "block-source-validateproposal-proposal-is-not-based-on-the-current-best-chain-tip-\
         previous-block-hash-must-be-the-best-chain-tip"
            .to_string(),
    );
    assert!(outcome.is_stale_tip());
}

#[test]
fn a_proposal_refused_for_its_contents_is_not_a_stale_tip() {
    assert!(!ProposalOutcome::Rejected("bad-cb-amount".to_string()).is_stale_tip());
    assert!(!ProposalOutcome::Rejected("bad-txns-coinbase-output".to_string()).is_stale_tip());
    assert!(!ProposalOutcome::Valid.is_stale_tip());
}
