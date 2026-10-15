# CHANGELOG

All notable changes to zecnero-bridge are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org).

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
