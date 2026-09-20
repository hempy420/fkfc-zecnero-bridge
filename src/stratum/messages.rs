//! The stratum wire types.
//!
//! The dialect is the CryptoNote one XMRig's `Client` already speaks; the
//! shapes are `docs/plans/bridge-miner-contract.md`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The JSON-RPC version every message carries.
pub const JSONRPC_VERSION: &str = "2.0";

/// The algorithm identifier a job is issued under (specification section
/// 5.4.1).
pub const ALGORITHM: &str = "rx/zecnero";

/// The stratum extensions the bridge advertises.
///
/// `algo` makes the miner check the algorithm it was sent instead of assuming
/// the pool's; `keepalive` lets it hold an idle connection open rather than
/// reconnecting.
pub const EXTENSIONS: [&str; 2] = ["algo", "keepalive"];

/// A request from a miner.
#[derive(Clone, Debug, Deserialize)]
pub struct Request {
    /// The identifier to answer with. A notification has none.
    #[serde(default)]
    pub id: Option<Value>,

    /// The method being called.
    pub method: String,

    /// The method's parameters.
    #[serde(default)]
    pub params: Value,
}

/// The parameters of a `login`.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct LoginParams {
    /// A worker label. Solo mining has no accounts, so any value is accepted.
    #[serde(default)]
    pub login: String,

    /// A worker label, also unused.
    #[serde(default)]
    pub pass: String,

    /// The miner's user agent, for logging.
    #[serde(default)]
    pub agent: String,

    /// An optional rig identifier, for logging.
    #[serde(default)]
    pub rigid: Option<String>,
}

/// The parameters of a `submit`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SubmitParams {
    /// The session identifier from the login reply.
    pub id: String,

    /// The job the nonce belongs to.
    pub job_id: String,

    /// The four nonce bytes, hex, in the order they go into the header at
    /// offset 108.
    pub nonce: String,

    /// The proof-of-work hash, hex, in the order it is read as a
    /// little-endian integer.
    pub result: String,

    /// The algorithm the miner used, sent because the bridge advertises the
    /// `algo` extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub algo: Option<String>,
}

/// The parameters of a `keepalived`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct KeepalivedParams {
    /// The session identifier from the login reply.
    #[serde(default)]
    pub id: String,
}

/// A job, as it is sent in a login reply and in a `job` notification.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct JobParams {
    /// The identifier the miner echoes in a `submit`.
    pub job_id: String,

    /// The algorithm, always [`ALGORITHM`].
    pub algo: &'static str,

    /// The 140-byte proof-of-work input, hex.
    pub blob: String,

    /// The top 64 bits of the target, little-endian, hex.
    pub target: String,

    /// The RandomX key for the height, hex, in the byte order RandomX
    /// consumes.
    pub seed_hash: String,

    /// The height being mined.
    pub height: u32,
}

/// The result of a successful `login`.
#[derive(Clone, Debug, Serialize)]
pub struct LoginResult {
    /// The session identifier the miner echoes in every `submit`.
    pub id: String,

    /// The first job, so the miner starts without waiting.
    pub job: JobParams,

    /// Always `OK`.
    pub status: &'static str,

    /// The extensions the bridge supports.
    pub extensions: [&'static str; 2],
}

/// The result of a `submit` or a `keepalived`.
#[derive(Clone, Debug, Serialize)]
pub struct StatusResult {
    /// `OK`, or `KEEPALIVED`.
    pub status: &'static str,
}

/// A reply to a request.
#[derive(Clone, Debug, Serialize)]
pub struct Response<T> {
    /// The identifier of the request being answered.
    pub id: Value,

    /// The JSON-RPC version.
    pub jsonrpc: &'static str,

    /// The error, or null. Monero pools send the member either way, and XMRig
    /// reads it.
    pub error: Option<ResponseError>,

    /// The result, or null.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<T>,
}

impl<T> Response<T> {
    /// A successful reply.
    pub fn ok(id: Value, result: T) -> Self {
        Self {
            id,
            jsonrpc: JSONRPC_VERSION,
            error: None,
            result: Some(result),
        }
    }

    /// A rejection. The message is what the miner shows its operator.
    pub fn error(id: Value, message: String) -> Self {
        Self {
            id,
            jsonrpc: JSONRPC_VERSION,
            error: Some(ResponseError { code: -1, message }),
            result: None,
        }
    }
}

/// A JSON-RPC error.
#[derive(Clone, Debug, Serialize)]
pub struct ResponseError {
    /// The error code. Pools in this dialect use -1 for everything a miner
    /// can do wrong.
    pub code: i64,

    /// The message.
    pub message: String,
}

/// A notification: a message with no identifier, which expects no reply.
#[derive(Clone, Debug, Serialize)]
pub struct Notification<T> {
    /// The JSON-RPC version.
    pub jsonrpc: &'static str,

    /// The method being notified.
    pub method: &'static str,

    /// The method's parameters.
    pub params: T,
}

impl<T> Notification<T> {
    /// A `job` notification.
    pub fn job(params: T) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            method: "job",
            params,
        }
    }
}
