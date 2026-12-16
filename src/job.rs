//! Work derived from a block template, and the jobs issued from it.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use thiserror::Error;

use self::header::{HeaderPrefix, MINER_NONCE_LEN, POW_INPUT_LEN};
use self::u256::U256;
use crate::node::template::BlockTemplate;
use crate::stratum::messages::Algorithm;

pub mod header;
pub mod target;
pub mod u256;

#[cfg(test)]
mod tests;

/// One block template, with everything derived from it that a job needs.
///
/// Shared by every connection: the parts that differ per miner are the extra
/// nonce and the job identifier, which live in [`Job`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Work {
    /// The template the node gave.
    pub template: Arc<BlockTemplate>,

    /// The RandomX key for the template's height, in the byte order RandomX
    /// consumes (specification section 5.4.2).
    pub seed_hash: [u8; 32],

    /// The target a block must meet, expanded from the template's `bits`
    /// (specification section 5.5.1).
    pub network_target: U256,

    /// The target a share must meet to be acknowledged, which is the network
    /// target unless an easier one is configured.
    pub share_target: U256,

    /// Counts templates, so that work for a superseded tip can be retired.
    pub generation: u64,

    /// The proof-of-work algorithm, from the template's `algo`
    /// ([`BlockTemplate::algorithm`]). It decides what the bridge recomputes
    /// and what a share's `result` is: the RandomX hash under `rx/zecnero`,
    /// its commitment under `rx/zecnero2`. Either way `result` is what meets
    /// the target.
    pub algorithm: Algorithm,
}

/// A share that met its job's target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Share {
    /// The share meets the network target: a block to submit.
    Block(Box<BlockSubmission>),

    /// The share meets only the configured share target, so it is
    /// acknowledged and logged but not submitted.
    ShareOnly,
}

/// A block assembled from a winning share.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlockSubmission {
    /// The height of the block.
    pub height: u32,

    /// The algorithm the block was mined under.
    pub algorithm: Algorithm,

    /// The generation of the work the block was cut from
    /// ([`Work::generation`]), so that the node is given at most one block per
    /// template.
    pub generation: u64,

    /// The block identifier of specification section 5.6, for logging.
    pub block_hash: [u8; 32],

    /// The serialized block, hex-encoded for `submitblock`.
    pub hex: String,
}

impl BlockSubmission {
    /// The block identifier the way the node prints it.
    pub fn block_hash_display(&self) -> String {
        let mut bytes = self.block_hash;
        bytes.reverse();

        hex::encode(bytes)
    }
}

/// Why a share was not accepted.
///
/// The messages are the ones of `docs/plans/bridge-miner-contract.md`
/// section 6, which a miner shows to its operator.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum ShareError {
    /// The job is not one this bridge issued to this connection.
    #[error("Invalid job id")]
    UnknownJob,

    /// The job was issued for a tip that has since been replaced, or was
    /// dropped to make room for the connection's newer jobs.
    #[error("Job not found")]
    StaleJob,

    /// This nonce was already submitted for this job.
    #[error("Duplicate share")]
    DuplicateShare,

    /// The hash does not meet the job's target.
    #[error("Low difficulty share")]
    LowDifficulty,

    /// The RandomX hash the bridge recomputed is not the one the miner sent.
    #[error("Invalid share")]
    InvalidShare,

    /// This job has already recorded as many nonces as it keeps, so no further
    /// share for it is taken. A miner sees new work on the next template.
    #[error("Too many shares for this job")]
    NonceSetFull,

    /// The share names an algorithm other than its job's.
    #[error("Wrong algorithm")]
    WrongAlgorithm,
}

impl ShareError {
    /// Whether the share is bad: its proof of work is wrong. Bad shares in a
    /// row close a connection. A late or repeated share, and one below the
    /// target, does not count.
    pub fn is_bad(self) -> bool {
        matches!(self, Self::InvalidShare)
    }
}

/// The jobs the bridge has issued recently, across every connection.
///
/// Each connection holds at most `per_connection` of them: its new job drops
/// its own oldest, so no connection can push another's work out of the store.
#[derive(Debug)]
pub struct JobStore {
    /// Issued jobs, oldest first.
    jobs: VecDeque<Job>,

    /// How many jobs to keep in all.
    keep: usize,

    /// How many jobs to keep for one connection.
    per_connection: usize,

    /// The most nonces one job records before it takes no more
    /// ([`StratumConfig::max_nonces_per_job`](crate::config::StratumConfig::max_nonces_per_job)).
    max_nonces: usize,

    /// Jobs from generations below this one are worthless.
    stale_before: u64,

    /// Counts issued jobs, for identifiers.
    next_id: u64,
}

/// One job, issued to one connection.
#[derive(Debug)]
struct Job {
    /// The identifier the miner echoes back.
    id: String,

    /// The session identifier of the connection the job was issued to.
    owner: String,

    /// The work the job was cut from.
    work: Arc<Work>,

    /// The proof-of-work input, with this connection's extra nonce and a zero
    /// miner nonce.
    prefix: HeaderPrefix,

    /// The share target this job was issued at (FKFC: per connection).
    share_target: U256,

    /// The miner nonces already submitted for this job.
    submitted: HashSet<[u8; MINER_NONCE_LEN]>,
}

impl JobStore {
    /// A store that keeps the most recent `keep` jobs, and at most
    /// `per_connection` of them for one connection
    /// ([`StratumConfig::job_limits`](crate::config::StratumConfig::job_limits)).
    pub fn new(keep: usize, per_connection: usize) -> Self {
        Self {
            jobs: VecDeque::new(),
            keep: keep.max(1),
            per_connection: per_connection.max(1),
            max_nonces: crate::config::DEFAULT_MAX_NONCES_PER_JOB,
            stale_before: 0,
            next_id: 0,
        }
    }

    /// Sets the most nonces one job records before it takes no more.
    ///
    /// A share that meets its target records its nonce, so a chain whose share
    /// target is easy, or a low `share_difficulty`, can make the set grow. The
    /// cap bounds the memory one job holds; at least one nonce is always taken.
    pub fn with_nonce_cap(mut self, max_nonces: usize) -> Self {
        self.max_nonces = max_nonces.max(1);
        self
    }

    /// Records a job issued to the connection `owner` and returns the
    /// identifier to send the miner.
    ///
    /// A connection that already holds `per_connection` jobs loses its own
    /// oldest. With the limits of `job_limits` and every closed connection's
    /// jobs dropped, the overall limit is never what removes a job.
    pub fn insert(&mut self, owner: &str, work: Arc<Work>, prefix: HeaderPrefix) -> String {
        let share_target = work.share_target;
        self.insert_with_target(owner, work, prefix, share_target)
    }

    /// [`Self::insert`] at a share target of the caller's (FKFC auto-tune). A
    /// target harder than the network's is raised to it.
    pub fn insert_with_target(
        &mut self,
        owner: &str,
        work: Arc<Work>,
        prefix: HeaderPrefix,
        share_target: U256,
    ) -> String {
        let share_target = std::cmp::max(share_target, work.network_target);
        self.next_id += 1;
        let id = format!("{:016x}", self.next_id);

        if self.jobs.iter().filter(|job| job.owner == owner).count() >= self.per_connection {
            if let Some(oldest) = self.jobs.iter().position(|job| job.owner == owner) {
                self.jobs.remove(oldest);
            }
        }

        self.jobs.push_back(Job {
            id: id.clone(),
            owner: owner.to_string(),
            work,
            prefix,
            share_target,
            submitted: HashSet::new(),
        });

        while self.jobs.len() > self.keep {
            self.jobs.pop_front();
        }

        id
    }

    /// Marks every job below `generation` worthless, after a tip change, and
    /// drops them.
    ///
    /// A share for a dropped job is still answered `Job not found` rather than
    /// `Invalid job id` (see [`JobStore::claim`]), which tells the operator
    /// that the work was real but late.
    pub fn retire_before(&mut self, generation: u64) {
        self.stale_before = generation;
        self.jobs.retain(|job| job.work.generation >= generation);
    }

    /// Drops the jobs of a connection that has closed.
    pub fn remove_owner(&mut self, owner: &str) {
        self.jobs.retain(|job| job.owner != owner);
    }

    /// The jobs the connection `owner` holds.
    pub fn held_by(&self, owner: &str) -> usize {
        self.jobs.iter().filter(|job| job.owner == owner).count()
    }

    /// How many nonces have been recorded for `job_id`, for tests that a junk
    /// share leaves the set empty and that it stops at the cap.
    #[cfg(test)]
    pub fn submitted_count(&self, job_id: &str) -> usize {
        self.jobs
            .iter()
            .find(|job| job.id == job_id)
            .map_or(0, |job| job.submitted.len())
    }

    /// Whether `job_id` is an identifier this store issued, whether or not it
    /// still holds the job.
    fn issued(&self, job_id: &str) -> bool {
        job_id.len() == 16
            && job_id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            && u64::from_str_radix(job_id, 16).is_ok_and(|id| (1..=self.next_id).contains(&id))
    }

    /// Checks a share against its job before any hashing, and records its
    /// nonce.
    ///
    /// `result` is the value the job's algorithm compares with the target: the
    /// RandomX hash under `rx/zecnero`, its commitment under `rx/zecnero2`. It
    /// is not taken on the miner's word: this passes only what costs nothing
    /// to check, and [`Claim::judge`] compares it with what the bridge
    /// recomputes for the job's algorithm. `owner` is the connection the share
    /// comes from: another connection's job is not one of its own. `algorithm`
    /// is the one the share names, if it names one, and must be the job's.
    ///
    /// The claim is owned, so the caller can release the store's lock before
    /// hashing.
    pub fn claim(
        &mut self,
        owner: &str,
        job_id: &str,
        nonce: [u8; MINER_NONCE_LEN],
        result: [u8; 32],
        algorithm: Option<Algorithm>,
    ) -> Result<Claim, ShareError> {
        let stale_before = self.stale_before;
        let max_nonces = self.max_nonces;
        let issued = self.issued(job_id);

        let Some(job) = self.jobs.iter_mut().find(|job| job.id == job_id) else {
            return Err(if issued {
                ShareError::StaleJob
            } else {
                ShareError::UnknownJob
            });
        };

        if job.owner != owner {
            return Err(ShareError::UnknownJob);
        }

        if job.work.generation < stale_before {
            return Err(ShareError::StaleJob);
        }

        // Before the nonce is recorded, so a share named for the wrong
        // algorithm can be resubmitted under the right one.
        if algorithm.is_some_and(|algorithm| algorithm != job.work.algorithm) {
            return Err(ShareError::WrongAlgorithm);
        }

        // The miner's own hash first: a share that does not even claim the
        // target costs no hash and leaves no nonce behind, so a stream of junk
        // shares cannot grow the set.
        if !target::hash_meets_target(&result, job.share_target) {
            return Err(ShareError::LowDifficulty);
        }

        if job.submitted.contains(&nonce) {
            return Err(ShareError::DuplicateShare);
        }

        // Only nonces that meet the target are recorded, and no more than the
        // cap, so one job holds a bounded set however easy the share target is.
        if job.submitted.len() >= max_nonces {
            return Err(ShareError::NonceSetFull);
        }

        job.submitted.insert(nonce);

        Ok(Claim {
            work: job.work.clone(),
            pow_input: job.prefix.with_miner_nonce(nonce),
            share_target: job.share_target,
            result,
        })
    }
}

/// A share that passed every check that needs no hashing, waiting for its
/// proof of work.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Claim {
    /// The work the share's job was cut from.
    pub work: Arc<Work>,

    /// The proof-of-work input the miner hashed: its job's prefix with the
    /// share's nonce.
    pub pow_input: [u8; POW_INPUT_LEN],

    /// The share target of the job the share is for.
    pub share_target: U256,

    /// The value the miner says meets the target: the RandomX hash under
    /// `rx/zecnero`, its commitment under `rx/zecnero2`
    /// ([`Work::algorithm`]).
    result: [u8; 32],
}

impl Claim {
    /// Judges the share by the proof-of-work value the bridge recomputed for
    /// it (`computed`) and, if it is a block, assembles it.
    ///
    /// `computed` is what the job's algorithm compares with the target: the
    /// RandomX hash under `rx/zecnero`, its commitment under `rx/zecnero2`
    /// ([`crate::pow::Verifier::check`]). The miner's `result` must be that
    /// value. Both targets are then compared with it.
    pub fn judge(self, computed: &[u8; 32]) -> Result<Share, ShareError> {
        if *computed != self.result {
            return Err(ShareError::InvalidShare);
        }

        if !target::hash_meets_target(computed, self.share_target) {
            return Err(ShareError::LowDifficulty);
        }

        if !target::hash_meets_target(computed, self.work.network_target) {
            return Ok(Share::ShareOnly);
        }

        Ok(Share::Block(Box::new(BlockSubmission {
            height: self.work.template.height,
            algorithm: self.work.algorithm,
            generation: self.work.generation,
            block_hash: header::block_hash(&self.pow_input),
            hex: hex::encode(header::serialize_block(
                &self.pow_input,
                &self.work.template,
            )),
        })))
    }
}

/// The target a share must meet, from the network target and an optional
/// stratum difficulty.
///
/// A difficulty `D` is the stratum convention: the target is `2^256 / D`, so a
/// share takes `D` hashes on average, and a miner reads the difficulty back
/// from the job's 64-bit target as `2^64 / target`. The share target is the
/// easier (larger) of that and the network target: an easier share target lets
/// a miner show progress on a chain whose real difficulty is high, and a share
/// difficulty harder than the network's must not make a block harder to find.
/// Either way it never lets a block through that the network target would
/// not: [`Claim::judge`] checks both.
pub fn share_target(network_target: U256, difficulty: Option<u64>) -> U256 {
    match difficulty {
        Some(difficulty) if difficulty > 0 => {
            std::cmp::max(network_target, U256::MAX / U256::from(difficulty))
        }
        _ => network_target,
    }
}
