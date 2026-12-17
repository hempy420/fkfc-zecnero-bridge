# fkfc-zecnero-bridge

**In plain English:** this lets you mine Zecnero (ZMR) on your own, without a
pool, with any number of rigs. You run a Zecnero node (`zecnerod`), you run
this program next to it, and you point your rigs at it. When one of your rigs
finds a block, the reward goes to your own address.

It is a fork of the official [zecnero-bridge](https://gitlab.com/zecnero/zecnero-bridge)
0.2.0 (MIT OR Apache-2.0, upstream commit `5d6a69a`). Everything the official
bridge does, it still does in the same way, including rechecking the proof of
work of every share. On top it adds what a farm of rigs needs:

- **A live screen** (in `screen`, `tmux` or SSH): one row per rig with its
  miner, share difficulty, hashrate over 10 minutes, 1 hour and 24 hours,
  accepted / stale / invalid shares, blocks, last share and time online; a
  summary with the node, the network, your share of it, how often you should
  find a block, and blocks found and refused. `S` settings, `L` log, `Q` quit.
  Under systemd the same table is printed to the log every 10 seconds.
- **Auto-tune** (vardiff): each connection's share difficulty follows its
  hashrate, aiming for about 6 shares a minute, so a small rig and a big one
  both report often. A rig that reconnects starts where it was. A miner can pin
  its own difficulty with the password `d=50000`.
- **Solo difficulty**: miners get the network target and send only blocks.
- **Backup nodes**: more `zecnerod`s, used in order when the main one stops
  answering, falls behind or has no peers; back to the main one once it has
  been healthy for three checks in a row. A found block is offered to every
  answering node if the one in use cannot take it.
- **Prometheus metrics** (`zmr_*`): bridge, per-rig and per-node figures.
- **Refused blocks are saved** as hex under `blocks/` for inspection.
- **The log always says why the bridge stopped** (Ctrl-C, SIGTERM, SIGHUP,
  SIGQUIT).
- **A developer fee** of 0.5%, on by default, that you can switch off with one
  setting. See [below](#developer-fee).

The bridge for the wire protocol, the node contract and the share check is the
official one; see [docs/UPSTREAM-README.md](docs/UPSTREAM-README.md) and
[docs/config.md](docs/config.md).

## Quick start

1. **A synced node.** Mainnet `zecnerod` with RPC on `127.0.0.1:8732`, and a
   transparent `N1...` address of yours as `[mining] miner_address` in
   `zecnerod.toml` (every block pays it). Check with
   `fkfc-zecnero-bridge --check-template`: it asks the node to validate the
   block the bridge would build, with and without the dev fee output, and
   prints `Node OK, template OK, ready to mine`.
2. **Settings.** `fkfc-zecnero-bridge generate -o fkfc-zecnero-bridge.toml`
   writes every setting with what it does. You usually change three:
   `[node] cookie_path` (the `.cookie` in zecnerod's `[rpc] cookie_dir`),
   `[stratum] listen_addr` (this machine's LAN address and port, for example
   `"192.168.1.50:3333"`), and `max_connections` (more than your rig count).
3. **Run it.** `fkfc-zecnero-bridge -c fkfc-zecnero-bridge.toml`. In a
   terminal you get the screen; `--no-tui` keeps the plain log.
4. **Point the rigs at it.** Pool `192.168.1.50:3333`, no TLS.
   - XMRig (xmrig-zecnero): `-o 192.168.1.50:3333 -u x.rig1 -p x -a rx/zecnero2`
   - SRBMiner-Multi 3.9.5+: `--algorithm randomzecnero --pool 192.168.1.50:3333 --wallet x.rig1 --disable-gpu`

   The user name is only a label (`anything.rigname` shows as `rigname`, and
   XMRig's `--rig-id` wins). Blocks pay the node's `miner_address`.

**Keep it private.** Like the official bridge, this one has no login of its
own: anyone who can reach the port can mine to your address. Firewall it to
your own rigs and never open it to the internet.

Requirements: x86-64 Linux with glibc 2.39 or newer for the release binary
(Debian 13, Ubuntu 24.04), or build it yourself. `rx/zecnero2` miners need
fast-mode RandomX (about 2.5 GB of RAM per miner).

## Developer fee

**In plain English:** the bridge is free. By default, half a percent of each
block you find goes to the people who made this fork, and you can switch that
off with one setting. Nothing is taken unless you actually find a block.

- **What it does:** every block found through the bridge pays 99.5% of the
  miner's part of the reward to your address and 0.5% to the developer's
  address, as one more output of the same coinbase transaction. Funding-stream
  outputs the node puts in the coinbase are not touched. Shares, hashrate and
  miners are not touched either.
- **How to turn it off:** `dev_fee_percent = 0` under `[mining]`. The bridge
  then serves the node's coinbase unchanged. Nothing else changes.
- **How it is kept safe:** `zecnerod` builds the coinbase, so the bridge
  changes it: it recomputes the node's own coinbase ID (ZIP 244) and refuses to
  touch the template if its answer differs; it only changes a plain version 5
  transparent coinbase; and before serving each changed template it asks the
  node, in `getblocktemplate` proposal mode, whether that block would be valid.
  If the node ever says no, the fee is switched off until the bridge restarts
  and every block pays you in full; the log says so in one line. (A "no" that
  only means a new block arrived during the check is not counted: that
  template goes out without the fee and the next one is checked.)
- **How to check it:** the log says `dev fee: 0.50% ... to N1...` at start (or
  `dev fee: off`), the screen shows it on the Mode line, the metric
  `zmr_dev_fee_percent` exports it, and the split is visible on chain in every
  block's coinbase. The address is `N13nNXwdAMNP3CnTr2RDxXVysgpR5zxcES7`
  (`FKFC_DEV_FEE_ADDRESS` in `src/devfee.rs`).
- The fee is capped at 5%. On Testnet and Regtest it is off.

## Settings added by the fork

All in the file `generate` prints, each with an explanation.

| section | key | default | what it does |
|---|---|---|---|
| `[node]` | `backup_urls` | `[]` | backup nodes, in order; `http://user:pass@host:port` for their own login |
| `[mining]` | `dev_fee_percent` | `0.5` | developer fee, 0 = off |
| `[mining]` | `solo_difficulty` | `false` | miners get the network target |
| `[mining]` | `block_dir` | `"blocks"` | where refused blocks are saved |
| `[stratum]` | `var_diff` | `true` | auto-tune each connection's share difficulty |
| `[stratum]` | `shares_per_minute` | `6.0` | what auto-tune aims for |
| `[stratum]` | `start_share_difficulty` | `100000` | a new rig's first difficulty |
| `[stratum]` | `min_share_difficulty` | `1000` | auto-tune's floor |
| `[display]` | `tui` | `true` | the screen, when started in a terminal |
| `[display]` | `color` | `"auto"` | colours |
| `[display]` | `stats_interval_secs` | `10` | the log table's interval without a screen |
| `[display]` | `rolling_stats` | `false` | share counts over 24 h instead of since start |
| `[display]` | `remove_disconnected` | `false` | drop rigs as they disconnect |
| `[display]` | `log_file` | `"fkfc-zecnero-bridge.log"` | the log file while the screen is up |
| `[metrics]` | `listen_addr` | unset | Prometheus endpoint |

`share_difficulty` (upstream) still sets one fixed difficulty for everyone and
then takes precedence over auto-tune. The default RPC port is Mainnet's 8732
(upstream's default is Testnet's 18732).

## The screen

| key | what it does |
|---|---|
| `S` | settings: Up/Down to choose, Enter to change (switches flip, others ask for a value). Changes apply at once except the dev fee (next start). Red = affects what you earn, yellow = the bridge's work, green = display only |
| `W` | (in settings) write the settings to the `--config` file (mode 0600, the old one kept as `.bak`) |
| `L` | the log; Up/Down/PgUp/PgDn scroll |
| `Esc` | back |
| `Q` | quit, after asking |

Rows: green = found a block, yellow `!` = no share for two minutes, red `!` =
more than 1% invalid shares, grey = offline (kept a day).

## Build

    cargo build --release        # target/release/fkfc-zecnero-bridge
    cargo test --release         # upstream's tests plus the fork's

Needs Rust 1.88+, cmake, clang and a C++ compiler (RandomX is built from
source).

## Licence

MIT OR Apache-2.0, as upstream: [LICENSE-MIT](LICENSE-MIT),
[LICENSE-APACHE](LICENSE-APACHE). Copyright the Zecnero developers and the FKFC
contributors.
