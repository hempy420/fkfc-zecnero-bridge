//! The bridge's JSON-RPC client for `zecnerod`.
//!
//! The calls and their shapes are `docs/plans/bridge-node-contract.md`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use thiserror::Error;

use crate::config::{Network, NodeConfig};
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

/// A call to the node that did not return what it should have.
#[derive(Debug, Error)]
pub enum NodeError {
    /// The RPC cookie could not be read.
    #[error("could not read the RPC cookie at {path}: {source}")]
    Cookie {
        /// Where the bridge looked.
        path: PathBuf,
        /// Why it failed.
        source: std::io::Error,
    },

    /// The RPC cookie is not in the node's `user:password` form.
    #[error("the RPC cookie at {0} is not in the form user:password")]
    MalformedCookie(PathBuf),

    /// Neither a cookie nor a user and password were configured.
    #[error("no RPC credentials: set node.cookie_path, or node.rpc_user and node.rpc_password")]
    NoCredentials,

    /// The HTTP request itself failed.
    #[error("the request to the node failed: {0}")]
    Http(#[from] reqwest::Error),

    /// The node rejected the credentials.
    #[error("the node rejected the bridge's RPC credentials")]
    Unauthorized,

    /// A long poll reached the bridge's own deadline with the node still holding it.
    ///
    /// The node answers a long poll when the tip or the mempool changes, so on a quiet chain it
    /// holds one open for as long as the template stays valid. Reaching the deadline means there
    /// was no new work, not that anything failed.
    #[error("the node held the long poll for {0} seconds without new work")]
    LongPollDeadline(u64),

    /// The node returned a JSON-RPC error.
    #[error("the node returned error {code} for {method}: {message}")]
    Rpc {
        /// The method that was called.
        method: &'static str,
        /// The JSON-RPC error code.
        code: i64,
        /// The node's message.
        message: String,
    },

    /// The node's response could not be read.
    #[error("could not read the node's response to {method}: {source}")]
    Decode {
        /// The method that was called.
        method: &'static str,
        /// Why it could not be read.
        source: serde_json::Error,
    },
}

/// The credentials for HTTP basic authentication.
#[derive(Clone, Debug)]
struct Credentials {
    /// The user name, which is `__cookie__` for a cookie.
    user: String,

    /// The password.
    password: String,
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

    /// The network the node is on, from the configuration.
    network: Network,

    /// Where to re-read the cookie when the node restarts.
    cookie_path: Option<PathBuf>,

    /// The deadline the long-poll client is built with, for reporting a timeout as one.
    long_poll_timeout_secs: u64,

    /// The credentials, reloaded on a 401.
    credentials: RwLock<Option<Credentials>>,

    /// Counts requests, for JSON-RPC identifiers.
    next_id: AtomicU64,
}

impl NodeClient {
    /// Connects to the node described by `config`.
    ///
    /// This reads the cookie but makes no request, so a bridge can start before
    /// the node is ready.
    pub fn new(config: &NodeConfig) -> Result<Self, NodeError> {
        let credentials = match (&config.rpc_user, &config.rpc_password) {
            (Some(user), Some(password)) => Some(Credentials {
                user: user.clone(),
                password: password.clone(),
            }),
            _ => match &config.cookie_path {
                Some(path) => Some(read_cookie(path)?),
                None => return Err(NodeError::NoCredentials),
            },
        };

        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(config.timeout_secs))
                .build()?,
            long_poll_http: reqwest::Client::builder()
                .timeout(Duration::from_secs(config.long_poll_timeout_secs))
                .build()?,
            url: config.rpc_url.clone(),
            network: config.network,
            cookie_path: config.cookie_path.clone(),
            long_poll_timeout_secs: config.long_poll_timeout_secs,
            credentials: RwLock::new(credentials),
            next_id: AtomicU64::new(0),
        })
    }

    /// The network this node is on, which fixes the proof-of-work limit its
    /// templates are held to.
    ///
    /// It is the configured value, not one the node reported: nothing the node
    /// sends may widen a consensus check the bridge makes on its templates.
    pub fn network(&self) -> Network {
        self.network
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

    /// Makes one JSON-RPC call, retrying once with a fresh cookie if the node
    /// says the credentials are wrong.
    async fn call<T: DeserializeOwned>(
        &self,
        method: &'static str,
        params: Value,
        long_poll: bool,
    ) -> Result<T, NodeError> {
        match self.call_once(method, &params, long_poll).await {
            Err(NodeError::Unauthorized) if self.cookie_path.is_some() => {
                // The node rewrites its cookie whenever it restarts, so one
                // stale cookie is expected rather than a misconfiguration.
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

        if let Some(credentials) = credentials {
            request = request.basic_auth(credentials.user, Some(credentials.password));
        }

        let response = match request.send().await {
            Ok(response) => response,
            // A long poll that reaches the bridge's deadline means the node had no new work, not
            // that the call failed.
            Err(error) if long_poll && error.is_timeout() => {
                return Err(NodeError::LongPollDeadline(self.long_poll_timeout_secs))
            }
            Err(error) => return Err(error.into()),
        };

        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(NodeError::Unauthorized);
        }

        let response: Value = response.error_for_status()?.json().await?;

        if let Some(error) = response.get("error") {
            if !error.is_null() {
                return Err(NodeError::Rpc {
                    method,
                    code: error
                        .get("code")
                        .and_then(Value::as_i64)
                        .unwrap_or_default(),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("no message")
                        .to_string(),
                });
            }
        }

        let result = response.get("result").cloned().unwrap_or(Value::Null);

        serde_json::from_value(result).map_err(|source| NodeError::Decode { method, source })
    }

    /// Re-reads the cookie from disk.
    fn reload_cookie(&self) -> Result<(), NodeError> {
        let Some(path) = &self.cookie_path else {
            return Ok(());
        };

        let credentials = read_cookie(path)?;

        *self
            .credentials
            .write()
            .expect("credentials lock is never poisoned") = Some(credentials);

        tracing::info!(?path, "reloaded the node's RPC cookie");

        Ok(())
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
