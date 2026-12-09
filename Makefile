VERSION := $(shell git describe --tags --always 2>/dev/null | sed 's/^studio-//' || echo dev)

.PHONY: build fmt lint check test studio studio-tauri-test studio-tauri-check kernel-check hooks clean

# The CLI is the Rust binary in core/apps/reasonix; there is no second language to
# build beside it.
build:
	cargo build --release -p reasonix

fmt:
	cargo fmt --all

# The standards gate CI runs, in the order CI runs it: the compiler's lints
# first, because a clippy finding is cheaper to read than a standards one.
lint:
	cargo clippy --workspace --all-targets -- -D warnings
	cargo xtask lint

# The standards gate over what the working tree changed. It exists as a target
# rather than a command to paste because the host recognizes `make check` as a
# verification it can read the result of.
check:
	cargo xtask lint --changed

test:
	cargo test --workspace

# Build Studio and launch it. The Tauri shell is the one this runs now that the
# Vue port carries the product.
studio:
	pnpm -C gui/desktop-tauri tauri dev

# The Tauri shell is its own Cargo workspace and npm root under gui/desktop-tauri/,
# invisible to the targets above. Its cargo target dir defaults off Desktop,
# where the MSVC linker fails (D8050); CI's runner has no such restriction.
TAURI_TARGET_DIR ?= $(HOME)/.cache/reasonix-rust-target-tauri

# The vitest suite carries the wire parity witness that pins src/port/wire.ts
# to the generated eventwire manifest.
studio-tauri-test:
	cd gui/desktop-tauri && pnpm install --frozen-lockfile && pnpm test

studio-tauri-check:
	CARGO_TARGET_DIR="$(TAURI_TARGET_DIR)" cargo check --manifest-path gui/desktop-tauri/src-tauri/Cargo.toml

# The Rust kernel workspace (core/crates/ + core/apps/ + gui/apps/ + xtask)
# shares the Tauri
# target-dir-off-Desktop default; its gates are the parity ledger's evidence.
KERNEL_TARGET_DIR ?= $(HOME)/.cache/reasonix-rust-target-kernel

kernel-check:
	CARGO_TARGET_DIR="$(KERNEL_TARGET_DIR)" cargo fmt --all --check
	CARGO_TARGET_DIR="$(KERNEL_TARGET_DIR)" cargo clippy --workspace --all-targets -- -D warnings
	CARGO_TARGET_DIR="$(KERNEL_TARGET_DIR)" cargo test --workspace
	CARGO_TARGET_DIR="$(KERNEL_TARGET_DIR)" cargo xtask parity --check
	CARGO_TARGET_DIR="$(KERNEL_TARGET_DIR)" cargo xtask deps --check
	CARGO_TARGET_DIR="$(KERNEL_TARGET_DIR)" cargo xtask lint

hooks:
	@git config core.hooksPath .githooks
	@echo "installed: core.hooksPath -> .githooks (pre-push runs fmt and clippy)"

clean:
	rm -rf target gui/desktop-tauri/dist
