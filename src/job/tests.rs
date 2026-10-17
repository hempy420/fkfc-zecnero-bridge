//! Tests for the job store and the share rules.

use super::*;

use crate::config::Network;
use crate::job::header::tests::template;
use crate::job::header::EXTRA_NONCE_LEN;

/// A hash that meets any target: zero as a little-endian integer.
const WINNING_HASH: [u8; 32] = [0u8; 32];

/// A hash that meets no target below `PoWLimit`: its most significant byte is
/// `0xff`.
fn losing_hash() -> [u8; 32] {
    let mut hash = [0u8; 32];
    hash[31] = 0xff;

    hash
}

/// The session identifier of the connection most tests issue jobs to.
const OWNER: &str = "0000000000000001";

/// Claims a share and judges it as if the hash the bridge recomputed were the
/// one the miner sent.
fn accept(
    store: &mut JobStore,
    job_id: &str,
    nonce: [u8; MINER_NONCE_LEN],
    result: [u8; 32],
) -> Result<Share, ShareError> {
    store
        .claim(OWNER, job_id, nonce, result, None)?
        .judge(&result)
}

/// Work over the template fixture, at the given generation.
fn work(generation: u64) -> Arc<Work> {
    let template = template();
    let network_target = header::check_template(&template, Network::Mainnet).unwrap();

    Arc::new(Work {
        algorithm: Algorithm::V1,
        template: Arc::new(template),
        seed_hash: [0x11; 32],
        network_target,
        share_target: network_target,
        generation,
    })
}

/// Work over the template fixture under `rx/zecnero2`.
fn work_v2(generation: u64) -> Arc<Work> {
    let mut template = template();
    template.algo = Some("rx/zecnero2".to_string());
    let network_target = header::check_template(&template, Network::Mainnet).unwrap();

    Arc::new(Work {
        algorithm: template.algorithm().unwrap(),
        template: Arc::new(template),
        seed_hash: [0x11; 32],
        network_target,
        share_target: network_target,
        generation,
    })
}

/// A prefix over the given work, with a recognisable extra nonce.
fn prefix(work: &Work, tag: u8) -> HeaderPrefix {
    HeaderPrefix::new(&work.template, [tag; EXTRA_NONCE_LEN]).unwrap()
}

#[test]
fn a_winning_share_becomes_a_block() {
    let mut store = JobStore::new(8, 8);
    let work = work(1);
    let job_id = store.insert(OWNER, work.clone(), prefix(&work, 0xaa));

    let Ok(Share::Block(block)) = accept(&mut store, &job_id, [1, 0, 0, 0], WINNING_HASH) else {
        panic!("a zero hash meets every target");
    };

    assert_eq!(block.height, work.template.height);

    // The block carries the nonce that was submitted, at offset 108.
    let bytes = hex::decode(&block.hex).unwrap();
    assert_eq!(&bytes[108..112], [1, 0, 0, 0]);
    assert_eq!(&bytes[112..140], [0xaa; EXTRA_NONCE_LEN]);

    // And the identifier is of the block that was assembled, not of the job.
    assert_eq!(
        block.block_hash,
        header::block_hash(bytes[..140].try_into().unwrap())
    );
    assert_eq!(block.block_hash_display().len(), 64);
}

#[test]
fn a_share_below_the_network_target_but_above_the_share_target_is_not_submitted() {
    let mut store = JobStore::new(8, 8);
    let mut work = (*work(1)).clone();

    // An easier share target, as `share_difficulty` gives.
    work.share_target = work.network_target << 4usize;
    let work = Arc::new(work);

    let job_id = store.insert(OWNER, work.clone(), prefix(&work, 0xbb));

    // A hash between the two targets.
    let mut hash = [0u8; 32];
    hash[29] = 0x40;
    assert!(target::hash_meets_target(&hash, work.share_target));
    assert!(!target::hash_meets_target(&hash, work.network_target));

    assert_eq!(
        accept(&mut store, &job_id, [2, 0, 0, 0], hash),
        Ok(Share::ShareOnly)
    );
}

#[test]
fn a_share_above_the_job_target_is_rejected() {
    let mut store = JobStore::new(8, 8);
    let work = work(1);
    let job_id = store.insert(OWNER, work.clone(), prefix(&work, 0xcc));

    assert_eq!(
        accept(&mut store, &job_id, [3, 0, 0, 0], losing_hash()),
        Err(ShareError::LowDifficulty)
    );
}

#[test]
fn a_share_for_a_job_the_bridge_never_issued_is_rejected() {
    let mut store = JobStore::new(8, 8);
    let work = work(1);
    store.insert(OWNER, work.clone(), prefix(&work, 0xdd));

    assert_eq!(
        accept(&mut store, "not a job", [0, 0, 0, 0], WINNING_HASH),
        Err(ShareError::UnknownJob)
    );
}

#[test]
fn the_same_nonce_is_only_accepted_once_for_a_job() {
    let mut store = JobStore::new(8, 8);
    let work = work(1);
    let job_id = store.insert(OWNER, work.clone(), prefix(&work, 0xee));

    assert!(accept(&mut store, &job_id, [4, 0, 0, 0], WINNING_HASH).is_ok());
    assert_eq!(
        accept(&mut store, &job_id, [4, 0, 0, 0], WINNING_HASH),
        Err(ShareError::DuplicateShare)
    );

    // A different nonce for the same job is still fine, and the same nonce for
    // a different job is a different search.
    assert!(accept(&mut store, &job_id, [5, 0, 0, 0], WINNING_HASH).is_ok());

    let other = store.insert(OWNER, work.clone(), prefix(&work, 0xef));
    assert!(accept(&mut store, &other, [4, 0, 0, 0], WINNING_HASH).is_ok());
}

#[test]
fn work_for_a_superseded_tip_is_refused() {
    let mut store = JobStore::new(8, 8);

    let old = work(1);
    let old_job = store.insert(OWNER, old.clone(), prefix(&old, 0x01));

    let new = work(2);
    let new_job = store.insert(OWNER, new.clone(), prefix(&new, 0x02));

    store.retire_before(2);

    // The old job is still known, so the miner is told its work was late
    // rather than that the job never existed.
    assert_eq!(
        accept(&mut store, &old_job, [0, 0, 0, 0], WINNING_HASH),
        Err(ShareError::StaleJob)
    );
    assert!(accept(&mut store, &new_job, [0, 0, 0, 0], WINNING_HASH).is_ok());
}

#[test]
fn only_the_most_recent_jobs_are_kept() {
    let mut store = JobStore::new(2, 2);
    let work = work(1);

    let first = store.insert(OWNER, work.clone(), prefix(&work, 0x01));
    let second = store.insert(OWNER, work.clone(), prefix(&work, 0x02));
    let third = store.insert(OWNER, work.clone(), prefix(&work, 0x03));

    // The dropped job was real work, so the miner is told it was late.
    assert_eq!(
        accept(&mut store, &first, [0, 0, 0, 0], WINNING_HASH),
        Err(ShareError::StaleJob)
    );
    assert!(accept(&mut store, &second, [0, 0, 0, 0], WINNING_HASH).is_ok());
    assert!(accept(&mut store, &third, [0, 0, 0, 0], WINNING_HASH).is_ok());
}

#[test]
fn job_identifiers_are_not_reused() {
    let mut store = JobStore::new(4, 4);
    let work = work(1);

    let ids: Vec<String> = (0..16)
        .map(|_| store.insert(OWNER, work.clone(), prefix(&work, 0x01)))
        .collect();

    let unique: std::collections::HashSet<&String> = ids.iter().collect();

    assert_eq!(unique.len(), ids.len());
}

#[test]
fn a_share_difficulty_makes_shares_easier_and_never_harder_than_a_block() {
    let network = U256::one() << 236usize;

    assert_eq!(share_target(network, None), network);
    assert_eq!(share_target(network, Some(0)), network);

    // Easier than the network's: the share target is 2^256 / D, above the
    // network target, so shares arrive before blocks do.
    let easy = share_target(network, Some(1_000));
    assert_eq!(easy, U256::MAX / U256::from(1_000u64));
    assert!(easy > network);

    // Harder than the network's: every block is still a share.
    assert_eq!(share_target(network, Some(u64::MAX)), network);
}

#[test]
fn the_job_target_carries_the_share_difficulty_a_miner_displays() {
    // XMRig reads an 8-byte target as a little-endian u64 and shows the
    // difficulty `0xffffffffffffffff / target`.
    for difficulty in [1_000u64, 10_000, 30_000] {
        let target = share_target(U256::one() << 236usize, Some(difficulty));
        let job_target = u64::from_le_bytes(target::stratum_target(target).unwrap());

        assert_eq!(job_target, u64::MAX / difficulty);
        assert_eq!(u64::MAX / job_target, difficulty);
    }
}

#[test]
fn a_share_whose_hash_is_not_the_recomputed_one_is_invalid() {
    let mut store = JobStore::new(8, 8);
    let work = work(1);
    let job_id = store.insert(OWNER, work.clone(), prefix(&work, 0x01));

    // A zero hash passes every check that needs no hashing, and is then
    // compared with what the bridge recomputed for that nonce.
    let claim = store
        .claim(OWNER, &job_id, [1, 0, 0, 0], WINNING_HASH, None)
        .unwrap();
    assert_eq!(&claim.pow_input[108..112], [1, 0, 0, 0]);

    assert_eq!(claim.judge(&losing_hash()), Err(ShareError::InvalidShare));
    assert_eq!(ShareError::InvalidShare.to_string(), "Invalid share");

    // The nonce was used up: sending the same claim again is a duplicate.
    assert_eq!(
        store
            .claim(OWNER, &job_id, [1, 0, 0, 0], WINNING_HASH, None)
            .unwrap_err(),
        ShareError::DuplicateShare
    );
}

#[test]
fn the_recomputed_hash_decides_both_targets() {
    let mut store = JobStore::new(8, 8);
    let mut work = (*work(1)).clone();
    work.share_target = work.network_target << 4usize;
    let work = Arc::new(work);
    let job_id = store.insert(OWNER, work.clone(), prefix(&work, 0x02));

    // A hash between the two targets, sent and recomputed alike: a share.
    let mut between = [0u8; 32];
    between[29] = 0x40;
    let claim = store
        .claim(OWNER, &job_id, [2, 0, 0, 0], between, None)
        .unwrap();
    assert_eq!(claim.judge(&between), Ok(Share::ShareOnly));

    // The same, under the network target: a block from this work's
    // generation.
    let claim = store
        .claim(OWNER, &job_id, [3, 0, 0, 0], WINNING_HASH, None)
        .unwrap();
    let Ok(Share::Block(block)) = claim.judge(&WINNING_HASH) else {
        panic!("a recomputed zero hash meets every target");
    };
    assert_eq!(block.generation, 1);
    assert_eq!(&hex::decode(&block.hex).unwrap()[108..112], [3, 0, 0, 0]);
}

#[test]
fn one_connection_s_jobs_never_push_out_another_s() {
    let mut store = JobStore::new(64, 2);
    let work = work(1);
    let (busy, other) = ("00000000000000aa", "00000000000000bb");

    let theirs = store.insert(other, work.clone(), prefix(&work, 0x0b));

    // Forty jobs for one connection, as forty logins each issuing one would
    // give: it keeps its own two newest, and nothing of the other's goes.
    let mine: Vec<String> = (0..40)
        .map(|_| store.insert(busy, work.clone(), prefix(&work, 0x0a)))
        .collect();
    assert_eq!(store.held_by(busy), 2);
    assert_eq!(store.held_by(other), 1);

    let claim = store
        .claim(other, &theirs, [1, 0, 0, 0], WINNING_HASH, None)
        .unwrap();
    assert!(claim.judge(&WINNING_HASH).is_ok());

    // The busy connection's dropped jobs are late work, its newest still good.
    assert_eq!(
        store
            .claim(busy, &mine[0], [1, 0, 0, 0], WINNING_HASH, None)
            .unwrap_err(),
        ShareError::StaleJob
    );
    assert!(store
        .claim(busy, &mine[39], [1, 0, 0, 0], WINNING_HASH, None)
        .is_ok());
}

#[test]
fn another_connection_s_job_is_not_one_of_this_connection_s() {
    let mut store = JobStore::new(8, 4);
    let work = work(1);
    let job_id = store.insert("00000000000000aa", work.clone(), prefix(&work, 0x01));

    assert_eq!(
        store
            .claim(
                "00000000000000bb",
                &job_id,
                [1, 0, 0, 0],
                WINNING_HASH,
                None
            )
            .unwrap_err(),
        ShareError::UnknownJob
    );

    // And its nonce was not used up by the attempt.
    assert!(store
        .claim(
            "00000000000000aa",
            &job_id,
            [1, 0, 0, 0],
            WINNING_HASH,
            None
        )
        .is_ok());
}

#[test]
fn an_identifier_the_store_never_issued_is_an_invalid_job_id() {
    let mut store = JobStore::new(8, 4);
    let work = work(1);
    store.insert(OWNER, work.clone(), prefix(&work, 0x01));

    // Issued: 1. A later number, another width, and upper case were never
    // handed out.
    for job_id in [
        "0000000000000002",
        "1",
        "000000000000000A",
        "00000000000000001",
    ] {
        assert_eq!(
            store
                .claim(OWNER, job_id, [1, 0, 0, 0], WINNING_HASH, None)
                .unwrap_err(),
            ShareError::UnknownJob,
            "{job_id}"
        );
    }
}

#[test]
fn retired_jobs_and_a_closed_connection_s_jobs_are_dropped() {
    let mut store = JobStore::new(8, 4);
    let (old, new) = (work(1), work(2));
    store.insert(OWNER, old.clone(), prefix(&old, 0x01));
    store.insert(OWNER, new.clone(), prefix(&new, 0x02));
    store.insert("00000000000000bb", new.clone(), prefix(&new, 0x03));

    store.retire_before(2);
    assert_eq!(store.held_by(OWNER), 1);

    store.remove_owner(OWNER);
    assert_eq!(store.held_by(OWNER), 0);
    assert_eq!(store.held_by("00000000000000bb"), 1);
}

#[test]
fn a_low_difficulty_share_is_not_recorded() {
    let mut store = JobStore::new(8, 8);
    let mut work = (*work(1)).clone();

    // A hard share target, so the losing hash is below it.
    work.share_target = work.network_target;
    let work = Arc::new(work);
    let job_id = store.insert(OWNER, work.clone(), prefix(&work, 0x77));

    // A share whose hash does not meet the target is refused without its nonce
    // being kept, so a stream of junk shares cannot grow the set without bound.
    for nonce in 0u32..32 {
        assert_eq!(
            store.claim(OWNER, &job_id, nonce.to_le_bytes(), losing_hash(), None),
            Err(ShareError::LowDifficulty),
        );
    }

    assert_eq!(store.submitted_count(&job_id), 0);
}

#[test]
fn a_job_stops_taking_nonces_at_its_cap() {
    let mut store = JobStore::new(8, 8).with_nonce_cap(4);
    let work = work(1);
    let job_id = store.insert(OWNER, work.clone(), prefix(&work, 0x88));

    // Four distinct target-meeting nonces fill the set.
    for nonce in 0u32..4 {
        assert!(accept(&mut store, &job_id, nonce.to_le_bytes(), WINNING_HASH).is_ok());
    }

    assert_eq!(store.submitted_count(&job_id), 4);

    // A fifth distinct nonce is refused, and the set does not grow.
    assert_eq!(
        store.claim(OWNER, &job_id, 4u32.to_le_bytes(), WINNING_HASH, None),
        Err(ShareError::NonceSetFull),
    );
    assert_eq!(store.submitted_count(&job_id), 4);

    // A nonce already in the set is still a duplicate, not a full-set refusal.
    assert_eq!(
        store.claim(OWNER, &job_id, 0u32.to_le_bytes(), WINNING_HASH, None),
        Err(ShareError::DuplicateShare),
    );
}

#[test]
fn work_carries_the_template_s_algorithm() {
    assert_eq!(work(1).algorithm, Algorithm::V1);
    assert_eq!(work_v2(1).algorithm, Algorithm::V2);
}

#[test]
fn a_share_naming_its_job_s_algorithm_is_judged_under_either() {
    let mut store = JobStore::new(8, 4);
    let v1 = work(1);
    let v2 = work_v2(1);

    let v1_job = store.insert(OWNER, v1.clone(), prefix(&v1, 0x01));
    let v2_job = store.insert(OWNER, v2.clone(), prefix(&v2, 0x02));

    // Under rx/zecnero2 `result` is the commitment, which is what meets the
    // target; the store claims it exactly as it claims a v1 hash. (The winning
    // value is recomputed in pow.rs; here it is passed through `judge`.)
    let Ok(Share::Block(block)) = store
        .claim(
            OWNER,
            &v2_job,
            [1, 0, 0, 0],
            WINNING_HASH,
            Some(Algorithm::V2),
        )
        .unwrap()
        .judge(&WINNING_HASH)
    else {
        panic!("a zero commitment meets every target");
    };
    assert_eq!(block.algorithm, Algorithm::V2);

    let Ok(Share::Block(block)) = store
        .claim(
            OWNER,
            &v1_job,
            [1, 0, 0, 0],
            WINNING_HASH,
            Some(Algorithm::V1),
        )
        .unwrap()
        .judge(&WINNING_HASH)
    else {
        panic!("a zero hash meets every target");
    };
    assert_eq!(block.algorithm, Algorithm::V1);

    // No algorithm named: the job's is assumed, as before NU2.
    assert!(store
        .claim(OWNER, &v2_job, [2, 0, 0, 0], WINNING_HASH, None)
        .is_ok());
}

#[test]
fn a_share_naming_another_algorithm_than_its_job_s_is_refused_and_keeps_its_nonce() {
    let mut store = JobStore::new(8, 4);
    let v1 = work(1);
    let v2 = work_v2(1);
    let v1_job = store.insert(OWNER, v1.clone(), prefix(&v1, 0x01));
    let v2_job = store.insert(OWNER, v2.clone(), prefix(&v2, 0x02));

    assert_eq!(
        store
            .claim(
                OWNER,
                &v2_job,
                [1, 0, 0, 0],
                WINNING_HASH,
                Some(Algorithm::V1)
            )
            .unwrap_err(),
        ShareError::WrongAlgorithm,
    );
    assert_eq!(
        store
            .claim(
                OWNER,
                &v1_job,
                [1, 0, 0, 0],
                WINNING_HASH,
                Some(Algorithm::V2)
            )
            .unwrap_err(),
        ShareError::WrongAlgorithm,
    );
    assert_eq!(ShareError::WrongAlgorithm.to_string(), "Wrong algorithm");

    // A wrong-algorithm share is not bad and did not record its nonce, so the
    // right share still counts.
    assert!(!ShareError::WrongAlgorithm.is_bad());
    assert!(store
        .claim(
            OWNER,
            &v2_job,
            [1, 0, 0, 0],
            WINNING_HASH,
            Some(Algorithm::V2)
        )
        .is_ok());
}
