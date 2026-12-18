# Cargo target dirs live under the user's cache, never beside the sources: a
# Desktop synced by OneDrive breaks the MSVC linker (D8050). CI's runner has no
# such restriction.
ifeq ($(OS),Windows_NT)
HOME_DIR := $(USERPROFILE)
else
HOME_DIR := $(HOME)
endif

TAURI_TARGET_DIR ?= $(HOME_DIR)/.cache/reasonix-rust-target-tauri
KERNEL_TARGET_DIR ?= $(HOME_DIR)/.cache/reasonix-rust-target-kernel

.PHONY: build fmt lint check test studio studio-tauri-test studio-tauri-check kernel-check hooks clean

# The CLI is the Rust binary in Core/apps/reasonix; there is no second language to
# build beside it.
build:
	cargo build --release -p reasonix-rs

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
	pnpm -C GUI/desktop-tauri tauri dev

# The vitest suite carries the wire parity witness that pins src/port/wire.ts
# to the generated eventwire manifest.
studio-tauri-test:
	pnpm -C GUI/desktop-tauri install --frozen-lockfile
	pnpm -C GUI/desktop-tauri test

# The Tauri shell is its own Cargo workspace and npm root under
# GUI/desktop-tauri/, invisible to the targets above.
studio-tauri-check: export CARGO_TARGET_DIR := $(TAURI_TARGET_DIR)
studio-tauri-check:
	cargo check --manifest-path GUI/desktop-tauri/src-tauri/Cargo.toml

# The Rust kernel workspace (Core/crates/ + Core/apps/ + GUI/apps/ + xtask) uses
# its own target dir; its gates are the parity ledger's evidence.
kernel-check: export CARGO_TARGET_DIR := $(KERNEL_TARGET_DIR)
kernel-check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace
	cargo xtask parity --check
	cargo xtask deps --check
	cargo xtask lint

hooks:
	@git config core.hooksPath .githooks
	@echo "installed: core.hooksPath -> .githooks (pre-push runs fmt, clippy and lint)"

clean:
	cargo clean
ifeq ($(OS),Windows_NT)
	@if exist "gui\desktop-tauri\dist" rmdir /s /q "gui\desktop-tauri\dist"
else
	rm -rf GUI/desktop-tauri/dist
endif
