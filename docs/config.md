# zecnero-bridge configuration

The bridge reads one TOML file. Every key is optional: a missing key keeps its
default, and without any file the bridge runs on the defaults. To start from a
complete file with every key and what it does:

```
zecnero-bridge generate -o zecnero-bridge.toml
```

`zecnero-bridge generate` without `-o` prints the same file. It is also
checked in at the root of this repository as `zecnero-bridge.toml`.

## Which file is read

| Command | File |
|---|---|
| `zecnero-bridge -c FILE` | `FILE`. If it does not exist, the bridge stops with one line saying so. |
| `zecnero-bridge` | `zecnero-bridge.toml` in the current directory if it exists, and otherwise the defaults (logged as `No config file at zecnero-bridge.toml, using the defaults`). |

Unknown keys are refused, so a misspelled key stops the bridge instead of being
silently ignored. The one exception is a top-level `network`, described below.

## `[node]`: how to reach zecnerod

| Key | Type | Default | What it does |
|---|---|---|---|
| `rpc_url` | string | `"http://127.0.0.1:18732"` | zecnerod's JSON-RPC endpoint: `[rpc] listen_addr` in `zecnerod.toml`, as a URL. Plain HTTP. Mainnet RPC is 8732, Testnet and Regtest 18732. |
| `cookie_path` | path | unset: zecnerod's default cookie | zecnerod's RPC cookie file, `<[rpc] cookie_dir>/.cookie`. |
| `rpc_user` | string | unset | A user name, instead of the cookie. Set it together with `rpc_password`. |
| `rpc_password` | string | unset | A password, instead of the cookie. Set it together with `rpc_user`. |
| `network` | `"Mainnet"`, `"Testnet"` or `"Regtest"` | unset | The network the node must be on. Unset means use the node's. |
| `timeout_secs` | integer | `10` | Seconds to wait for an ordinary RPC call. |
| `long_poll_timeout_secs` | integer | `3600` | Seconds to let zecnerod hold a long poll open. On a quiet chain it holds one until the template's `maxtime`, so the default outlasts that. |

### Credentials

The bridge picks its credentials in this order, and logs one line saying which:

1. `rpc_user` and `rpc_password`, if both are set:
   `Using rpc_user and rpc_password from the config`.
2. Otherwise the cookie at `cookie_path`, or, if that is unset, at zecnerod's
   default location:

   | Platform | Default cookie |
   |---|---|
   | Linux | `$XDG_CACHE_HOME/zebra/.cookie`, else `~/.cache/zebra/.cookie` |
   | macOS | `~/Library/Caches/zebra/.cookie` |
   | Windows | `%LOCALAPPDATA%\zebra\.cookie` |

   zecnerod writes the cookie to `<[rpc] cookie_dir>/.cookie` when
   `[rpc] listen_addr` is set and `enable_cookie_auth = true` (the default).
   `cookie_dir` defaults to the directory above on every network. If
   `zecnerod.toml` sets `cookie_dir`, set `cookie_path` here to match.

   If the file exists: `Using the node's RPC cookie at <path>`.

   If it does not: `No RPC cookie at <path>, connecting without credentials
   (for a node with enable_cookie_auth = false)`. The bridge then sends no
   credentials at all, which is what a node with cookie authentication off on
   localhost wants.

zecnerod writes a new cookie every time it starts. When the node refuses the
bridge's credentials, the bridge reads the cookie again and retries once, so a
node restarted under a running bridge, or started after it, is picked up. If
the node still refuses, the bridge says what to set, for example:

```
zecnerod refused the bridge's RPC credentials: zecnerod has cookie authentication on and there is no cookie at /home/you/.cache/zebra/.cookie: set node.cookie_path to the .cookie file in the cookie_dir under [rpc] in zecnerod.toml
```

### Network

There is no network setting to get right. The bridge asks zecnerod:
`getblockchaininfo` reports `chain` as `main` or `test`, and zecnerod says
`test` on Regtest too, so for `test` the bridge also asks `getblockhash 0`.
The Testnet's genesis block is
`004aa9ae10c69d42dfba2ecd1485aab0881109c73d49796336a5c976461df0a8`; any
other genesis block is a Regtest chain. The bridge logs, for example:

```
Connected to zecnerod at http://127.0.0.1:18732: Testnet, height 250
```

The network fixes the proof-of-work limit the bridge holds templates to
(specification section 5.2; Regtest's is higher). Setting `node.network`
turns the answer into a check: if the node is on another network the bridge
stops with

```
node.network in the bridge config says Testnet, but zecnerod is on Regtest: remove node.network from the bridge config, or point node.rpc_url at a Testnet node
```

A top-level `network = ...`, as in `zecnerod.toml`, is accepted and ignored:
`Ignoring network in the config: the bridge takes the network from the node`.

## `[mining]`: how to ask for work

| Key | Type | Default | What it does |
|---|---|---|---|
| `long_poll` | bool | `true` | Pass the node's `longpollid` back, so it answers as soon as the tip or the mempool changes instead of on a timer. |
| `poll_interval_secs` | integer | `10` | Seconds between templates with long polling off, and the shortest gap between templates with it on. |
| `retry_interval_secs` | integer | `5` | Seconds to wait after a failed call, and between sync progress checks. |

## `[stratum]`: how to serve miners

| Key | Type | Default | What it does |
|---|---|---|---|
| `listen_addr` | socket address | `"127.0.0.1:3333"` | Where miners connect. `127.0.0.1` accepts miners on this machine only. To mine from other machines, bind to this machine's LAN address, or `0.0.0.0`, and see the warning below. |
| `keep_jobs` | integer | `64` | How many recent jobs to keep, across every connection. Each connection holds `keep_jobs / max_connections` of them, at least 2, so one miner's new jobs never push out another's. Must be larger than `max_connections`; a smaller value is raised to 2 per connection, with a warning. A share for a job that is gone is answered `Job not found`. |
| `max_connections` | integer | `32` | How many miners may be connected at once. |
| `max_connections_per_address` | integer | `8` | How many connections one source address may hold at once, so one address cannot take every slot of `max_connections`. A home rig runs a few miner processes behind one address. |
| `login_timeout_secs` | integer | `30` | Seconds a connection has to send its `login` before it is closed. A miner logs in as soon as it connects. |
| `idle_timeout_secs` | integer | `300` | Seconds a logged-in connection may send nothing before it is closed. The bridge advertises the `keepalive` extension, so XMRig sends a `keepalived` every 60 s; raise this for a miner that does not and mines solo at the network target. |
| `write_timeout_secs` | integer | `30` | Seconds one write to a miner may take before the connection is closed, so a miner that stops reading cannot hold a connection open for good. |
| `ban_after_bad_shares` | integer | `20` | Bad shares (a wrong proof of work, or an unreadable share) one source address may send, across its connections, before it is refused for `ban_secs`. The count survives reconnecting and lapses `ban_secs` after the address's last bad share; an accepted share from the address clears it. `0` turns banning off. |
| `ban_secs` | integer | `600` | Seconds a source address is refused after it reaches `ban_after_bad_shares`. |
| `max_nonces_per_job` | integer | `100000` | The most nonces one job records before it takes no more. A job is retired when the tip changes, so an honest miner records far fewer even at a low share difficulty. |
| `share_difficulty` | integer | unset | An easier target to issue jobs at, as a stratum difficulty `D`: the share target is `2^256 / D`, or the network target if that is easier. A share takes about `D` hashes, so one arrives about every `D / hashrate` seconds (10000 is about 10 s at 1 kH/s). The miner counts these shares as accepted; only shares that also meet the network target are submitted as blocks. Unset means the network target: every share is a block, and a solo miner can show nothing accepted for a long time. |

The bridge has no authentication of its own: every connection that reaches the
listen address is served. Keep it on `127.0.0.1` unless you mine from other
machines; then bind to this machine's LAN address, or `0.0.0.0`, only behind a
firewall that admits just your own machines, and never expose the port to the
internet. The limits above (`max_connections`, `max_connections_per_address`,
the timeouts and the bad-share ban) bound what one address can do, but they are
not a substitute for a firewall.

The job's `target` field is the top 64 bits of the share target,
little-endian, which XMRig shows as difficulty `0xffffffffffffffff / target`:
the configured `share_difficulty`, or the network's when that is unset or
easier.

The job's `algo` field is the node's proof-of-work algorithm for the
template's height: `rx/zecnero` below NU2, `rx/zecnero2` from it. A share
that names an algorithm other than its job's is answered `Wrong algorithm`
and does not count toward `ban_after_bad_shares`.

The block pays the `miner_address` under `[mining]` in `zecnerod.toml`. The
miner's user name (`-u`) is ignored.

## While the node is not ready

The bridge does not exit while zecnerod is starting or syncing. It retries
every `retry_interval_secs` and says why:

```
Waiting for zecnerod at http://127.0.0.1:18732: Connection refused (os error 111)
Waiting for node to sync: height 1200 / 4000 (30%)
Node synced, waiting for the mempool to start (height 4000)
Node synced, serving work at height 4001
```

zecnerod refuses templates with `mempool is not active` for a minute or two
after it reaches the tip. While it does, and its height is within two blocks
of its estimate, the bridge says so instead of showing a percentage.

In the sync line, the first number is the node's height (`blocks` from
`getblockchaininfo`), the second is the larger of that and the node's estimate
of the network's tip (`estimatedheight`). The percentage stops at 99 until the
node actually serves a template, because the estimate is only an estimate.

A node that has no `miner_address` is reported, and asked again, every
`retry_interval_secs`:

```
The node has no miner address: set miner_address under [mining] in zecnerod.toml (for example miner_address = "nm...") and restart zecnerod
```

## `--check-template`

`zecnero-bridge --check-template` connects to the node, fetches one template,
assembles its block, and asks the node whether that block is well formed,
without mining. It prints exactly one line on standard output (logs, warnings
only, go to standard error) and exits with:

| Exit | Line |
|---|---|
| 0 | `Node OK, template OK, ready to mine` |
| 3 | `Node is still syncing: height X / Y (Z%). Wait, then run --check-template again.` or, once synced but before the mempool starts, `Node synced, waiting for the mempool to start (height X). Wait, then run --check-template again.` |
| 4 | `Can't reach zecnerod at <url>: <reason>. Start it, with listen_addr = "<host:port>" under [rpc] in zecnerod.toml.` (host:port from rpc_url; `127.0.0.1:18732` by default) |
| 1 | Anything else: one line with the reason and what to do, such as the missing miner address above, refused credentials, a config file that does not parse, or a network mismatch. |
| 2 | A command line the bridge does not understand. |

## Other errors

Every error the bridge stops on is one line that says what to do next, such as:

```
could not parse zecnero-bridge.toml at line 4: duplicate key. Fix that line, or compare the file with the output of: zecnero-bridge generate
could not listen for miners on 127.0.0.1:3333: Address already in use (os error 98). Stop whatever is using it (another zecnero-bridge?), or set listen_addr under [stratum] in the bridge config
```
