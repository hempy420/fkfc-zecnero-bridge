//! The bridge's JSON-RPC client for `zecnerod`.
//!
//! The calls and their shapes are `docs/plans/bridge-node-contract.md`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use thiserror::Error;

use crate::config::{default_cookie_path, Network, NodeConfig};
use template::{BlockTemplate, Hash32};

pub mod template;

#[cfg(test)]
mod tests;

/// What the node did with a block.
///
/// Zebra's responses, from `zebra-rpc/src/methods/types/submit_block.rs`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubmitOutcome {
    /// The block was accepted.
    Accepted,

    /// The node already had the block.
    Duplicate,

    /// The node already had the block in its queue.
    DuplicateInconclusive,

    /// The block is committed but not on the best chain.
    Inconclusive,

    /// The block is invalid.
    Rejected,

    /// A response the node did not document.
    Unknown,
}

impl SubmitOutcome {
    /// Whether the node took the block.
    pub fn is_accepted(self) -> bool {
        matches!(self, Self::Accepted)
    }

    /// The string the node sent, for logging.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Duplicate => "duplicate",
            Self::DuplicateInconclusive => "duplicate-inconclusive",
            Self::Inconclusive => "inconclusive",
            Self::Rejected => "rejected",
            Self::Unknown => "unknown",
        }
    }
}

/// What the node made of a block proposal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProposalOutcome {
    /// The block is well formed. Proposal mode does not check proof of work.
    Valid,

    /// The block was rejected, with the node's reason.
    Rejected(String),
}

impl ProposalOutcome {
    /// FKFC: whether a rejection only says the block is no longer on the best
    /// chain tip: a new block arrived between the template and the proposal.
    /// That says nothing about the block itself (Mainnet, 2026-12-16 09:20 UTC:
    /// `block-source-validateproposal-proposal-is-not-based-on-the-current-
    /// best-chain-tip-previous-block-hash-must-be-the-best-chain-tip`).
    pub fn is_stale_tip(&self) -> bool {
        match self {
            Self::Valid => false,
            Self::Rejected(reason) => {
                let reason = reason.to_ascii_lowercase().replace(['-', '_'], " ");
                reason.contains("best chain tip")
            }
        }
    }
}

/// The Testnet's genesis block hash, as `getblockhash 0` prints it.
///
/// `zecnerod` reports `chain: "test"` for Regtest as well as the Testnet, so
/// the genesis block is what tells the two apart.
pub const TESTNET_GENESIS_HASH: &str =
    "004aa9ae10c69d42dfba2ecd1485aab0881109c73d49796336a5c976461df0a8";

/// The JSON-RPC error code `zecnerod` answers `getblocktemplate` with while it
/// is not synced to the tip (`zebra-rpc`, `NOT_SYNCED_ERROR_CODE`).
const NOT_SYNCED_ERROR_CODE: i64 = -10;

/// The `[rpc] listen_addr` a node needs for the bridge to reach it at `url`: the URL's host and
/// port, so the hint matches the `rpc_url` the bridge was given.
fn listen_addr(url: &str) -> &str {
    let without_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);

    without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme)
}

/// A call to the node that did not return what it should have.
///
/// Every message is one line that says what to do about it.
#[derive(Debug, Error)]
pub enum NodeError {
    /// The RPC cookie could not be read.
    #[error(
        "could not read the RPC cookie at {path}: {source}. Set node.cookie_path to the .cookie \
         file in zecnerod's [rpc] cookie_dir"
    )]
    Cookie {
        /// Where the bridge looked.
        path: PathBuf,
        /// Why it failed.
        source: std::io::Error,
    },

    /// The RPC cookie is not in the node's `user:password` form.
    #[error(
        "the RPC cookie at {0} is not in the form user:password. Set node.cookie_path to the \
         .cookie file zecnerod writes"
    )]
    MalformedCookie(PathBuf),

    /// Only one of a user name and a password was configured.
    #[error("node.rpc_user and node.rpc_password go together: set both, or neither")]
    HalfCredentials,

    /// The node could not be reached at all.
    #[error(
        "Can't reach zecnerod at {url}: {reason}. Start it, with listen_addr = \"{}\" under \
         [rpc] in zecnerod.toml.",
        listen_addr(url)
    )]
    Unreachable {
        /// The endpoint the bridge tried.
        url: String,
        /// Why the connection failed.
        reason: String,
    },

    /// The HTTP request reached something, but not a JSON-RPC answer.
    #[error(
        "the request to {url} failed: {reason}. Check that node.rpc_url is zecnerod's [rpc] \
         listen_addr"
    )]
    Http {
        /// The endpoint the bridge tried.
        url: String,
        /// What went wrong.
        reason: String,
    },

    /// The node rejected the credentials.
    #[error("zecnerod refused the bridge's RPC credentials: {0}")]
    Unauthorized(String),

    /// A long poll reached the bridge's own deadline with the node still holding it.
    ///
    /// The node answers a long poll when the tip or the mempool changes, so on a quiet chain it
    /// holds one open for as long as the template stays valid. Reaching the deadline means there
    /// was no new work, not that anything failed.
    #[error("the node held the long poll for {0} seconds without new work")]
    LongPollDeadline(u64),

    /// The node has no `miner_address`, so it cannot build a template.
    #[error(
        "The node has no miner address: set miner_address under [mining] in zecnerod.toml \
         (for example miner_address = \"nm...\") and restart zecnerod"
    )]
    NoMinerAddress,

    /// The node is not synced to the tip yet, so it has no template to give.
    #[error("zecnerod is still syncing ({0}). Wait for it to reach the tip")]
    Syncing(String),

    /// The node returned some other JSON-RPC error.
    #[error("zecnerod returned error {code} to {method}: {message}")]
    Rpc {
        /// The method that was called.
        method: &'static str,
        /// The JSON-RPC error code.
        code: i64,
        /// The node's message.
        message: String,
    },

    /// The node's response could not be read.
    #[error(
        "could not read the response to {method}: {source}. Check that node.rpc_url is \
         zecnerod's, and that zecnerod and zecnero-bridge are the same release"
    )]
    Decode {
        /// The method that was called.
        method: &'static str,
        /// Why it could not be read.
        source: serde_json::Error,
    },

    /// The node reports a chain the bridge does not know.
    #[error(
        "zecnerod reports chain \"{0}\", which this bridge does not know. Use zecnerod and \
         zecnero-bridge from the same release"
    )]
    UnknownChain(String),
}

impl NodeError {
    /// Whether the node is up but not ready to hand out work yet.
    pub fn is_syncing(&self) -> bool {
        matches!(self, Self::Syncing(_))
    }

    /// Whether the node refused a template because its mempool is not active,
    /// which it also says for a while after it reaches the tip.
    pub fn is_mempool_inactive(&self) -> bool {
        matches!(self, Self::Syncing(message) if message.contains("mempool is not active"))
    }

    /// Whether the node could not be reached at all.
    pub fn is_unreachable(&self) -> bool {
        matches!(self, Self::Unreachable { .. })
    }

    /// Sorts a JSON-RPC error into the cases a new user can do something about.
    fn from_rpc(method: &'static str, code: i64, message: String) -> Self {
        // The first text is the launch build's; the second is the one that
        // names the setting.
        if method == "getblocktemplate"
            && (message.contains("miner parameters are required")
                || message.contains("set miner_address under [mining]"))
        {
            return Self::NoMinerAddress;
        }

        if code == NOT_SYNCED_ERROR_CODE
            || message.contains("mempool is not active")
            || message.contains("no chain tip available yet")
            || message.contains("state is empty")
        {
            return Self::Syncing(crate::config::one_line(&message));
        }

        Self::Rpc {
            method,
            code,
            message: crate::config::one_line(&message),
        }
    }
}

/// The part of `getblockchaininfo` the bridge reads.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct BlockchainInfo {
    /// `main`, `test` or `regtest`. `zecnerod` says `test` on Regtest too.
    pub chain: String,

    /// The height of the node's best chain.
    pub blocks: u32,

    /// The node's estimate of the network's tip height.
    #[serde(rename = "estimatedheight", default)]
    pub estimated_height: Option<u32>,
}

impl BlockchainInfo {
    /// The height the node is syncing towards: its estimate, or its own height
    /// if that is higher, since the estimate is only an estimate.
    pub fn target_height(&self) -> u32 {
        self.estimated_height.unwrap_or(0).max(self.blocks)
    }

    /// Whether the node has reached its estimate of the network's tip, give or
    /// take two blocks, which is as close as an estimate from block times gets.
    pub fn is_at_tip(&self) -> bool {
        self.blocks.saturating_add(2) >= self.target_height()
    }

    /// Why a node that refused a template is not ready.
    ///
    /// After the initial sync, `zecnerod` keeps saying its mempool is not
    /// active for a minute or two while its height already matches the tip, so
    /// a percentage there would show a finished sync as unfinished.
    pub fn sync_state(&self, mempool_inactive: bool) -> SyncState {
        if mempool_inactive && self.is_at_tip() {
            SyncState::MempoolStarting {
                height: self.blocks,
            }
        } else {
            SyncState::Syncing {
                progress: self.progress(),
            }
        }
    }

    /// `height X / Y (Z%)`, for a node that has not served a template yet.
    ///
    /// The percentage stops at 99: a node whose estimate it has reached may
    /// still be catching up, and only a template says it is done.
    pub fn progress(&self) -> String {
        let target = self.target_height();
        let percent = if target == 0 {
            0
        } else {
            (u64::from(self.blocks) * 100 / u64::from(target)).min(99)
        };

        format!("height {} / {} ({percent}%)", self.blocks, target)
    }
}

/// Where a node that has no template yet is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SyncState {
    /// Still catching up with the network.
    Syncing {
        /// `height X / Y (Z%)`.
        progress: String,
    },

    /// At the tip, with the mempool not started yet.
    MempoolStarting {
        /// The node's height.
        height: u32,
    },
}

impl SyncState {
    /// The line the running bridge logs while it waits.
    pub fn waiting_line(&self) -> String {
        match self {
            Self::Syncing { progress } => format!("Waiting for node to sync: {progress}"),
            Self::MempoolStarting { height } => {
                format!("Node synced, waiting for the mempool to start (height {height})")
            }
        }
    }

    /// The state as `--check-template` reports it.
    pub fn status(&self) -> String {
        match self {
            Self::Syncing { progress } => format!("Node is still syncing: {progress}"),
            Self::MempoolStarting { .. } => self.waiting_line(),
        }
    }
}

/// The credentials for HTTP basic authentication.
#[derive(Clone, Debug)]
struct Credentials {
    /// The user name, which is `__cookie__` for a cookie.
    user: String,

    /// The password.
    password: String,
}

/// Where the bridge's credentials come from.
#[derive(Clone, Debug)]
enum CredentialSource {
    /// `node.rpc_user` and `node.rpc_password`.
    UserPassword,

    /// A cookie file, configured or the node's default. Re-read when the node
    /// refuses it, since the node writes a new one every time it starts.
    Cookie(PathBuf),

    /// Nothing: the platform has no cache directory to look in.
    None,
}

/// A JSON-RPC client for one node.
#[derive(Debug)]
pub struct NodeClient {
    /// The client for ordinary calls.
    http: reqwest::Client,

    /// A separate client for long polling, so a held request cannot delay a
    /// `submitblock` behind it.
    long_poll_http: reqwest::Client,

    /// The node's RPC endpoint.
    url: String,

    /// The network the node reported, once [`Self::detect_network`] has asked.
    network: OnceLock<Network>,

    /// Where the credentials come from.
    source: CredentialSource,

    /// The deadline the long-poll client is built with, for reporting a timeout as one.
    long_poll_timeout_secs: u64,

    /// The credentials, reloaded on a 401. `None` sends no Authorization
    /// header, for a node with cookie authentication off.
    credentials: RwLock<Option<Credentials>>,

    /// Counts requests, for JSON-RPC identifiers.
    next_id: AtomicU64,
}

impl NodeClient {
    /// Connects to the node described by `config`.
    ///
    /// This reads the cookie but makes no request, so a bridge can start before
    /// the node is ready. A missing cookie is not an error: the node may not
    /// have written it yet, or may have cookie authentication off.
    pub fn new(config: &NodeConfig) -> Result<Self, NodeError> {
        let (source, credentials) = match (&config.rpc_user, &config.rpc_password) {
            (Some(user), Some(password)) => {
                tracing::info!("Using rpc_user and rpc_password from the config");

                (
                    CredentialSource::UserPassword,
                    Some(Credentials {
                        user: user.clone(),
                        password: password.clone(),
                    }),
                )
            }
            (Some(_), None) | (None, Some(_)) => return Err(NodeError::HalfCredentials),
            (None, None) => match config.cookie_path.clone().or_else(default_cookie_path) {
                Some(path) => {
                    let credentials = read_cookie_if_present(&path)?;

                    if credentials.is_some() {
                        tracing::info!("Using the node's RPC cookie at {}", path.display());
                    } else {
                        tracing::info!(
                            "No RPC cookie at {}, connecting without credentials (for a node \
                             with enable_cookie_auth = false)",
                            path.display(),
                        );
                    }

                    (CredentialSource::Cookie(path), credentials)
                }
                None => {
                    tracing::info!(
                        "No cache directory to look for the node's RPC cookie in, connecting \
                         without credentials (for a node with enable_cookie_auth = false)"
                    );

                    (CredentialSource::None, None)
                }
            },
        };

        let build = |timeout_secs| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(timeout_secs))
                .build()
                .map_err(|error| NodeError::Http {
                    url: config.rpc_url.clone(),
                    reason: root_cause(&error),
                })
        };

        Ok(Self {
            http: build(config.timeout_secs)?,
            long_poll_http: build(config.long_poll_timeout_secs)?,
            url: config.rpc_url.clone(),
            network: OnceLock::new(),
            source,
            long_poll_timeout_secs: config.long_poll_timeout_secs,
            credentials: RwLock::new(credentials),
            next_id: AtomicU64::new(0),
        })
    }

    /// The node's RPC endpoint.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The network the node reported, or `None` before
    /// [`Self::detect_network`] has asked.
    pub fn network(&self) -> Option<Network> {
        self.network.get().copied()
    }

    /// Asks the node which network it is on, and remembers the answer.
    ///
    /// `getblockchaininfo` says `main` or `test`, and `test` on Regtest too,
    /// so for `test` the genesis block decides: the Testnet's is
    /// [`TESTNET_GENESIS_HASH`], and any other is a Regtest chain.
    pub async fn detect_network(&self) -> Result<(Network, BlockchainInfo), NodeError> {
        let info = self.blockchain_info().await?;

        let network = match info.chain.as_str() {
            "main" => Network::Mainnet,
            "regtest" => Network::Regtest,
            "test" => {
                if self.block_hash(0).await?.display_hex() == TESTNET_GENESIS_HASH {
                    Network::Testnet
                } else {
                    Network::Regtest
                }
            }
            other => return Err(NodeError::UnknownChain(other.to_string())),
        };

        // A node does not change networks while it runs; if one somehow did,
        // the first answer stands and the templates it no longer fits are
        // refused.
        let _ = self.network.set(network);

        Ok((network, info))
    }

    /// Fetches the part of `getblockchaininfo` the bridge reads.
    pub async fn blockchain_info(&self) -> Result<BlockchainInfo, NodeError> {
        self.call("getblockchaininfo", json!([]), false).await
    }

    /// Fetches a block template.
    ///
    /// With a `long_poll_id` from an earlier template, the node holds the call
    /// open until that template is stale.
    pub async fn block_template(
        &self,
        long_poll_id: Option<&str>,
    ) -> Result<BlockTemplate, NodeError> {
        let mut request = json!({ "mode": "template" });

        if let Some(long_poll_id) = long_poll_id {
            request["longpollid"] = json!(long_poll_id);
        }

        self.call("getblocktemplate", json!([request]), long_poll_id.is_some())
            .await
    }

    /// Fetches the hash of the block at `height`, in display order as the node
    /// prints it.
    pub async fn block_hash(&self, height: u32) -> Result<Hash32, NodeError> {
        self.call("getblockhash", json!([height]), false).await
    }

    /// Submits a serialized block.
    pub async fn submit_block(&self, block_hex: &str) -> Result<SubmitOutcome, NodeError> {
        let result: Option<String> = self.call("submitblock", json!([block_hex]), false).await?;

        Ok(match result.as_deref() {
            None => SubmitOutcome::Accepted,
            Some("duplicate") => SubmitOutcome::Duplicate,
            Some("duplicate-inconclusive") => SubmitOutcome::DuplicateInconclusive,
            Some("inconclusive") => SubmitOutcome::Inconclusive,
            Some("rejected") => SubmitOutcome::Rejected,
            Some(_) => SubmitOutcome::Unknown,
        })
    }

    /// Asks the node whether a block is well formed, without checking its
    /// proof of work.
    pub async fn propose_block(&self, block_hex: &str) -> Result<ProposalOutcome, NodeError> {
        let result: Option<String> = self
            .call(
                "getblocktemplate",
                json!([{ "mode": "proposal", "data": block_hex }]),
                false,
            )
            .await?;

        Ok(match result {
            None => ProposalOutcome::Valid,
            Some(reason) => ProposalOutcome::Rejected(reason),
        })
    }

    /// Makes a JSON-RPC call the client has no method of its own for, and
    /// decodes its result.
    ///
    /// The call goes through the same credentials, cookie reload and error
    /// sorting as the others, so a caller that needs `getblock` or
    /// `getmininginfo` does not need a second client.
    pub async fn request<T: DeserializeOwned>(
        &self,
        method: &'static str,
        params: Value,
    ) -> Result<T, NodeError> {
        self.call(method, params, false).await
    }

    /// Makes one JSON-RPC call, retrying once with a fresh cookie if the node
    /// says the credentials are wrong.
    async fn call<T: DeserializeOwned>(
        &self,
        method: &'static str,
        params: Value,
        long_poll: bool,
    ) -> Result<T, NodeError> {
        match self.call_once(method, &params, long_poll).await {
            Err(NodeError::Unauthorized(_))
                if matches!(self.source, CredentialSource::Cookie(_)) =>
            {
                // The node rewrites its cookie whenever it restarts, and may
                // not have written one at all when the bridge started, so one
                // refusal is expected rather than a misconfiguration.
                self.reload_cookie()?;
                self.call_once(method, &params, long_poll).await
            }
            other => other,
        }
    }

    /// Makes one JSON-RPC call.
    async fn call_once<T: DeserializeOwned>(
        &self,
        method: &'static str,
        params: &Value,
        long_poll: bool,
    ) -> Result<T, NodeError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });

        let client = if long_poll {
            &self.long_poll_http
        } else {
            &self.http
        };

        let mut request = client.post(&self.url).json(&body);

        // Cloned out of the lock, so that no guard is held across the request.
        let credentials = self
            .credentials
            .read()
            .expect("credentials lock is never poisoned")
            .clone();

        if let Some(credentials) = &credentials {
            request = request.basic_auth(&credentials.user, Some(&credentials.password));
        }

        let response = match request.send().await {
            Ok(response) => response,
            // A long poll that reaches the bridge's deadline means the node had no new work, not
            // that the call failed.
            Err(error) if long_poll && error.is_timeout() => {
                return Err(NodeError::LongPollDeadline(self.long_poll_timeout_secs))
            }
            Err(error) if error.is_connect() || error.is_timeout() => {
                return Err(NodeError::Unreachable {
                    url: self.url.clone(),
                    reason: root_cause(&error),
                })
            }
            Err(error) => return Err(self.http_error(&error)),
        };

        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(NodeError::Unauthorized(
                self.unauthorized_hint(credentials.is_some()),
            ));
        }

        // `zecnerod` answers a JSON-RPC error with a JSON body, sometimes under
        // an HTTP error status, so the body is read before the status.
        let status = response.status();
        let response: Value = match response.json().await {
            Ok(response) => response,
            Err(error) if !status.is_success() => {
                return Err(NodeError::Http {
                    url: self.url.clone(),
                    reason: format!("HTTP {status}: {}", root_cause(&error)),
                })
            }
            Err(error) => return Err(self.http_error(&error)),
        };

        if let Some(error) = response.get("error") {
            if !error.is_null() {
                return Err(NodeError::from_rpc(
                    method,
                    error
                        .get("code")
                        .and_then(Value::as_i64)
                        .unwrap_or_default(),
                    error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("no message")
                        .to_string(),
                ));
            }
        }

        let result = response.get("result").cloned().unwrap_or(Value::Null);

        serde_json::from_value(result).map_err(|source| NodeError::Decode { method, source })
    }

    /// A failed request that reached something other than a JSON-RPC server.
    fn http_error(&self, error: &reqwest::Error) -> NodeError {
        NodeError::Http {
            url: self.url.clone(),
            reason: root_cause(error),
        }
    }

    /// What to do about a 401, given where the credentials came from.
    fn unauthorized_hint(&self, sent_credentials: bool) -> String {
        const SET_COOKIE_PATH: &str =
            "set node.cookie_path to the .cookie file in the cookie_dir under [rpc] in zecnerod.toml";

        match &self.source {
            CredentialSource::UserPassword => {
                "check node.rpc_user and node.rpc_password, or remove both to use the node's \
                 cookie"
                    .to_string()
            }
            CredentialSource::Cookie(path) if sent_credentials => format!(
                "the cookie at {} is not the one zecnerod is using: {SET_COOKIE_PATH}",
                path.display(),
            ),
            CredentialSource::Cookie(path) => format!(
                "zecnerod has cookie authentication on and there is no cookie at {}: \
                 {SET_COOKIE_PATH}",
                path.display(),
            ),
            CredentialSource::None => {
                format!("zecnerod has cookie authentication on: {SET_COOKIE_PATH}")
            }
        }
    }

    /// Re-reads the cookie from disk.
    ///
    /// A cookie that is still missing is not an error here: the retried call
    /// is refused again and says what to do.
    fn reload_cookie(&self) -> Result<(), NodeError> {
        let CredentialSource::Cookie(path) = &self.source else {
            return Ok(());
        };

        let Some(credentials) = read_cookie_if_present(path)? else {
            return Ok(());
        };

        *self
            .credentials
            .write()
            .expect("credentials lock is never poisoned") = Some(credentials);

        tracing::info!("Reloaded the node's RPC cookie at {}", path.display());

        Ok(())
    }
}

/// The most specific cause of an error, which is the one that says what
/// happened (`Connection refused (os error 111)`, say), on one line.
fn root_cause(error: &dyn std::error::Error) -> String {
    let mut cause = error;

    while let Some(source) = cause.source() {
        cause = source;
    }

    crate::config::one_line(&cause.to_string())
}

/// Reads the node's RPC cookie, or `None` if there is no file.
fn read_cookie_if_present(path: &PathBuf) -> Result<Option<Credentials>, NodeError> {
    match read_cookie(path) {
        Ok(credentials) => Ok(Some(credentials)),
        Err(NodeError::Cookie { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Reads the node's RPC cookie.
///
/// The file holds `__cookie__:<secret>`, which is the whole HTTP basic
/// credential (`zecnerod/zebra-rpc/src/server/cookie.rs`).
fn read_cookie(path: &PathBuf) -> Result<Credentials, NodeError> {
    let contents = std::fs::read_to_string(path).map_err(|source| NodeError::Cookie {
        path: path.clone(),
        source,
    })?;

    let (user, password) = contents
        .trim()
        .split_once(':')
        .ok_or_else(|| NodeError::MalformedCookie(path.clone()))?;

    Ok(Credentials {
        user: user.to_string(),
        password: password.to_string(),
    })
}
