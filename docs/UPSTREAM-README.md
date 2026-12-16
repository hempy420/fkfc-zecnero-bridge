<div align="center">

<img alt="zecnero-bridge" src="assets/banner.png" width="900">

[![role](https://img.shields.io/badge/role-solo%20mining%20bridge-3B82F6?style=flat-square)](#what-it-is)
[![protocol](https://img.shields.io/badge/protocol-stratum-8250DF?style=flat-square)](#how-it-works)
[![status](https://img.shields.io/badge/status-testnet-2F9E44?style=flat-square)](#status)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-3A4149?style=flat-square)](#license)

[![spec](https://img.shields.io/badge/protocol%20specification-PDF-8250DF?style=flat-square)](https://zecnero.org/zecnero-protocol.pdf)
[![website](https://img.shields.io/badge/zecnero.org-website-15181D?style=flat-square)](https://zecnero.org)
[![discord](https://img.shields.io/badge/Discord-join-5865F2?style=flat-square&logo=discord&logoColor=white)](https://discord.gg/8ws4YUJgfv)

</div>

> [!NOTE]
> **Testnet software.** Testnet v1 has been live since 2026-09-24. Testnet coins have no value. Mainnet is planned for Q4 2026 and does not exist yet.

---

## What it is

A small daemon that sits between [zecnerod](https://gitlab.com/zecnero/zecnerod) and [xmrig-zecnero](https://gitlab.com/zecnero/xmrig-zecnero) so you can solo mine without a pool.

The node speaks Zcash-style block templates over JSON-RPC. XMRig speaks stratum. Those two do not meet on their own, and this closes the gap.

## How it works

```
zecnerod  --(getblocktemplate over RPC)-->  zecnero-bridge  --(stratum jobs)-->  xmrig-zecnero
          <--(submitblock)------------------                <--(shares)---------
```

The bridge polls the node for templates, hands out stratum jobs, collects shares, recomputes the proof of work of each one, and submits a share that meets the network target back to the node as a block. The check runs in RandomX light mode, with one 256 MiB cache for the current key.

From NU2 the proof of work is `rx/zecnero2`, RandomX v2 with the Zecnero salt: each job names its algorithm, `rx/zecnero` below NU2 and `rx/zecnero2` from it, as the node's template does, and under `rx/zecnero2` the bridge checks the share's commitment, `BLAKE2b-256(input || hash)`, as for Monero's `rx/2`.

Solo mining means exactly that. A found block pays the full subsidy to the address you configured. No block means no payout, however long you run.

## Running it

Start a node first, with RPC on and a miner address set. `zecnerod generate --network testnet -o zecnerod.toml` writes a config with `listen_addr = "127.0.0.1:18732"` under `[rpc]`; uncomment `miner_address` under `[mining]` and put your address there:

```bash
zecnerod -c zecnerod.toml
```

Then check the bridge can use the node, and start it:

```bash
zecnero-bridge --check-template
zecnero-bridge
```

With no config file the bridge uses the defaults: the node at `http://127.0.0.1:18732`, the node's RPC cookie at its default location, and miners on `127.0.0.1:3333`. It takes the network from the node.

Then point the miner at the bridge:

```json
{
  "pools": [
    { "url": "127.0.0.1:3333", "algo": "rx/zecnero", "user": "x" }
  ]
}
```

The address that gets paid is the node's `miner_address`. The `user` field in the miner config is a label and the bridge ignores it.

`algo` is only the fallback for a job that names no algorithm. XMRig takes each job's algorithm from the job, so it switches to `rx/zecnero2` at the NU2 height with no restart. From NU2 the node has to be zecnerod 0.3.0 or later and the miner an xmrig-zecnero that mines `rx/zecnero2`; the bridge logs a warning for a node or a miner that predates NU2.

## Configuration

`zecnero-bridge generate -o zecnero-bridge.toml` writes a complete config file, with every key, its default, and what it does. The full schema, the credential and network logic, and the messages the bridge prints are in [docs/config.md](docs/config.md).

## Regtest

Regtest is the place to develop against. The node needs to be started on Regtest and the bridge handles the rest without special configuration.

Worth knowing: Regtest difficulty is trivial, so blocks arrive as fast as the miner can submit them. That is useful for checking the plumbing and tells you nothing about real hashrate.

## Status

| | |
|---|---|
| Template polling and stratum jobs | Working on Regtest |
| Share validation (each share's RandomX hash recomputed) and block submission | Working on Regtest |
| `rx/zecnero2` share check (each share's commitment recomputed, from NU2) | Checked against the `rx/zecnero2` vectors; not yet run against a node across NU2 |
| Multiple concurrent miners | Supported |
| Testnet | Live since 2026-09-24, shipped by the miner installer |
| Mainnet | Not launched, planned for Q4 2026 |

## Building

The build compiles RandomX, so it needs `cmake` and a C++ compiler (`build-essential` on Debian or Ubuntu).

```bash
git clone https://gitlab.com/zecnero/zecnero-bridge.git
cd zecnero-bridge
cargo build --release
```

The binary is `target/release/zecnero-bridge`. Prebuilt Linux archives are on downloads.zecnero.org, and the one-command installer on [zecnero.org/mine](https://zecnero.org/mine) fetches and verifies them.

## Tests

```bash
cargo test
```

The Regtest test runs a real node, so it is ignored by default:

```bash
ZECNEROD=/path/to/zecnerod cargo test --test regtest -- --ignored
```

Fuzz targets for stratum requests, request lines, templates and targets live in `fuzz/` and run with `cargo fuzz`.

## Repositories

| Repository | What it is |
|---|---|
| [zecnerod](https://gitlab.com/zecnero/zecnerod) | the node |
| [xmrig-zecnero](https://gitlab.com/zecnero/xmrig-zecnero) | the miner |
| **zecnero-bridge** | this bridge |
| [randomx-zecnero](https://gitlab.com/zecnero/randomx-zecnero) | RandomX with the Zecnero salt |
| [randomx-vectors](https://gitlab.com/zecnero/randomx-vectors) | test vectors and their generator |
| [zecnero-seeder](https://gitlab.com/zecnero/zecnero-seeder) | the DNS seeder |
| [zecnero-site](https://gitlab.com/zecnero/zecnero-site) | the website |

Website: [zecnero.org](https://zecnero.org).

## License

Licensed under either the Apache License 2.0 ([`LICENSE-APACHE`](LICENSE-APACHE)) or the MIT license ([`LICENSE-MIT`](LICENSE-MIT)), at your option, matching zecnerod. This is the `license` field in `Cargo.toml`.

Report security issues privately to **zecnero@proton.me** before posting anywhere public.
