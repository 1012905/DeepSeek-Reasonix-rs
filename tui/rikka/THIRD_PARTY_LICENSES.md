# Third-party licenses

This binary is built from the Rust crates recorded in `Cargo.lock`. Each crate
is used under the license declared in its package metadata. The release
workflow runs `cargo-deny` against the allow-list in `deny.toml`; the list
currently covers MIT, Apache-2.0, BSD-2-Clause, BSD-3-Clause, ISC, Zlib,
BSL-1.0, Unicode-3.0, Unicode-DFS-2016, Unlicense, 0BSD and WTFPL.

To review the exact dependency set and licenses for a given build:

```text
cargo metadata --format-version 1
cargo deny check licenses
```

The complete license texts ship with the crates on crates.io and are not
duplicated in this repository.
