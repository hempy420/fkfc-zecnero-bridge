<div align="center">

<img alt="zecnero-bridge" src="assets/banner.png" width="900">

[![role](https://img.shields.io/badge/role-solo%20mining%20bridge-3B82F6?style=flat-square)](#what-it-is)
[![protocol](https://img.shields.io/badge/protocol-stratum-8250DF?style=flat-square)](#how-it-works)
[![status](https://img.shields.io/badge/status-pre--testnet-E8590C?style=flat-square)](#status)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-3A4149?style=flat-square)](#license)

[![spec](https://img.shields.io/badge/protocol%20specification-PDF-8250DF?style=flat-square)](https://preview.zecnero.org/zecnero-protocol.pdf)
[![website](https://img.shields.io/badge/zecnero.org-preview-15181D?style=flat-square)](https://preview.zecnero.org)
[![discord](https://img.shields.io/badge/Discord-join-5865F2?style=flat-square&logo=discord&logoColor=white)](https://discord.gg/jphuzAXgd8)

</div>

> [!WARNING]
> **Pre-testnet software.** No Zecnero network exists yet. This bridge works against a local Regtest node for development. Nothing here is ready for real mining.

---

## What it is

A small daemon that sits between [zecnerod](https://gitlab.com/zecnero/zecnerod) and [xmrig-zecnero](https://gitlab.com/zecnero/xmrig-zecnero) so you can solo mine without a pool.

The node speaks Zcash-style block templates over JSON-RPC. XMRig speaks stratum. Those two do not meet on their own, and this closes the gap.

## How it works

```
zecnerod  --(getblocktemplate over RPC)-->  zecnero-bridge  --(stratum jobs)-->  xmrig-zecnero
          <--(submitblock)------------------                <--(shares)---------
```

The bridge polls the node for templates, hands out stratum jobs, collects shares, and submits anything at or above the network target back to the node as a block.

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

## Configuration

`zecnero-bridge generate -o zecnero-bridge.toml` writes a complete config file, with every key, its default, and what it does. The full schema, the credential and network logic, and the messages the bridge prints are in [docs/config.md](docs/config.md).

## Regtest

Regtest is the only place this currently runs end to end. The node needs to be started on Regtest and the bridge handles the rest without special configuration.

Worth knowing: Regtest difficulty is trivial, so blocks arrive as fast as the miner can submit them. That is useful for checking the plumbing and tells you nothing about real hashrate.

## Status

| | |
|---|---|
| Template polling and stratum jobs | Working on Regtest |
| Share validation and block submission | Working on Regtest |
| Multiple concurrent miners | Supported |
| Mainnet and Testnet | Blocked until genesis is published |

## Repositories

| Repository | What it is |
|---|---|
| [zecnerod](https://gitlab.com/zecnero/zecnerod) | the node |
| [xmrig-zecnero](https://gitlab.com/zecnero/xmrig-zecnero) | the miner |
| **zecnero-bridge** | this bridge |
| [randomx-zecnero](https://gitlab.com/zecnero/randomx-zecnero) | RandomX with the Zecnero salt |
| [randomx-vectors](https://gitlab.com/zecnero/randomx-vectors) | test vectors and their generator |

## License

Licensed under either the Apache License 2.0 or the MIT license, at your option, matching zecnerod. See `LICENSE-APACHE` and `LICENSE-MIT`.

Report security issues privately to **zecnero@proton.me** before posting anywhere public.
