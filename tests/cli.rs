//! The `zecnero-bridge` binary's command line, as a script sees it.

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;

/// The binary under test.
fn bridge() -> Command {
    Command::new(env!("CARGO_BIN_EXE_fkfc-zecnero-bridge"))
}

/// A fresh directory for one test.
fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("zecnero-bridge-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    dir
}

/// A local port nothing listens on.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[test]
fn generate_prints_the_shipped_config_and_writes_it_with_o() {
    let shipped = include_str!("../fkfc-zecnero-bridge.toml");

    let output = bridge().arg("generate").output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), shipped);

    let dir = temp_dir("generate");
    let path = dir.join("bridge.toml");
    let output = bridge()
        .args(["generate", "-o"])
        .arg(&path)
        .output()
        .unwrap();

    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), shipped);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn check_template_against_a_stopped_node_prints_one_line_and_exits_4() {
    let dir = temp_dir("stopped-node");
    let port = free_port();
    std::fs::write(
        dir.join("fkfc-zecnero-bridge.toml"),
        format!(
            "network = \"Testnet\"\n\n[node]\nrpc_url = \"http://127.0.0.1:{port}\"\n\
             rpc_user = \"u\"\nrpc_password = \"p\"\n"
        ),
    )
    .unwrap();

    // No `--config`: the file in the working directory is read, top-level
    // `network` and all.
    let output = bridge()
        .arg("--check-template")
        .current_dir(&dir)
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(4), "{stdout}");
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert!(
        stdout.starts_with(&format!(
            "Can't reach zecnerod at http://127.0.0.1:{port}: "
        )),
        "{stdout}"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_explicit_config_that_does_not_exist_is_one_line_and_exit_1() {
    let output = bridge()
        .args(["--check-template", "-c", "/nonexistent/bridge.toml"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));

    let log = String::from_utf8(output.stdout).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(
        log.starts_with("could not read /nonexistent/bridge.toml"),
        "{log}"
    );
    assert!(log.contains("zecnero-bridge generate -o"), "{log}");
}

#[test]
fn a_stratum_port_in_use_is_one_line_saying_what_to_change() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = taken.local_addr().unwrap();

    let dir = temp_dir("port-in-use");
    let config = dir.join("bridge.toml");
    std::fs::write(
        &config,
        format!(
            "[node]\nrpc_url = \"http://127.0.0.1:{}\"\nrpc_user = \"u\"\nrpc_password = \"p\"\n\n\
             [stratum]\nlisten_addr = \"{addr}\"\n",
            free_port()
        ),
    )
    .unwrap();

    let output = bridge().arg("-c").arg(&config).output().unwrap();

    assert_eq!(output.status.code(), Some(1));

    let log = String::from_utf8(output.stdout).unwrap();
    let error = log.lines().last().unwrap();
    assert!(
        error.contains(&format!("could not listen for miners on {addr}")),
        "{log}"
    );
    assert!(error.contains("set listen_addr under [stratum]"), "{log}");

    drop(taken);
    std::fs::remove_dir_all(&dir).unwrap();
}
