#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target="x86_64-pc-windows-msvc"
out="$root/dist/$target"

cd "$root"
cargo build --release --target "$target"
mkdir -p "$out"
cp "$root/target/$target/release/reasonix-adapter.exe" "$out/"
(
  cd "$out"
  sha256sum reasonix-adapter.exe > SHA256SUMS
)

printf 'built %s\n' "$out/reasonix-adapter.exe"
