<div align="center">

<img alt="zecnero-bridge" src=".github/assets/banner.png" width="900">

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

Start a node first, with RPC reachable:

```bash
zecnerod start
```

Then the bridge, pointed at it:

```bash
zecnero-bridge --node http://127.0.0.1:8732 --bind 0.0.0.0:3333 --address <your-zecnero-address>
```

Then point the miner at the bridge:

```json
{
  "pools": [
    { "url": "127.0.0.1:3333", "algo": "rx/zecnero", "user": "x" }
  ]
}
```

The address that gets paid is the one given to the bridge. The `user` field in the miner config is a label and the bridge ignores it.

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
