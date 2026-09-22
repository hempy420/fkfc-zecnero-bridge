//! Tests for header assembly, nonce placement, and block serialization.

use super::*;
use crate::node::template::Hash32;

/// A `getblocktemplate` response whose merkle root, transaction IDs and target
/// agree with each other.
pub const TEMPLATE_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/data/template.json"
));

/// The extra nonce the expected values below were built with.
const EXTRA_NONCE: [u8; EXTRA_NONCE_LEN] = [
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10,
    0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c,
];

/// The proof-of-work input [`TEMPLATE_JSON`] and [`EXTRA_NONCE`] assemble to.
const EXPECTED_POW_INPUT: &str = concat!(
    "04000000",
    "8afe60aa3c8071410bc2cd95a03799e495692079ee58988f3702c42731ae744e",
    "d4961721fbf699205ae4838c2ced23d64f3b0a83e8144d4bce881c8d03d97f97",
    "d8ac5ea7014a1e0f0fe39e3ec57d0711e043e4b0eccc874d79a9809d4b875c03",
    "4bd2496b",
    "0000101e",
    "00000000",
    "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c",
);

/// The block that carries the same input with a nonce of `01000000`.
const EXPECTED_BLOCK: &str = concat!(
    "040000008afe60aa3c8071410bc2cd95a03799e495692079ee58988f3702c42731ae744e",
    "d4961721fbf699205ae4838c2ced23d64f3b0a83e8144d4bce881c8d03d97f97",
    "d8ac5ea7014a1e0f0fe39e3ec57d0711e043e4b0eccc874d79a9809d4b875c03",
    "4bd2496b0000101e010000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c",
    "00",
    "03",
    "050000807a65636e65726f20636f696e626173652066697874757265",
    "050000807a65636e65726f207472616e73616374696f6e206f6e65",
    "050000807a65636e65726f207472616e73616374696f6e2074776f",
);

/// The template fixture.
pub fn template() -> BlockTemplate {
    serde_json::from_str(TEMPLATE_JSON).expect("the fixture is a block template")
}

#[test]
fn assembles_the_proof_of_work_input() {
    let prefix = HeaderPrefix::new(&template(), EXTRA_NONCE).unwrap();

    assert_eq!(hex::encode(prefix.as_bytes()), EXPECTED_POW_INPUT);
    assert_eq!(prefix.as_bytes().len(), POW_INPUT_LEN);
}

#[test]
fn hash_fields_are_reversed_from_the_hex_the_node_prints() {
    let template = template();
    let prefix = HeaderPrefix::new(&template, EXTRA_NONCE).unwrap();
    let bytes = prefix.as_bytes();

    for (range, display_hex) in [
        (4..36, template.previous_block_hash.display_hex()),
        (36..68, template.default_roots.merkle_root.display_hex()),
        (68..100, template.block_commitments_hash.display_hex()),
    ] {
        let mut from_json = hex::decode(&display_hex).unwrap();
        from_json.reverse();

        assert_eq!(&bytes[range.clone()], from_json.as_slice(), "at {range:?}");

        // The header must not hold the display order the node printed.
        assert_ne!(&bytes[range.clone()], hex::decode(&display_hex).unwrap());
    }
}

#[test]
fn integer_fields_are_little_endian() {
    let template = template();
    let prefix = HeaderPrefix::new(&template, EXTRA_NONCE).unwrap();
    let bytes = prefix.as_bytes();

    assert_eq!(&bytes[0..4], template.version.to_le_bytes());
    assert_eq!(&bytes[100..104], template.cur_time.to_le_bytes());

    // `bits` arrives as big-endian hex and goes into the header little-endian,
    // so the two must be byte-reversed images of each other.
    assert_eq!(template.bits.0, 0x1e10_0000);
    assert_eq!(&bytes[104..108], [0x00, 0x00, 0x10, 0x1e]);
    assert_eq!(&bytes[104..108], template.bits.0.to_le_bytes());
}

#[test]
fn the_extra_nonce_lands_at_offset_112() {
    let prefix = HeaderPrefix::new(&template(), EXTRA_NONCE).unwrap();

    assert_eq!(EXTRA_NONCE_OFFSET, 112);
    assert_eq!(&prefix.as_bytes()[EXTRA_NONCE_OFFSET..], EXTRA_NONCE);
}

#[test]
fn n_time_is_the_node_s_time_held_inside_its_own_bounds() {
    let mut template = template();

    assert_eq!(n_time(&template).unwrap(), template.cur_time);

    template.cur_time = template.min_time - 1;
    assert_eq!(n_time(&template).unwrap(), template.min_time);

    template.cur_time = template.max_time + 1;
    assert_eq!(n_time(&template).unwrap(), template.max_time);

    template.min_time = template.max_time + 1;
    assert_eq!(
        n_time(&template),
        Err(AssemblyError::EmptyTimeRange {
            min_time: template.min_time,
            max_time: template.max_time,
        })
    );
}

#[test]
fn check_template_accepts_a_template_that_agrees_with_itself() {
    // 0x1e100000 is the genesis target of specification section 5.2.
    assert_eq!(
        check_template(&template(), Network::Mainnet).unwrap(),
        U256::one() << 236usize
    );
}

#[test]
fn check_template_rejects_a_merkle_root_that_is_not_the_root_of_its_transactions() {
    let mut template = template();
    template.transactions.swap(0, 1);

    assert!(matches!(
        check_template(&template, Network::Mainnet),
        Err(AssemblyError::MerkleRootMismatch { .. })
    ));
}

#[test]
fn check_template_rejects_a_target_that_disagrees_with_nbits() {
    let mut template = template();
    template.target.0 = U256::one() << 235usize;

    assert!(matches!(
        check_template(&template, Network::Mainnet),
        Err(AssemblyError::TargetMismatch { .. })
    ));
}

#[test]
fn check_template_takes_the_regtest_target_only_on_regtest() {
    // The template a Regtest node issues: nBits 0x207fffff, which is above the
    // PoWLimit of specification section 5.2 and is Regtest's own limit
    // (`docs/plans/spec-revision-regtest.md`).
    let mut template = template();
    template.bits.0 = 0x207f_ffff;
    template.target.0 = Network::Regtest.target_difficulty_limit();

    assert_eq!(
        check_template(&template, Network::Regtest).unwrap(),
        Network::Regtest.target_difficulty_limit()
    );

    for network in [Network::Mainnet, Network::Testnet] {
        assert_eq!(
            check_template(&template, network),
            Err(AssemblyError::Target(TargetError::AboveLimit(0x207f_ffff)))
        );
    }
}

#[test]
fn check_template_rejects_a_block_over_the_node_s_size_limit() {
    let mut template = template();
    template.size_limit = 100;

    assert!(matches!(
        check_template(&template, Network::Mainnet),
        Err(AssemblyError::BlockTooLarge { limit: 100, .. })
    ));
}

#[test]
fn the_miner_nonce_goes_in_at_offset_108() {
    let prefix = HeaderPrefix::new(&template(), EXTRA_NONCE).unwrap();
    let nonce = [0xde, 0xad, 0xbe, 0xef];
    let mined = prefix.with_miner_nonce(nonce);

    assert_eq!(NONCE_OFFSET, 108);
    assert_eq!(&mined[NONCE_OFFSET..NONCE_OFFSET + MINER_NONCE_LEN], nonce);
}

#[test]
fn the_nonce_bytes_keep_the_order_the_miner_sent_them_in() {
    // XMRig hexes the four bytes of its counter as they sit in memory, so
    // `01000000` means byte 108 is 0x01. A round trip through an integer on
    // either side would put it at 111 instead.
    let prefix = HeaderPrefix::new(&template(), EXTRA_NONCE).unwrap();
    let mined = prefix.with_miner_nonce([0x01, 0x00, 0x00, 0x00]);

    assert_eq!(mined[108], 0x01);
    assert_eq!(&mined[109..112], [0x00, 0x00, 0x00]);
}

#[test]
fn inserting_a_nonce_changes_nothing_but_those_four_bytes() {
    let prefix = HeaderPrefix::new(&template(), EXTRA_NONCE).unwrap();
    let mined = prefix.with_miner_nonce([0xff; MINER_NONCE_LEN]);
    let issued = prefix.as_bytes();

    assert_eq!(&mined[..NONCE_OFFSET], &issued[..NONCE_OFFSET]);

    // The extra nonce in particular: it identifies the job, and losing it
    // would make the submitted block a different one from the hashed header.
    assert_eq!(&mined[EXTRA_NONCE_OFFSET..], &issued[EXTRA_NONCE_OFFSET..]);
    assert_eq!(&mined[EXTRA_NONCE_OFFSET..], EXTRA_NONCE);

    assert_eq!(
        mined
            .iter()
            .zip(issued.iter())
            .filter(|(mined, issued)| mined != issued)
            .count(),
        MINER_NONCE_LEN
    );
}

#[test]
fn an_issued_job_blob_has_a_zero_miner_nonce() {
    let prefix = HeaderPrefix::new(&template(), EXTRA_NONCE).unwrap();
    let blob = prefix.job_blob().unwrap();

    assert_eq!(&blob[NONCE_OFFSET..EXTRA_NONCE_OFFSET], [0u8; 4]);
}

#[test]
fn a_job_blob_with_a_non_zero_miner_nonce_is_an_error() {
    // XMRig reads a non-zero nonce field as a nicehash job and cuts its own
    // nonce range to 2^24 without saying so, which is why this is refused
    // rather than logged.
    let prefix = HeaderPrefix::new(&template(), EXTRA_NONCE).unwrap();
    let mined = HeaderPrefix(prefix.with_miner_nonce([0x00, 0x00, 0x00, 0x01]));

    assert_eq!(
        mined.job_blob(),
        Err(AssemblyError::NonZeroMinerNonce("00000001".to_string()))
    );

    // Every byte of the field counts, including the first.
    let mined = HeaderPrefix(prefix.with_miner_nonce([0x01, 0x00, 0x00, 0x00]));

    assert_eq!(
        mined.job_blob(),
        Err(AssemblyError::NonZeroMinerNonce("01000000".to_string()))
    );
}

#[test]
fn serializes_the_block_the_node_takes() {
    let template = template();
    let prefix = HeaderPrefix::new(&template, EXTRA_NONCE).unwrap();
    let mined = prefix.with_miner_nonce([0x01, 0x00, 0x00, 0x00]);
    let block = serialize_block(&mined, &template);

    assert_eq!(hex::encode(&block), EXPECTED_BLOCK);
    assert_eq!(block.len(), block_size(&template));

    // The header is 141 bytes and ends in an empty solution (specification
    // section 5.6).
    assert_eq!(block[POW_INPUT_LEN], 0x00);
    assert_eq!(&block[..POW_INPUT_LEN], mined);

    // Then the transaction count, coinbase first.
    assert_eq!(block[HEADER_LEN], 0x03);
    assert_eq!(
        &block[HEADER_LEN + 1..HEADER_LEN + 1 + template.coinbase_txn.data.0.len()],
        template.coinbase_txn.data.0.as_slice()
    );
}

#[test]
fn the_block_identifier_is_sha256d_of_the_141_byte_header() {
    let template = template();
    let prefix = HeaderPrefix::new(&template, EXTRA_NONCE).unwrap();
    let mined = prefix.with_miner_nonce([0x01, 0x00, 0x00, 0x00]);

    let mut header = mined.to_vec();
    header.push(0x00);

    assert_eq!(block_hash(&mined), sha256d(&header));
    assert_eq!(
        hex::encode(block_hash(&mined)),
        "71228e68833eea0f11a987a2af7ab84c701ac35b6ec2d66f3192dc98187260c0"
    );

    // The identifier is not the proof-of-work input, and not its hash either:
    // specification section 5.4.3 hashes the first 140 bytes with RandomX.
    assert_ne!(block_hash(&mined).as_slice(), &mined[..32]);
    assert_ne!(block_hash(&mined), sha256d(&mined));
}

#[test]
fn compact_size_uses_the_shortest_encoding() {
    for (value, expected) in [
        (0u64, "00"),
        (1, "01"),
        (0xfc, "fc"),
        (0xfd, "fdfd00"),
        (0xff, "fdff00"),
        (0xffff, "fdffff"),
        (0x1_0000, "fe00000100"),
        (0xffff_ffff, "feffffffff"),
        (0x1_0000_0000, "ff0000000001000000"),
    ] {
        let mut out = Vec::new();
        write_compact_size(&mut out, value);

        assert_eq!(hex::encode(&out), expected, "for {value}");
    }
}

#[test]
fn the_merkle_root_duplicates_the_last_node_of_an_odd_level() {
    let leaf = |n: u8| [n; 32];

    assert_eq!(merkle_root(&[leaf(1)]), leaf(1));

    let mut pair = [0u8; 64];
    pair[..32].copy_from_slice(&leaf(1));
    pair[32..].copy_from_slice(&leaf(1));

    // Two of the same leaf, and one leaf duplicated, are the same tree.
    assert_eq!(merkle_root(&[leaf(1), leaf(1)]), sha256d(&pair));

    // Three leaves: the third is duplicated, then the two inner nodes joined.
    let mut left = [0u8; 64];
    left[..32].copy_from_slice(&leaf(1));
    left[32..].copy_from_slice(&leaf(2));

    let mut right = [0u8; 64];
    right[..32].copy_from_slice(&leaf(3));
    right[32..].copy_from_slice(&leaf(3));

    let mut root = [0u8; 64];
    root[..32].copy_from_slice(&sha256d(&left));
    root[32..].copy_from_slice(&sha256d(&right));

    assert_eq!(merkle_root(&[leaf(1), leaf(2), leaf(3)]), sha256d(&root));
}

#[test]
fn the_merkle_root_is_computed_over_internal_order_transaction_ids() {
    let template = template();
    let ids = transaction_ids(&template);

    assert_eq!(ids.len(), 3);
    assert_eq!(ids[0], template.coinbase_txn.hash.internal_order());
    assert_eq!(
        merkle_root(&ids),
        template.default_roots.merkle_root.internal_order()
    );

    // The same leaves in display order give a different root, which is the
    // mistake this check exists to catch.
    let reversed_ids: Vec<[u8; 32]> = ids
        .iter()
        .map(|id| Hash32::from_internal_order(*id))
        .map(|id| {
            let mut bytes = id.internal_order();
            bytes.reverse();
            bytes
        })
        .collect();

    assert_ne!(
        merkle_root(&reversed_ids),
        template.default_roots.merkle_root.internal_order()
    );
}
