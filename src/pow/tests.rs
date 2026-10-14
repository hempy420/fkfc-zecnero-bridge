//! Tests for the share proof-of-work checks.

use std::cell::Cell;
use std::rc::Rc;

use super::*;

/// `chain_height_1` and `epoch_height_2113` of the `rx/zecnero` vectors
/// (randomx-vectors, `vectors.json`): key, 140-byte header input, hash.
const VECTORS: [(&str, &str, &str); 2] = [
    (
        "d085a20629600cdc33434aba1a204bbcef5cc35b8d8f6a8afc75cb1248a943a5",
        "04000000d085a20629600cdc33434aba1a204bbcef5cc35b8d8f6a8afc75cb1248a943a514c54978be2283f44eb0998a2f6ef6460a284495d8f1ebf429e8c9a4815dde1209c862f73a6f7030da7670af943c383237e05beaa375585e58da2e770cb02922cbec366b0000101e0000000000000000000000000000000000000000000000000000000000000000",
        "89d8e1be2b8f359c2ea6041a1b454ab081b0625134589143ce4e7def175cbc83",
    ),
    (
        "8334e989cab28f2cbbd7700253c8c5f376fc2ff08e195deca192ae1763fb59bf",
        "04000000b99b8dc30ad7d96233a9c8aa30695f95fc91a2d93ff122f9bd8373e1c77808963759821c16cf95b35406117b3fcb3248f806ce60804e46e04c56f40d059a65c906402c1f99d250b3936824d0bd2281043f499d74e93afceb65a3ac571b060da38b57396b0000101e0000000000000000000000000000000000000000000000000000000000000000",
        "d438c26e7faedad8901d0b54fce8c08ec255f7ab091caa287e2b9d10c6e604b5",
    ),
];

fn bytes<const N: usize>(hex: &str) -> [u8; N] {
    hex::decode(hex).unwrap().try_into().unwrap()
}

#[test]
fn the_library_has_the_zecnero_salt() {
    check_salt().unwrap();
}

#[tokio::test]
async fn the_thread_hashes_the_vectors() {
    let verifier = Verifier::start().unwrap();

    for (key, input, hash) in VECTORS {
        let (key, input) = (bytes::<32>(key), bytes::<POW_INPUT_LEN>(input));

        assert_eq!(verifier.check(key, input).await.unwrap(), bytes(hash));
    }
}

#[test]
fn another_key_replaces_the_machine() {
    let mut machine = LatestKey::default();
    let (a, b) = ([1u8; 32], [2u8; 32]);

    machine.get_or_try_insert_with(&a, build_machine).unwrap();
    assert!(machine.get(&a).is_some());

    machine.get_or_try_insert_with(&b, build_machine).unwrap();
    assert!(machine.get(&a).is_none());
    assert!(machine.get(&b).is_some());
}

/// A value that counts how many of its kind are alive, as a RandomX cache holds
/// memory.
struct Live(Rc<Cell<usize>>);

impl Drop for Live {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

#[test]
fn never_more_than_one_value_is_alive_across_key_switches() {
    let alive = Rc::new(Cell::new(0));
    let most = Cell::new(0);
    let build = |_: &[u8; 32]| -> Result<Live, ()> {
        alive.set(alive.get() + 1);
        most.set(most.get().max(alive.get()));
        Ok(Live(alive.clone()))
    };

    let mut latest: LatestKey<Live> = LatestKey::default();

    // Epochs 0 to 3, a reorganization back below a key boundary, and forward
    // again.
    for key in [0u8, 0, 1, 1, 2, 3, 2, 3] {
        latest.get_or_try_insert_with(&[key; 32], build).unwrap();
        assert_eq!(alive.get(), 1, "after key {key}");
    }

    assert_eq!(
        most.get(),
        1,
        "a second value was alive while one was built"
    );
}

#[test]
fn a_failed_build_leaves_nothing_and_is_tried_again() {
    let mut latest: LatestKey<u8> = LatestKey::default();

    latest
        .get_or_try_insert_with(&[1; 32], |_| Ok::<u8, ()>(1))
        .unwrap();
    assert!(latest
        .get_or_try_insert_with(&[2; 32], |_| Err::<u8, ()>(()))
        .is_err());
    assert!(latest.get(&[1; 32]).is_none() && latest.get(&[2; 32]).is_none());

    assert_eq!(
        latest.get_or_try_insert_with(&[2; 32], |_| Ok::<u8, ()>(2)),
        Ok(&mut 2)
    );
}
