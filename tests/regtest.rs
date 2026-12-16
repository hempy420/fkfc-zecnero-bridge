//! The bridge against a real `zecnerod` on Regtest.
//!
//! Ignored by default, because it needs a `zecnerod` binary:
//!
//! ```sh
//! ZECNEROD=/path/to/zecnerod cargo test --test regtest -- --ignored
//! ```
//!
//! The node runs on Regtest only, with its own temporary state and cookie
//! directory and ports the operating system picks, so it never touches a node
//! already running on the machine. A Regtest block costs about two RandomX
//! hashes (`docs/plans/spec-revision-regtest.md`), so the test mines by
//! submitting shares for successive nonces with a claimed winning hash, and
//! lets the node's own proof-of-work check pick the one that is real.

#![allow(
    clippy::print_stderr,
    reason = "progress for whoever runs this ignored test"
)]

use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use zecnero_bridge::config::{Config, MiningConfig, Network, NodeConfig, StratumConfig};
use zecnero_bridge::error::BridgeError;
use zecnero_bridge::node::NodeClient;
use zecnero_bridge::pow::{build_cache, build_vm, hash};
use zecnero_bridge::stratum::messages::Algorithm;

/// A Regtest address (Regtest shares the Testnet's encodings). Its key was
/// discarded: Regtest coins are worth nothing.
const MINER_ADDRESS: &str = "nmC73WvtQTnZrZZRp7yVAVutVprDNEGVPpy";

/// How many nonces to try before giving up. Each is a coin flip: the test
/// sends the real RandomX hash, which the bridge recomputes, and about every
/// other one meets Regtest's target.
const MAX_ATTEMPTS: u32 = 50;

/// A `zecnerod` child process, killed when dropped.
struct Node {
    child: Child,
    dir: PathBuf,
    rpc_addr: SocketAddr,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Node {
    /// Starts `zecnerod` on Regtest, or returns `None` if `ZECNEROD` is unset.
    fn start() -> Option<Self> {
        let Some(binary) = std::env::var_os("ZECNEROD") else {
            eprintln!("skipped: set ZECNEROD to a zecnerod binary to run this test");
            return None;
        };

        let dir =
            std::env::temp_dir().join(format!("zecnero-bridge-regtest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let rpc_addr = free_addr();
        let p2p_addr = free_addr();

        let config = dir.join("zecnerod.toml");
        std::fs::write(
            &config,
            format!(
                r#"[network]
network = "Regtest"
listen_addr = "{p2p_addr}"
cache_dir = false

[state]
cache_dir = "{state}"
ephemeral = true

[rpc]
listen_addr = "{rpc_addr}"
cookie_dir = "{cookie_dir}"
enable_cookie_auth = true

[mining]
miner_address = "{MINER_ADDRESS}"

[tracing]
use_color = false
"#,
                state = dir.join("state").display(),
                cookie_dir = dir.display(),
            ),
        )
        .unwrap();

        let log = std::fs::File::create(dir.join("zecnerod.log")).unwrap();
        let child = Command::new(binary)
            .arg("-c")
            .arg(&config)
            .arg("start")
            .stdout(Stdio::from(log.try_clone().unwrap()))
            .stderr(Stdio::from(log))
            .spawn()
            .expect("zecnerod starts");

        Some(Self {
            child,
            dir,
            rpc_addr,
        })
    }

    /// The bridge's view of this node.
    fn bridge_config(&self) -> Config {
        Config {
            node: NodeConfig {
                rpc_url: format!("http://{}", self.rpc_addr),
                cookie_path: Some(self.cookie_path()),
                timeout_secs: 30,
                ..NodeConfig::default()
            },
            mining: MiningConfig {
                long_poll: true,
                poll_interval_secs: 1,
                retry_interval_secs: 1,
                ..MiningConfig::default()
            },
            stratum: StratumConfig {
                listen_addr: free_addr(),
                ..StratumConfig::default()
            },
            network: None,
            ..Config::default()
        }
    }

    /// Where the node writes its cookie.
    fn cookie_path(&self) -> PathBuf {
        self.dir.join(".cookie")
    }

    /// The node's log so far, for a failure message.
    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("zecnerod.log")).unwrap_or_default()
    }

    /// Waits for the RPC server to write its cookie.
    async fn wait_for_rpc(&self) {
        wait_for_file(&self.cookie_path(), Duration::from_secs(120), || self.log()).await;
    }
}

/// An address on the loopback interface with a port nothing listens on.
fn free_addr() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

/// Waits for `path` to exist.
async fn wait_for_file(path: &Path, timeout: Duration, log: impl Fn() -> String) {
    let start = Instant::now();

    while !path.exists() {
        assert!(
            start.elapsed() < timeout,
            "{} never appeared. zecnerod log:\n{}",
            path.display(),
            log(),
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test]
#[ignore = "needs a zecnerod binary in ZECNEROD"]
async fn the_bridge_detects_regtest_checks_a_template_and_mines_a_block() {
    let Some(node) = Node::start() else {
        return;
    };
    node.wait_for_rpc().await;

    let config = node.bridge_config();

    // The network comes from the node: `chain: "test"` and a genesis block
    // that is not the Testnet's.
    let client = NodeClient::new(&config.node).unwrap();
    let network = zecnero_bridge::connect(&client, None).await.unwrap();
    assert_eq!(network, Network::Regtest);

    // The node takes a moment to serve its first template.
    let start = Instant::now();
    loop {
        match zecnero_bridge::check_template(&config).await {
            Ok(()) => break,
            Err(error @ (BridgeError::Syncing { .. } | BridgeError::Node(_)))
                if start.elapsed() < Duration::from_secs(60) =>
            {
                eprintln!("not ready yet: {error}");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(error) => panic!("{error}\nzecnerod log:\n{}", node.log()),
        }
    }

    // The binary says the same, in its one line.
    let bridge_config = node.dir.join("zecnero-bridge.toml");
    std::fs::write(
        &bridge_config,
        format!(
            "[node]\nrpc_url = \"http://{}\"\ncookie_path = \"{}\"\n",
            node.rpc_addr,
            node.cookie_path().display(),
        ),
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_fkfc-zecnero-bridge"))
        .arg("--check-template")
        .arg("-c")
        .arg(&bridge_config)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "Node OK, template OK, ready to mine\n",
        "{}",
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(output.status.success());

    // Mine: the bridge serves work, recomputes the hash of every share, and a
    // share that meets the target becomes a block the node checks again.
    let start_height = client.blockchain_info().await.unwrap().blocks;
    let stratum_addr = config.stratum.listen_addr;
    tokio::spawn(zecnero_bridge::run(config));

    let mut miner = Miner::connect(stratum_addr).await;
    let (session, job) = miner.login().await;
    let job_id = job["job_id"].as_str().unwrap().to_string();
    let mut input = hex::decode(job["blob"].as_str().unwrap()).unwrap();
    let vm = build_vm(
        Algorithm::V1,
        build_cache(&hex::decode(job["seed_hash"].as_str().unwrap()).unwrap()).unwrap(),
    )
    .unwrap();

    let mut mined = false;

    for nonce in 1..=MAX_ATTEMPTS {
        input[108..112].copy_from_slice(&nonce.to_le_bytes());
        let result = hash(&vm, &input).unwrap();

        let reply = miner
            .call(
                "submit",
                json!({
                    "id": session,
                    "job_id": job_id,
                    "nonce": hex::encode(nonce.to_le_bytes()),
                    "result": hex::encode(result),
                    "algo": "rx/zecnero",
                }),
            )
            .await;

        // A hash that misses the target is answered as a low-difficulty
        // share, which is not a bad share, so the next nonce is tried.
        if reply["error"]["message"] == "Low difficulty share" {
            continue;
        }
        assert!(reply["error"].is_null(), "{reply}");

        // Give the node a moment to verify and commit the block.
        for _ in 0..20 {
            if client.blockchain_info().await.unwrap().blocks > start_height {
                mined = true;
                break;
            }

            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        if mined {
            eprintln!("mined a Regtest block with nonce {nonce}");
            break;
        }
    }

    assert!(
        mined,
        "no block in {MAX_ATTEMPTS} nonces. zecnerod log:\n{}",
        node.log()
    );
}

/// A minimal stratum miner.
struct Miner {
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
    next_id: u64,
}

impl Miner {
    /// Connects to the bridge, waiting for it to bind.
    async fn connect(addr: SocketAddr) -> Self {
        for _ in 0..300 {
            if let Ok(stream) = TcpStream::connect(addr).await {
                let (reader, writer) = stream.into_split();

                return Self {
                    reader: BufReader::new(reader),
                    writer,
                    next_id: 0,
                };
            }

            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        panic!("the bridge never listened on {addr}");
    }

    /// Logs in, waiting for the bridge to have work, and returns the session
    /// and the first job.
    async fn login(&mut self) -> (String, Value) {
        for _ in 0..300 {
            let reply = self
                .call(
                    "login",
                    json!({"login": "regtest", "pass": "x", "agent": "XMRig/6.26.0"}),
                )
                .await;

            if let Some(job) = reply["result"]["job"].as_object() {
                let session = reply["result"]["id"].as_str().unwrap().to_string();

                return (session, Value::Object(job.clone()));
            }

            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        panic!("the bridge never had any work");
    }

    /// Sends a request and reads the reply, skipping job notifications.
    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({"id": id, "jsonrpc": "2.0", "method": method, "params": params});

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
