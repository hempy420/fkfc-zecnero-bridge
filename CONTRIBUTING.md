# Contributing to zecnero-bridge

Thanks for helping. This page covers what a change needs before it can be merged.

## Where things go

Issues and merge requests go to <https://gitlab.com/zecnero/zecnero-bridge>. For anything larger than a small fix, open an issue first so the approach can be agreed before you write code. Keep each merge request to one logical change.

## Signed commits

Every commit must be signed with a GPG or SSH key that is linked to your GitLab account. Unsigned commits are not merged.

```bash
git commit -S
```

To sign by default, set `git config commit.gpgsign true` (for SSH signing, also `git config gpg.format ssh` and `git config user.signingkey <path-to-public-key>`).

## Commit messages

Use a type and a scope, then a short lowercase summary in the imperative:

```
add(scope): what the change adds
change(scope): what behaviour changes
fix(scope): what was wrong
docs: what the documentation now covers
```

`add` is new functionality, `change` alters existing behaviour, `fix` corrects a bug, and `docs` is documentation only. The scope names the part of the tree touched, for example `bridge` or `node`. Put the reasoning in the body, wrapped at 72 columns.

## Building and testing

```bash
cargo build --release
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`tests/end_to_end.rs` drives the bridge with recorded node data in `tests/data/`. To try it against a live node, start a Regtest `zecnerod` and run the bridge with `zecnero-bridge.toml` as described in the README.

## Security issues

Do not open a public issue or merge request for a vulnerability. Email **security@zecnero.org** instead, with enough detail to reproduce it. You can encrypt the report with the project's PGP key, which is published on zecnero.org.

## License

Licensed under either the Apache License 2.0 or the MIT license, at your option (`license = "MIT OR Apache-2.0"` in `Cargo.toml`), matching zecnerod. Contributions are accepted under the same terms. The README refers to `LICENSE-APACHE` and `LICENSE-MIT`; those files are not in the repository yet.
