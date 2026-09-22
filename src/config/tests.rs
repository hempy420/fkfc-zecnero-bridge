//! Tests for the configuration file.

use super::*;

/// The example configuration shipped with the bridge.
const EXAMPLE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/zecnero-bridge.toml"));

#[test]
fn an_empty_file_is_the_default_configuration() {
    assert_eq!(toml::from_str::<Config>("").unwrap(), Config::default());
}

#[test]
fn the_example_file_is_the_default_configuration() {
    // Every value in the example is commented as the default, so the two must
    // not drift apart.
    assert_eq!(
        toml::from_str::<Config>(EXAMPLE).unwrap(),
        Config::default()
    );
}

#[test]
fn the_defaults_are_the_testnet_ones() {
    let config = Config::default();

    // Specification section 5.13: Testnet RPC is 18732.
    assert_eq!(config.node.rpc_url, "http://127.0.0.1:18732");
    assert_eq!(config.stratum.listen_addr.to_string(), "127.0.0.1:3333");
    assert!(config.mining.long_poll);
    assert_eq!(config.stratum.share_difficulty, None);
}

#[test]
fn the_network_defaults_to_mainnet_and_is_read_from_the_file() {
    // Mainnet is the strictest of the three, so a file that forgets to say
    // holds its node's templates to the PoWLimit of specification section 5.2.
    assert_eq!(NodeConfig::default().network, Network::Mainnet);

    let config: Config = toml::from_str(
        r#"
        [node]
        network = "Regtest"
        "#,
    )
    .unwrap();

    assert_eq!(config.node.network, Network::Regtest);
}

#[test]
fn an_unknown_network_is_refused() {
    let error = toml::from_str::<Config>(
        r#"
        [node]
        network = "Zcash"
        "#,
    )
    .unwrap_err();

    assert!(error.to_string().contains("Zcash"), "{error}");
}

#[test]
fn a_partial_file_keeps_the_other_defaults() {
    let config: Config = toml::from_str(
        r#"
        [stratum]
        listen_addr = "0.0.0.0:4444"
        share_difficulty = 5000
        "#,
    )
    .unwrap();

    assert_eq!(config.stratum.listen_addr.to_string(), "0.0.0.0:4444");
    assert_eq!(config.stratum.share_difficulty, Some(5000));
    assert_eq!(config.node, NodeConfig::default());
    assert_eq!(config.mining, MiningConfig::default());
}

#[test]
fn a_misspelled_key_is_refused() {
    // A silently ignored `rpc_ur` would leave the bridge pointed at the
    // default node, which is worse than failing to start.
    let error = toml::from_str::<Config>(
        r#"
        [node]
        rpc_ur = "http://127.0.0.1:8732"
        "#,
    )
    .unwrap_err();

    assert!(error.to_string().contains("rpc_ur"), "{error}");
}

#[test]
fn a_missing_file_says_which_one() {
    let error = Config::load(Path::new("/nonexistent/zecnero-bridge.toml")).unwrap_err();

    assert!(
        error
            .to_string()
            .contains("/nonexistent/zecnero-bridge.toml"),
        "{error}"
    );
}
