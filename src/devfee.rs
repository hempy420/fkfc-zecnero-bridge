//! The FKFC developer fee: a second transparent output in the node's coinbase.
//!
//! `zecnerod` builds the coinbase transaction itself, paying its
//! `[mining] miner_address` (and any funding streams). With the fee on, the
//! bridge takes [`DevFee::ppm`] parts per million of the largest output (the
//! miner's), adds an output of that value paying [`DEV_FEE_ADDRESS`], and
//! recomputes the transaction ID (ZIP 244) and the block's merkle root.
//!
//! Three checks stand between this code and a lost block:
//!
//! 1. The node's own coinbase is parsed and its ID recomputed here; if that
//!    does not equal the node's `hash`, the fee is not applied to the template.
//! 2. Only a version 5 transaction with transparent parts and empty Sapling and
//!    Orchard parts is changed; anything else is passed through unchanged.
//! 3. The template task asks the node, in proposal mode, whether
//!    the changed block is valid before serving it; a rejection switches the
//!    fee off until the bridge restarts.
//!
//! The authorizing data of a transparent coinbase does not cover its outputs,
//! so `authdataroot`, and with it `blockcommitmentshash`, do not change.

use std::sync::atomic::{AtomicBool, Ordering};

use blake2b_simd::Params;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::config::Network;
use crate::job::header::{merkle_root, transaction_ids, write_compact_size};
use crate::node::template::{BlockTemplate, Hash32, HexBytes, TransactionTemplate};

#[cfg(test)]
mod tests;

/// Where the developer fee goes: a Zecnero Mainnet transparent address.
///
/// Empty means no address is built in, and the fee is off whatever the
/// configuration says.
pub const DEV_FEE_ADDRESS: &str = match option_env!("FKFC_DEV_FEE_ADDRESS") {
    // A build for testing can name another address at compile time.
    Some(address) => address,
    None => FKFC_DEV_FEE_ADDRESS,
};

/// The FKFC developer's Mainnet address, built in unless overridden.
pub const FKFC_DEV_FEE_ADDRESS: &str = "N13nNXwdAMNP3CnTr2RDxXVysgpR5zxcES7";

/// The default fee, in percent of the miner's part of each block reward.
pub const DEFAULT_DEV_FEE_PERCENT: f64 = 0.5;

/// The highest fee the configuration may set, in percent.
pub const MAX_DEV_FEE_PERCENT: f64 = 5.0;

/// Mainnet base58check prefixes (zcash_protocol as vendored by zecnerod).
const MAINNET_P2PKH: [u8; 2] = [0x0b, 0xd3];
const MAINNET_P2SH: [u8; 2] = [0x0b, 0xd8];

/// Testnet and Regtest prefixes.
const TESTNET_P2PKH: [u8; 2] = [0x19, 0xc4];
const TESTNET_P2SH: [u8; 2] = [0x19, 0x59];

/// The header of a version 5 transaction: `fOverwintered` set, version 5.
const V5_HEADER: u32 = 0x8000_0005;

/// Why the fee was not applied to a template.
#[derive(Debug, Error, Eq, PartialEq)]
pub enum DevFeeError {
    /// The address is not a transparent address of the network.
    #[error("the developer fee address {0} is not a transparent address of this network")]
    BadAddress(String),

    /// The coinbase could not be read as a version 5 transparent transaction.
    #[error("the node's coinbase is not a plain version 5 transparent transaction: {0}")]
    Unsupported(&'static str),

    /// Recomputing the node's own coinbase ID gave a different answer, so the
    /// bridge's ZIP 244 code does not match the node's.
    #[error("recomputed coinbase ID {computed} differs from the node's {node}")]
    TxidMismatch {
        /// What the bridge computed, display order.
        computed: String,
        /// What the node sent, display order.
        node: String,
    },

    /// The fee would round to nothing.
    #[error("the fee rounds to zero on this block")]
    Zero,
}

/// The fee as configured and as the bridge found it working.
#[derive(Debug)]
pub struct DevFee {
    /// Parts per million of the miner's output, 0 = off.
    pub ppm: u32,

    /// The output script the fee pays, or `None` when the fee is off.
    pub script: Option<Vec<u8>>,

    /// Set when the node refused a block with the fee in it. The fee stays off
    /// until the bridge restarts, so a bug here costs a log line, not blocks.
    broken: AtomicBool,
}

impl DevFee {
    /// The fee for `percent`, paying [`DEV_FEE_ADDRESS`] on `network`.
    ///
    /// Off (with the reason logged) when `percent` is 0, when no address is
    /// built in, or when the address is not one of `network`'s.
    pub fn new(percent: f64, network: Network) -> Self {
        Self::with_address(percent, network, DEV_FEE_ADDRESS)
    }

    /// [`Self::new`] for any address, for tests.
    pub fn with_address(percent: f64, network: Network, address: &str) -> Self {
        let percent = if percent.is_finite() {
            percent.clamp(0.0, MAX_DEV_FEE_PERCENT)
        } else {
            0.0
        };
        let ppm = (percent * 10_000.0).round() as u32;

        let script = if ppm == 0 {
            tracing::info!("dev fee: off");
            None
        } else if address.is_empty() {
            tracing::info!("dev fee: off (this build has no developer address)");
            None
        } else {
            match address_script(address, network) {
                Ok(script) => {
                    tracing::info!(
                        "dev fee: {:.2}% of the miner's block reward to {address}",
                        f64::from(ppm) / 10_000.0
                    );
                    Some(script)
                }
                Err(error) => {
                    tracing::info!("dev fee: off ({error})");
                    None
                }
            }
        };

        Self {
            ppm: if script.is_some() { ppm } else { 0 },
            script,
            broken: AtomicBool::new(false),
        }
    }

    /// The fee in percent while it is in force, 0 when off or switched off.
    pub fn percent(&self) -> f64 {
        if self.active() {
            f64::from(self.ppm) / 10_000.0
        } else {
            0.0
        }
    }

    /// Whether templates get the fee output.
    pub fn active(&self) -> bool {
        self.script.is_some() && !self.broken.load(Ordering::Relaxed)
    }

    /// Switches the fee off for the rest of the run.
    pub fn mark_broken(&self) {
        self.broken.store(true, Ordering::Relaxed);
    }

    /// Whether the fee was switched off after the node refused a fee block.
    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }

    /// The template with the fee output, or why not.
    pub fn apply(&self, template: &BlockTemplate) -> Result<BlockTemplate, DevFeeError> {
        let Some(script) = &self.script else {
            return Ok(template.clone());
        };

        apply(template, script, self.ppm)
    }
}

/// The output script of a transparent address of `network`.
pub fn address_script(address: &str, network: Network) -> Result<Vec<u8>, DevFeeError> {
    let bad = || DevFeeError::BadAddress(address.to_string());
    let bytes = base58check_decode(address).ok_or_else(bad)?;

    if bytes.len() != 22 {
        return Err(bad());
    }

    let (p2pkh, p2sh) = match network {
        Network::Mainnet => (MAINNET_P2PKH, MAINNET_P2SH),
        Network::Testnet | Network::Regtest => (TESTNET_P2PKH, TESTNET_P2SH),
    };

    let prefix = [bytes[0], bytes[1]];
    let hash = &bytes[2..];

    if prefix == p2pkh {
        let mut script = vec![0x76, 0xa9, 0x14];
        script.extend_from_slice(hash);
        script.extend_from_slice(&[0x88, 0xac]);
        Ok(script)
    } else if prefix == p2sh {
        let mut script = vec![0xa9, 0x14];
        script.extend_from_slice(hash);
        script.push(0x87);
        Ok(script)
    } else {
        Err(bad())
    }
}

/// Decodes base58check, returning the payload without its checksum.
pub fn base58check_decode(text: &str) -> Option<Vec<u8>> {
    const ALPHABET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

    if text.is_empty() || text.len() > 128 {
        return None;
    }

    // Big-endian base-256 digits, built up one base-58 digit at a time.
    let mut bytes: Vec<u8> = Vec::new();

    for character in text.bytes() {
        let mut carry = ALPHABET.iter().position(|&a| a == character)? as u32;

        for byte in bytes.iter_mut().rev() {
            carry += u32::from(*byte) * 58;
            *byte = (carry & 0xff) as u8;
            carry >>= 8;
        }

        while carry > 0 {
            bytes.insert(0, (carry & 0xff) as u8);
            carry >>= 8;
        }
    }

    let zeros = text.bytes().take_while(|&b| b == b'1').count();
    let mut decoded = vec![0u8; zeros];
    decoded.extend_from_slice(&bytes);

    if decoded.len() < 4 {
        return None;
    }

    let (payload, checksum) = decoded.split_at(decoded.len() - 4);
    let digest = Sha256::digest(Sha256::digest(payload));

    (digest[..4] == *checksum).then(|| payload.to_vec())
}

/// A version 5 coinbase with transparent parts only.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Coinbase {
    /// header, nVersionGroupId, nConsensusBranchId, nLockTime, nExpiryHeight.
    header: [u8; 20],

    /// Each input's 36-byte outpoint, script and 4-byte sequence.
    inputs: Vec<([u8; 36], Vec<u8>, [u8; 4])>,

    /// Each output's value and script.
    pub outputs: Vec<(i64, Vec<u8>)>,
}

/// A cursor over a transaction's bytes.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DevFeeError> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&end| end <= self.bytes.len())
            .ok_or(DevFeeError::Unsupported("truncated"))?;
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn compact_size(&mut self) -> Result<u64, DevFeeError> {
        let first = self.take(1)?[0];
        let value = match first {
            0xfd => u64::from(u16::from_le_bytes(self.take(2)?.try_into().expect("2"))),
            0xfe => u64::from(u32::from_le_bytes(self.take(4)?.try_into().expect("4"))),
            0xff => u64::from_le_bytes(self.take(8)?.try_into().expect("8")),
            small => u64::from(small),
        };
        Ok(value)
    }

    fn script(&mut self) -> Result<Vec<u8>, DevFeeError> {
        let len = self.compact_size()?;
        if len > 10_000 {
            return Err(DevFeeError::Unsupported("script too long"));
        }
        Ok(self.take(len as usize)?.to_vec())
    }
}

impl Coinbase {
    /// Parses a serialized coinbase.
    pub fn parse(bytes: &[u8]) -> Result<Self, DevFeeError> {
        let mut reader = Reader { bytes, at: 0 };
        let header: [u8; 20] = reader.take(20)?.try_into().expect("20 bytes");

        if u32::from_le_bytes(header[0..4].try_into().expect("4")) != V5_HEADER {
            return Err(DevFeeError::Unsupported("not version 5"));
        }

        let input_count = reader.compact_size()?;
        if input_count != 1 {
            return Err(DevFeeError::Unsupported("not exactly one input"));
        }

        let mut inputs = Vec::new();
        for _ in 0..input_count {
            let outpoint: [u8; 36] = reader.take(36)?.try_into().expect("36 bytes");
            let script = reader.script()?;
            let sequence: [u8; 4] = reader.take(4)?.try_into().expect("4 bytes");
            inputs.push((outpoint, script, sequence));
        }

        let output_count = reader.compact_size()?;
        if output_count == 0 || output_count > 100 {
            return Err(DevFeeError::Unsupported("output count"));
        }

        let mut outputs = Vec::new();
        for _ in 0..output_count {
            let value = i64::from_le_bytes(reader.take(8)?.try_into().expect("8 bytes"));
            let script = reader.script()?;
            outputs.push((value, script));
        }

        // nSpendsSapling = 0, nOutputsSapling = 0, nActionsOrchard = 0, and nothing after.
        if reader.take(3)? != [0, 0, 0] || reader.at != bytes.len() {
            return Err(DevFeeError::Unsupported("has shielded parts"));
        }

        Ok(Self {
            header,
            inputs,
            outputs,
        })
    }

    /// The serialized transaction.
    pub fn serialize(&self) -> Vec<u8> {
        let mut out = self.header.to_vec();
        write_compact_size(&mut out, self.inputs.len() as u64);
        for (outpoint, script, sequence) in &self.inputs {
            out.extend_from_slice(outpoint);
            write_compact_size(&mut out, script.len() as u64);
            out.extend_from_slice(script);
            out.extend_from_slice(sequence);
        }
        out.extend_from_slice(&self.outputs_bytes());
        out.extend_from_slice(&[0, 0, 0]);
        out
    }

    fn outputs_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_compact_size(&mut out, self.outputs.len() as u64);
        for (value, script) in &self.outputs {
            out.extend_from_slice(&value.to_le_bytes());
            write_compact_size(&mut out, script.len() as u64);
            out.extend_from_slice(script);
        }
        out
    }

    /// The ZIP 244 transaction ID, in internal (header) byte order.
    pub fn txid(&self) -> [u8; 32] {
        let header_digest = blake2b(b"ZTxIdHeadersHash", &self.header);

        let prevouts: Vec<u8> = self.inputs.iter().flat_map(|(o, _, _)| *o).collect();
        let sequences: Vec<u8> = self.inputs.iter().flat_map(|(_, _, s)| *s).collect();
        let mut outputs = Vec::new();
        for (value, script) in &self.outputs {
            outputs.extend_from_slice(&value.to_le_bytes());
            write_compact_size(&mut outputs, script.len() as u64);
            outputs.extend_from_slice(script);
        }

        let mut transparent = Vec::with_capacity(96);
        transparent.extend_from_slice(&blake2b(b"ZTxIdPrevoutHash", &prevouts));
        transparent.extend_from_slice(&blake2b(b"ZTxIdSequencHash", &sequences));
        transparent.extend_from_slice(&blake2b(b"ZTxIdOutputsHash", &outputs));
        let transparent_digest = blake2b(b"ZTxIdTranspaHash", &transparent);

        let sapling_digest = blake2b(b"ZTxIdSaplingHash", &[]);
        let orchard_digest = blake2b(b"ZTxIdOrchardHash", &[]);

        let mut personal = *b"ZcashTxHash_\0\0\0\0";
        personal[12..16].copy_from_slice(&self.header[8..12]);

        let mut all = Vec::with_capacity(128);
        all.extend_from_slice(&header_digest);
        all.extend_from_slice(&transparent_digest);
        all.extend_from_slice(&sapling_digest);
        all.extend_from_slice(&orchard_digest);

        blake2b(&personal, &all)
    }
}

/// BLAKE2b-256 with a 16-byte personalization.
fn blake2b(personal: &[u8], data: &[u8]) -> [u8; 32] {
    let hash = Params::new()
        .hash_length(32)
        .personal(personal)
        .hash(data);
    hash.as_bytes().try_into().expect("32 bytes")
}

/// The template with `ppm` of its largest coinbase output paid to `script`.
pub fn apply(
    template: &BlockTemplate,
    script: &[u8],
    ppm: u32,
) -> Result<BlockTemplate, DevFeeError> {
    let mut coinbase = Coinbase::parse(&template.coinbase_txn.data.0)?;

    let computed = coinbase.txid();
    let node = template.coinbase_txn.hash.internal_order();
    if computed != node {
        return Err(DevFeeError::TxidMismatch {
            computed: Hash32::from_internal_order(computed).display_hex(),
            node: template.coinbase_txn.hash.display_hex(),
        });
    }

    let (index, value) = coinbase
        .outputs
        .iter()
        .enumerate()
        .max_by_key(|(_, (value, _))| *value)
        .map(|(index, (value, _))| (index, *value))
        .ok_or(DevFeeError::Unsupported("no outputs"))?;

    let fee = i64::try_from(i128::from(value) * i128::from(ppm) / 1_000_000)
        .map_err(|_| DevFeeError::Unsupported("value"))?;

    if fee <= 0 || fee >= value {
        return Err(DevFeeError::Zero);
    }

    coinbase.outputs[index].0 = value - fee;
    coinbase.outputs.push((fee, script.to_vec()));

    let mut changed = template.clone();
    changed.coinbase_txn = TransactionTemplate {
        data: HexBytes(coinbase.serialize()),
        hash: Hash32::from_internal_order(coinbase.txid()),
    };
    changed.default_roots.merkle_root =
        Hash32::from_internal_order(merkle_root(&transaction_ids(&changed)));

    Ok(changed)
}

/// The fee output's value in a template the fee was applied to, for the log.
pub fn fee_value(template: &BlockTemplate, script: &[u8]) -> Option<i64> {
    let coinbase = Coinbase::parse(&template.coinbase_txn.data.0).ok()?;
    coinbase
        .outputs
        .iter()
        .rev()
        .find(|(_, s)| s == script)
        .map(|(value, _)| *value)
}
