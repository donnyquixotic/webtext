# webtext

Web documents as Markdown and plain text, for people and for agents: a Rust library and a `webtext` command. Conversion is pure Rust and touches neither the network nor the disk.

In development and not yet released. Today the command converts HTML on standard input:

```sh
curl -s https://doc.rust-lang.org/book/ | webtext convert
```

## Building

```sh
cargo build --release
```

The pinned toolchain in `rust-toolchain.toml` installs itself on the first `cargo` call. [CONTRIBUTING.md](CONTRIBUTING.md) lists the checks a change passes.

## License

Apache-2.0; see [LICENSE](LICENSE).
