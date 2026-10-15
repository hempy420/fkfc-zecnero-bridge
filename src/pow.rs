//! The RandomX-Zecnero proof of work of a share, recomputed in light mode on one
//! thread.
//!
//! The caches and virtual machines of `randomx-rs` cannot move between threads,
//! so, as in zecnerod (`zebra-chain/src/work/randomx.rs`) and the pool
//! (`zecnero-pool`, `src/verify.rs`), they live on a single hashing thread that
//! the stratum sessions send shares to.
//!
//! The proof-of-work value is the RandomX hash of the 140-byte input under the
//! key of its height (specification section 5.4.1). The thread keeps one cache,
//! for the most recent key, with one machine over it. Jobs for an older key are
//! retired when the tip that changes the key arrives, so no share needs a
//! second cache.

use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use randomx_rs::{RandomXCache, RandomXFlag, RandomXVM};
use thiserror::Error;
use tokio::sync::oneshot;

use crate::job::header::POW_INPUT_LEN;

#[cfg(test)]
mod tests;

/// RandomX's own test 1a, which zecnerod's `check_salt` hashes: key and input.
const SALT_CHECK_KEY: &[u8] = b"test key 000";
const SALT_CHECK_INPUT: &[u8] = b"This is a test";

/// Its hash under the Zecnero salt.
const SALT_CHECK_HASH: [u8; 32] = [
    0xa4, 0xc4, 0x57, 0x75, 0x5a, 0x56, 0x3a, 0x04, 0x93, 0x5e, 0xc0, 0x09, 0xf7, 0xe2, 0x07, 0x93,
    0x5a, 0x25, 0xa8, 0x47, 0x4d, 0x7a, 0xe5, 0x0e, 0x03, 0xec, 0xab, 0x77, 0x68, 0xa0, 0x2d, 0xaf,
];

/// A proof of work that could not be computed.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum VerifyError {
    /// The RandomX library failed.
    #[error("RandomX failed: {0}")]
    RandomX(String),

    /// The hashing thread has stopped.
    #[error("the RandomX thread has stopped")]
    Stopped,

    /// The library was not built with the Zecnero salt.
    #[error(
        "the RandomX library does not reproduce the Zecnero test vector (got {0}): build against \
         the Zecnero fork of RandomX"
    )]
    WrongSalt(String),
}

/// A request to the hashing thread.
enum Request {
    /// Hash one input, and answer.
    Check {
        key: [u8; 32],
        input: [u8; POW_INPUT_LEN],
        reply: oneshot::Sender<Result<[u8; 32], VerifyError>>,
    },

    /// Build the cache and machine for new work ahead of its first share.
    Prepare { key: [u8; 32] },
}

/// A handle to the hashing thread. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Verifier {
    sender: mpsc::Sender<Request>,
}

impl Verifier {
    /// Checks the library's salt, then starts the hashing thread.
    ///
    /// The check builds and drops a cache of its own, so it takes about as
    /// long as a key switch.
    pub fn start() -> Result<Self, VerifyError> {
        check_salt()?;

        let (sender, requests) = mpsc::channel::<Request>();

        thread::Builder::new()
            .name("randomx".into())
            .spawn(move || {
                let mut machine = LatestKey::default();

                for request in requests {
                    match request {
                        Request::Check { key, input, reply } => {
                            let result = machine
                                .get_or_try_insert_with(&key, build_machine)
                                .and_then(|vm| hash(vm, &input));
                            let _ = reply.send(result);
                        }
                        Request::Prepare { key } => {
                            if machine.get(&key).is_some() {
                                continue;
                            }

                            let started = Instant::now();

                            match machine.get_or_try_insert_with(&key, build_machine) {
                                Ok(_) => tracing::info!(
                                    key = %hex::encode(key),
                                    millis = started.elapsed().as_millis() as u64,
                                    "built a RandomX light-mode machine",
                                ),
                                Err(error) => {
                                    tracing::error!(%error, "could not build a RandomX machine")
                                }
                            }
                        }
                    }
                }
            })
            .map_err(|error| VerifyError::RandomX(error.to_string()))?;

        Ok(Self { sender })
    }

    /// The RandomX hash of `input` under `key`.
    ///
    /// Each connection waits for its share's answer before it reads its next
    /// request, so no more checks are queued than there are miners.
    pub async fn check(
        &self,
        key: [u8; 32],
        input: [u8; POW_INPUT_LEN],
    ) -> Result<[u8; 32], VerifyError> {
        let (reply, answer) = oneshot::channel();

        self.sender
            .send(Request::Check { key, input, reply })
            .map_err(|_| VerifyError::Stopped)?;

        answer.await.map_err(|_| VerifyError::Stopped)?
    }

    /// Builds the cache and machine for `key` ahead of the first share, if
    /// they are not there.
    pub fn prepare(&self, key: [u8; 32]) {
        let _ = self.sender.send(Request::Prepare { key });
    }
}

/// Checks that the library hashes with the Zecnero salt, as zecnerod does
/// before it starts.
pub fn check_salt() -> Result<(), VerifyError> {
    let vm = build_vm(build_cache(SALT_CHECK_KEY)?)?;
    let actual = hash(&vm, SALT_CHECK_INPUT)?;

    if actual != SALT_CHECK_HASH {
        return Err(VerifyError::WrongSalt(hex::encode(actual)));
    }

    Ok(())
}

/// The light-mode cache for `key`.
pub fn build_cache(key: &[u8]) -> Result<RandomXCache, VerifyError> {
    RandomXCache::new(RandomXFlag::get_recommended_flags(), key)
        .map_err(|error| VerifyError::RandomX(error.to_string()))
}

/// A light-mode machine over `cache`, with the recommended flags (never
/// `FLAG_FULL_MEM`).
pub fn build_vm(cache: RandomXCache) -> Result<RandomXVM, VerifyError> {
    RandomXVM::new(RandomXFlag::get_recommended_flags(), Some(cache), None)
        .map_err(|error| VerifyError::RandomX(error.to_string()))
}

/// The light-mode machine for `key`, over a cache of its own.
fn build_machine(key: &[u8; 32]) -> Result<RandomXVM, VerifyError> {
    build_vm(build_cache(key)?)
}

/// Hashes `input` with `vm`.
pub fn hash(vm: &RandomXVM, input: &[u8]) -> Result<[u8; 32], VerifyError> {
    let hash = vm
        .calculate_hash(input)
        .map_err(|error| VerifyError::RandomX(error.to_string()))?;

    hash.try_into()
        .map_err(|hash: Vec<u8>| VerifyError::RandomX(format!("a {}-byte hash", hash.len())))
}

/// A value built for the most recent key only.
///
/// Entries are found by key, so a key a reorganization brings back is built
/// again.
struct LatestKey<T> {
    entry: Option<([u8; 32], T)>,
}

impl<T> Default for LatestKey<T> {
    fn default() -> Self {
        Self { entry: None }
    }
}

impl<T> LatestKey<T> {
    /// The value for `key`, if it is the one built.
    fn get(&self, key: &[u8; 32]) -> Option<&T> {
        self.entry
            .as_ref()
            .filter(|(built, _)| built == key)
            .map(|(_, value)| value)
    }

    /// The value for `key`, built if another key's, or none, is there.
    fn get_or_try_insert_with<E>(
        &mut self,
        key: &[u8; 32],
        build: impl FnOnce(&[u8; 32]) -> Result<T, E>,
    ) -> Result<&mut T, E> {
        if self.get(key).is_none() {
            // The old value goes before the new one is built: a RandomX cache
            // is 256 MiB, and building first holds two at every key switch.
            // A failed build leaves nothing, and the next share builds again.
            self.entry = None;
            self.entry = Some((*key, build(key)?));
        }

        Ok(&mut self.entry.as_mut().expect("the entry was just built").1)
    }
}
