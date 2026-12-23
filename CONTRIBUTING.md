# Contributing

[AGENTS.md](AGENTS.md) holds the layout, the commands and the style conventions; this file holds the setup, the gates and the review tiers.

## Setup

1. Install [rustup](https://rustup.rs). The pinned toolchain in `rust-toolchain.toml` installs itself on the first `cargo` call.
2. Install the gate tools:

   ```sh
   cargo install --locked cargo-nextest cargo-deny cargo-machete typos-cli taplo-cli cargo-insta
   ```

## Gates

A behavior change passes `ci/gates.sh` locally before its pull request opens. A pull request runs the format, lint, test and documentation gates on Linux and Windows, and on Linux the dependency, spelling and TOML gates and a build with the oldest toolchain `rust-version` allows. A weekly run and `gh workflow run ci.yml --ref <branch>` add macOS.

## Review tiers

| Tier | Covers | Required before merge |
| --- | --- | --- |
| A, independent review | Fetching: which addresses may be reached, redirects, TLS, size and time limits. What reaches the terminal unescaped. Starting and stopping a browser process. The release workflow. Dependency changes on those paths | Tests, green CI with a macOS run, and one independent review in a fresh context by a reviewer who did not write the change |
| B, self-review | Every other behavior change | Tests, green CI, and the author's self-review against AGENTS.md |
| C, CI only | Documentation and chores | Green CI |

Classify by changed behavior, not by directory. A blocking finding states a plausible failure in normal use, a security hole within the documented limits, or a mechanism the change adds beyond the documented behavior. A request for more rigor than the documented behavior needs is a suggestion, never a block. An independent review takes at most two rounds.

Review the diff from fixed base and head commits, and merge with `gh pr merge --squash --match-head-commit <reviewed-head>`.

## Releasing

1. Set `version` in `Cargo.toml`, and the version of the `webtext` dependency beside it, in a pull request of its own.
2. Tag the merged commit `vX.Y.Z` and push the tag. The release workflow builds the archive for each platform, runs each one, and drafts a GitHub release with `SHA256SUMS`.
3. Once the workflow has drafted the release, publish the library, then the command, which depends on it: `cargo publish -p webtext`, then `cargo publish -p webtext-cli`. A published version cannot be replaced. Publish from Linux or macOS, where each crate's `LICENSE` is a link to the one at the root.
4. Publish the drafted release. `cargo binstall webtext-cli` downloads its archives from there.

A tag `vX.Y.Z-rc.N`, with `version` set to match, drafts a prerelease the same way; nothing is published to crates.io for it.
