# Fuzzing zecnero-bridge

Fuzz targets for everything the bridge parses from outside: a miner's stratum
lines and the node's `getblocktemplate` replies. They use
[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) and need a nightly
toolchain.

```sh
cargo install cargo-fuzz
cargo +nightly fuzz build
```

## Targets

| Target | What it feeds |
|---|---|
| `stratum_request` | A stratum line: the request envelope, `login`, `submit` and `keepalived` parameters, and the hex `nonce` and `result` of a submit |
| `request_line` | The bounded line reader of a miner connection: any byte stream gives lines of at most `MAX_LINE` bytes, or an error |
| `block_template` | A `getblocktemplate` reply: parsing, `check_template` on every network, header assembly and block serialization |
| `share` | `nBits` expansion, share targets, stratum targets and the target comparisons, with their ordering properties |

## Running

Seed corpora are in `corpus/<target>`. One job per target, with a time limit:

```sh
cargo +nightly fuzz run stratum_request fuzz/corpus/stratum_request -- -max_total_time=720
cargo +nightly fuzz run request_line    fuzz/corpus/request_line    -- -max_total_time=720
cargo +nightly fuzz run block_template  fuzz/corpus/block_template  -- -max_total_time=720
cargo +nightly fuzz run share           fuzz/corpus/share           -- -max_total_time=720
```

Run them from the repository root. A crash is written to
`fuzz/artifacts/<target>/`; minimize it with

```sh
cargo +nightly fuzz tmin <target> fuzz/artifacts/<target>/crash-<hash>
```

and add the minimized input as a regression test in the crate before fixing it.
