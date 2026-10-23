# CHANGELOG

All notable changes to zecnero-bridge are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org).

## [0.1.3] - Unreleased

These fixes come from reports in #bugs.

### Fixed

- A connection is closed if it does not log in within `login_timeout_secs`
  (default 30), sends nothing for `idle_timeout_secs` (default 300), or cannot
  be written to within `write_timeout_secs` (default 30), so an idle or
  unresponsive connection no longer holds a slot. The bridge advertises the
  `keepalive` extension, so XMRig pings every 60 s and is never dropped while
  mining; raise `idle_timeout_secs` for a miner that does not keep alive and
  mines solo at the network target.
- One source address holds at most `max_connections_per_address` connections
  (default 8), so one address cannot take every slot of `max_connections`.
- Bad shares (a wrong proof of work, or an unreadable share) are counted per
  source address, across its connections and across reconnecting, and after
  `ban_after_bad_shares` (default 20) the address is refused for `ban_secs`
  (default 600). The count lapses `ban_secs` after the address's last bad
  share, and an accepted share from the address clears it. The per-connection close after five
  bad shares in a row stays.
- A share is checked against its job's target before its nonce is recorded, so a
  stream of low-difficulty shares no longer grows a job's nonce set, and each
  job records at most `max_nonces_per_job` nonces (default 100000).
- A failed `accept` is logged and retried after a short pause, so a transient
  listener error no longer stops the bridge.

### Changed

- `docs/config.md` and the generated `zecnero-bridge.toml` say that the bridge
  has no authentication of its own: bind to a LAN address or `0.0.0.0` only
  behind a firewall, and never expose the port to the internet.

## [0.1.2] - Unreleased

These fixes come from reports in #bugs.

### Fixed

- The RandomX hash of every share is recomputed in light mode, under its job's key, before either
  target is checked. A share whose hash is not the one the miner sent is refused with
  `Invalid share` and never reaches `submitblock`. The node is given at most one block per
  template, one at a time.
- A bad share (a wrong hash, an algorithm other than `rx/zecnero`, or fields that cannot be read)
  is answered with its error, and the fifth in a row closes the connection, so a miner whose
  shares are refused can read why before it is cut off. An accepted share starts the count again.
- A repeated `login` on a connection returns its current job instead of issuing a new one, and
  each connection holds its own part of `keep_jobs`, so one connection can no longer push another
  miner's jobs out. A share for a job the bridge no longer holds is answered `Job not found`.
  `keep_jobs` must be larger than `max_connections`: the default is now 64, and a smaller value
  is raised with a warning.
- Worker labels, agents, job identifiers, method names and algorithm names sent by miners are
  stored and logged without control characters and cut to 64 characters, so a newline cannot
  start a log line.

### Changed

- The bridge links RandomX (`randomx-rs-zecnero`), so a build needs `cmake` and a C++ compiler,
  and a running bridge holds one 256 MiB RandomX cache.
