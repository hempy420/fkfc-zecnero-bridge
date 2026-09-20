//! A 256-bit unsigned integer.
//!
//! This is the same crate and macro invocation as `zebra-chain/src/work/u256.rs`
//! in `zecnerod`, so that targets and proof-of-work hashes have one
//! representation on both sides of the RPC.

// This is a separate module to make it easier to disable clippy because
// it raises a lot of issues in the macro.
#![allow(clippy::all)]
#![allow(missing_docs)]
// `uint`'s macro expansion trips this lint, and each toolchain knows only one of its two names.
#![allow(unknown_lints)]
#![allow(semicolon_in_expressions_from_macros)]
#![allow(semicolon_in_expressions_from_non_local_macros)]

use uint::construct_uint;

construct_uint! {
    pub struct U256(4);
}
