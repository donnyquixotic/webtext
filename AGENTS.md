# webtext conventions

The conventions every contributor and every agent follows in this repository. This file carries no task list and no history.

## Layout

| Path | Holds |
| --- | --- |
| `crates/webtext` | The library: conversion, which is pure and does no I/O, and fetching behind the `fetch` feature |
| `crates/webtext-cli` | The `webtext` command: argument parsing, standard streams and exit statuses; it holds no conversion or fetching logic of its own |
| `ci/` | Scripts the CI workflows run; each one also runs locally |

The command depends on the library and never the reverse. Conversion compiles and tests with every feature off, and its dependencies are pure Rust.

## Commands

| Task | Command |
| --- | --- |
| Every gate | `ci/gates.sh` |
| Build | `cargo build --workspace` |
| Format | `cargo fmt --all` |
| Lint | `cargo clippy --workspace --all-targets --locked -- -D warnings` |
| Test | `cargo nextest run --workspace --locked` then `cargo test --doc --workspace --locked` |
| Snapshots | `cargo insta review` after an intended output change |

## Lints and size

The lint table in `Cargo.toml` is the rule. `unsafe_code` is forbidden. `unwrap`, `expect` and `panic` are denied outside tests; printing macros are denied everywhere, and output goes through a locked `io::Write` handle. `#[allow]` is denied; the one exception mechanism is `#[expect(lint, reason = "...")]`. A function stays under 100 lines and files normally under about 500; do not introduce an interface solely to meet a line count.

## Idiomatic Rust

Rust's own conventions come first: the [API Guidelines](https://rust-lang.github.io/api-guidelines/), the standard library's style and what Clippy teaches. Write the simplest code an experienced Rust reviewer would call obvious.

- Build the documented behavior and nothing more. A check, option, state or fallback that the behavior does not need is a defect, not a safeguard. Prefer deleting a mechanism to adding one.
- Reuse before writing: the converter, the HTML parser, the HTTP client and the encoding tables are dependencies. New parsing or rendering code needs a failing fixture the dependency cannot be configured to pass.
- A trait or generic exists for a real second implementation or a test double, not for a possible one. A dependency is added with a stated reason, in a comment on its line in `Cargo.toml`.
- Make invalid states unrepresentable: newtypes and enums instead of bare strings and flag pairs, validated at the boundary.
- Borrow by default and own where ownership transfers. Errors are typed in the library, propagated with `?`, and carry what the caller needs; `anyhow` never appears.
- Match exhaustively where a new variant has to make a decision.

## Comments and documentation

A comment tells the reader something the name and type do not. Public items carry `///` led by one sentence that adds to the name, with `# Errors` where it applies; doc examples are doctests. Inline comments explain why, never what. No chronology, no authorship, no commented-out code, no `TODO` without an issue link.

## Tests

Tests pin behavior a user can observe and sit beside the code, with command tests under `crates/webtext-cli/tests/`. Conversion is pinned by small HTML fixtures with snapshot output. No test touches the public network: fetching is tested against a server the test starts on the loopback address.

## Branches, commits and pull requests

- Branches are `feat/`, `fix/`, `docs/` or `chore/` plus a short slug. Nothing is committed to `main` directly.
- Commit and pull request titles follow Conventional Commits, `type(scope): summary`. `main` takes squash merges only, with every required check green.
- A pull request is one concern and describes the final state only.

## What never enters the repository

Planning documents, status notes, review transcripts or any process narrative; private filesystem paths, credentials or tokens; fetched copies of third-party pages whose license does not allow redistribution.
