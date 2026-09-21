# zecnero-bridge

Serves Zecnero block templates to RandomX miners.

`zecnerod` speaks Bitcoin-style `getblocktemplate`; `xmrig-zecnero` expects
Monero-style stratum jobs. The bridge sits between them: it fetches a template,
assembles the 140-byte proof-of-work input of specification section 5.4.3,
serves it as a job, and turns a winning nonce back into a block for
`submitblock`.

It is for solo mining. There is no share accounting and no payout: every share
that meets the network target becomes a block submission, and nothing else is
recorded. The pool is a later milestone.

## Running it

```
cp zecnero-bridge.toml my-bridge.toml   # then set node.cookie_path
cargo run --release -- --config my-bridge.toml
```

Point the miner at it:

```
xmrig --url 127.0.0.1:3333 --algo rx/zecnero --user solo --pass x
```

The node needs a miner address in its own configuration, or it has no coinbase
to put in a template.

### Checking the assembly without mining

```
cargo run -- --config my-bridge.toml --check-template
```

This fetches one template, assembles the block, and asks the node whether the
block is well formed. Proposal mode does not check proof of work, so this tests
the bridge's header serialization against the node's with no RandomX involved.

It exits zero only when the node accepts the block. A rejection is logged with
the node's own reason and exits non-zero, so the check can gate a build.

## What it does not do

- It never builds, edits, or reorders a transaction. The coinbase the node puts
  in the template reaches the chain byte for byte. The bridge's extra nonce
  lives in the header's nonce field, so the merkle root never changes.
- It never chooses a timestamp. `nTime` is the node's `curtime`, held inside
  the node's own `mintime` and `maxtime`.
- It never computes a RandomX hash. The node's proof-of-work check is the
  authority; the bridge checks the miner's claimed hash against the target
  before passing a block on.

## The two interfaces

- `../docs/plans/bridge-node-contract.md`: the RPC calls, their byte orders,
  and what the node must provide.
- `../docs/plans/bridge-miner-contract.md`: the stratum messages, the blob
  layout, and the target form.

Both cite `../docs/zecnero-protocol.tex`, which wins over either.

## Tests

```
cargo test
```

The unit tests cover header assembly, the nonce at offset 108, `nBits`
expansion and the stratum target, the merkle check, block serialization, the
job store, and the wire shapes. `tests/end_to_end.rs` runs the bridge against a
mock node and a scripted miner, and checks that a losing share never reaches
the node and that a winning one produces exactly the block the miner hashed.
