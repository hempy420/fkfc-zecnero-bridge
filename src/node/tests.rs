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
fn a_node_with_no_credentials_at_all_is_refused() {
    let config = NodeConfig::default();

    assert!(matches!(
        NodeClient::new(&config),
        Err(NodeError::NoCredentials)
    ));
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
