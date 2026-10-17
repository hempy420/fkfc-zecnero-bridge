//! The parts of the node's `getblocktemplate` response that the bridge reads.
//!
//! Field names and byte orders are those of
//! `docs/plans/bridge-node-contract.md` section 2. Unlisted fields are ignored,
//! so a node that adds one does not break the bridge.

use std::fmt;

use serde::{de::Error as _, Deserialize, Deserializer, Serialize, Serializer};

use crate::job::u256::U256;
use crate::stratum::messages::Algorithm;

#[cfg(test)]
mod tests;

/// A 32-byte value from the node's JSON, held in the byte order a serialized
/// header uses.
///
/// The node prints hashes in display order, which is the reverse of the order
/// the same bytes take inside a header and inside the RandomX key
/// (specification section 5.4.2). Deserializing reverses them once, here, so
/// that no other part of the bridge has to think about it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Hash32([u8; 32]);

impl Hash32 {
    /// Wraps 32 bytes that are already in the order a header uses.
    pub fn from_internal_order(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The bytes in the order a header uses.
    pub fn internal_order(&self) -> [u8; 32] {
        self.0
    }

    /// The hex the node would print for this hash, in display order.
    pub fn display_hex(&self) -> String {
        let mut bytes = self.0;
        bytes.reverse();
        hex::encode(bytes)
    }
}

impl fmt::Display for Hash32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display_hex())
    }
}

impl<'de> Deserialize<'de> for Hash32 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(deserializer)?;
        let mut bytes: [u8; 32] = hex::decode(&hex)
            .map_err(D::Error::custom)?
            .try_into()
            .map_err(|_| D::Error::custom(format!("expected 32 bytes, got {:?}", hex)))?;

        bytes.reverse();

        Ok(Self(bytes))
    }
}

impl Serialize for Hash32 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.display_hex())
    }
}

/// The compact target of a block header, the template's `bits` field.
///
/// The node prints it as big-endian hex of the 32-bit value; the header carries
/// the same value little-endian (specification section 5.6).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CompactDifficulty(pub u32);

impl<'de> Deserialize<'de> for CompactDifficulty {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(deserializer)?;
        let bytes: [u8; 4] = hex::decode(&hex)
            .map_err(D::Error::custom)?
            .try_into()
            .map_err(|_| D::Error::custom(format!("expected 4 bytes, got {:?}", hex)))?;

        Ok(Self(u32::from_be_bytes(bytes)))
    }
}

impl Serialize for CompactDifficulty {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(self.0.to_be_bytes()))
    }
}

/// The expanded target, the template's `target` field: a 256-bit integer in
/// big-endian hex.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExpandedTarget(pub U256);

impl<'de> Deserialize<'de> for ExpandedTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(deserializer)?;
        let bytes: [u8; 32] = hex::decode(&hex)
            .map_err(D::Error::custom)?
            .try_into()
            .map_err(|_| D::Error::custom(format!("expected 32 bytes, got {:?}", hex)))?;

        Ok(Self(U256::from_big_endian(&bytes)))
    }
}

impl Serialize for ExpandedTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(self.0.to_big_endian()))
    }
}

/// Hex-encoded bytes, as the template carries serialized transactions.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HexBytes(pub Vec<u8>);

impl<'de> Deserialize<'de> for HexBytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(deserializer)?;

        Ok(Self(hex::decode(&hex).map_err(D::Error::custom)?))
    }
}

impl Serialize for HexBytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(&self.0))
    }
}

/// One transaction of a block template.
///
/// The bridge reads the serialized bytes and the transaction ID and nothing
/// else. It cannot derive the ID from the bytes: Zecnero transactions are
/// version 5 from height 1 (specification section 5.8), so the ID is a ZIP 244
/// digest.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct TransactionTemplate {
    /// The serialized transaction, as it goes into the block.
    pub data: HexBytes,

    /// The transaction ID, which is a merkle tree leaf.
    pub hash: Hash32,
}

/// The transaction roots of a block template.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct DefaultRoots {
    /// The merkle root of the transaction IDs, for header bytes 36 to 67.
    #[serde(rename = "merkleroot")]
    pub merkle_root: Hash32,
}

/// A `getblocktemplate` response in template mode.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct BlockTemplate {
    /// The block version, for header bytes 0 to 3.
    pub version: u32,

    /// The hash of the block this template extends, for header bytes 4 to 35.
    #[serde(rename = "previousblockhash")]
    pub previous_block_hash: Hash32,

    /// The block commitment, for header bytes 68 to 99.
    #[serde(rename = "blockcommitmentshash")]
    pub block_commitments_hash: Hash32,

    /// The transaction roots of the template.
    #[serde(rename = "defaultroots")]
    pub default_roots: DefaultRoots,

    /// The non-coinbase transactions of the block, in the order they are
    /// serialized.
    pub transactions: Vec<TransactionTemplate>,

    /// The coinbase transaction the node built, which the bridge passes through
    /// unchanged.
    #[serde(rename = "coinbasetxn")]
    pub coinbase_txn: TransactionTemplate,

    /// The identifier to pass back to hold the next `getblocktemplate` call
    /// open until this template is stale.
    #[serde(rename = "longpollid")]
    pub long_poll_id: Option<String>,

    /// The expanded target, which must agree with [`Self::bits`].
    pub target: ExpandedTarget,

    /// The earliest `nTime` the node will accept for this template.
    #[serde(rename = "mintime")]
    pub min_time: u32,

    /// The node's current time, which the bridge uses as `nTime`.
    #[serde(rename = "curtime")]
    pub cur_time: u32,

    /// The latest `nTime` the node will accept for this template.
    #[serde(rename = "maxtime")]
    pub max_time: u32,

    /// The compact target, for header bytes 104 to 107.
    pub bits: CompactDifficulty,

    /// The height of the block being mined.
    pub height: u32,

    /// The largest block the node will accept, in bytes.
    ///
    /// Required: without it the bridge would assemble blocks it cannot know
    /// the node will take, so a template that omits it is not a template the
    /// bridge can use (`docs/plans/bridge-node-contract.md` section 2).
    #[serde(rename = "sizelimit")]
    pub size_limit: u64,

    /// Whether work issued from the previous template is still worth
    /// submitting.
    #[serde(rename = "submitold")]
    pub submit_old: Option<bool>,

    /// The RandomX key for [`Self::height`], in the byte order it is passed to
    /// RandomX (specification section 5.4.2).
    ///
    /// A node extension, defined in `docs/plans/bridge-node-contract.md`
    /// section 3 and landing in M2. Until then the bridge derives the key from
    /// `getblockhash`.
    #[serde(rename = "seedhash")]
    pub seed_hash: Option<SeedHash>,

    /// The seed height `s(height)` of specification section 5.4.2, alongside
    /// [`Self::seed_hash`].
    #[serde(rename = "seedheight")]
    pub seed_height: Option<u32>,

    /// The proof-of-work algorithm of [`Self::height`]: `rx/zecnero` below
    /// NU2, `rx/zecnero2` from NU2 on (`docs/plans/bridge-node-contract.md`
    /// section 13). Absent from a node that predates NU2; read it with
    /// [`Self::algorithm`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub algo: Option<String>,
}

impl BlockTemplate {
    /// The template's proof-of-work algorithm: its `algo`, or `rx/zecnero`
    /// when the node sent none. `Err` holds a name the bridge does not know,
    /// whose work it cannot serve.
    pub fn algorithm(&self) -> Result<Algorithm, String> {
        match &self.algo {
            None => Ok(Algorithm::V1),
            Some(name) => Algorithm::from_name(name).ok_or_else(|| name.clone()),
        }
    }
}

/// A RandomX key as the node's `seedhash` field carries it: hex in the byte
/// order RandomX consumes, which is *not* reversed on the way in.
///
/// This is the one 32-byte field of the template that is not in display order,
/// which is why it has its own type rather than reusing [`Hash32`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SeedHash(pub [u8; 32]);

impl<'de> Deserialize<'de> for SeedHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(deserializer)?;
        let bytes: [u8; 32] = hex::decode(&hex)
            .map_err(D::Error::custom)?
            .try_into()
            .map_err(|_| D::Error::custom(format!("expected 32 bytes, got {:?}", hex)))?;

        Ok(Self(bytes))
    }
}

impl Serialize for SeedHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(self.0))
    }
}

/// The number of blocks between RandomX key changes, `SeedEpochBlocks` of
/// specification section 5.2.
const SEED_EPOCH_BLOCKS: u32 = 2048;

/// The number of blocks a RandomX key is fixed before it is first used,
/// `SeedEpochLag` of specification section 5.2.
const SEED_EPOCH_LAG: u32 = 64;

/// The height of the block whose hash is the RandomX key for a block at
/// `height`, `s(h)` of specification section 5.4.2.
pub fn seed_height(height: u32) -> u32 {
    if height <= SEED_EPOCH_BLOCKS + SEED_EPOCH_LAG {
        0
    } else {
        (height - SEED_EPOCH_LAG - 1) / SEED_EPOCH_BLOCKS * SEED_EPOCH_BLOCKS
    }
}
