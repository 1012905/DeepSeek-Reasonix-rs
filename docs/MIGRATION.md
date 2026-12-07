---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-06
---

# Migration and data directories

## Purpose

This guide covers moving data into the 1.0.0 Rust line from an upstream install
or a 0.9.0 build, running the two side by side, and the data risks of rolling back
to Studio 0.3.0.

The 1.0.0 line no longer shares a user-visible identity with the upstream product.
It uses its own data root, its own CLI binary, and its own environment-variable
prefix.

Because the identity split means 0.9.0 cannot auto-upgrade in place, a 0.9.0 user
must reinstall this build and import their data. There is no automatic in-place
upgrade path from 0.9.0 to the 1.0.0 Rust release.

## Data directory map

| Install / source | Data location | How this build treats it |
| --- | --- | --- |
| 1.0.0 Rust line (this build) | `~/.reasonix-rs` (macOS/Linux); `%USERPROFILE%\.reasonix-rs` (Windows) | Own writable root |
| 0.9.0 prior build | `~/.reasonix` (macOS/Linux); `%APPDATA%\reasonix` (Windows) | Import source only; never written back |
| Upstream desktop Electron | `%APPDATA%\Reasonix Studio` (Windows); `~/Library/Application Support/Reasonix Studio` (macOS); `~/.config/Reasonix Studio` (Linux) | Import source only; never written back |

Project-local configuration also moves to `.reasonix-rs/` inside a project folder;
the old `.reasonix/` project directory is read as a source, not rewritten.

## Environment variables

Only the root-override variables carry the `REASONIX_RS_` prefix. Internal
process variables passed to child processes keep their existing names.

| Purpose | Rust variable |
| --- | --- |
| Home root override | `REASONIX_RS_HOME` |
| State root override | `REASONIX_RS_STATE_HOME` |
| Cache root override | `REASONIX_RS_CACHE_HOME` |

A leftover upstream `REASONIX_HOME` is ignored; it must not be used to redirect
this build's root.

## Import from an upstream or 0.9.0 install

The importer copies, it never moves or deletes. The source directory stays intact,
and the destination receives a pre-import snapshot when it already holds data.

### Non-interactive import (scripts and CI)

```sh
# Plan only: resolve what would import, take no snapshot, write nothing.
reasonix-rs import --from ~/.reasonix --dry-run

# Import every supported category.
reasonix-rs import --from ~/.reasonix

# Restrict to selected categories: config, credentials, sessions, mcp, preferences.
reasonix-rs import --from ~/.reasonix --only sessions,config
```

When `--from` is omitted, the importer probes the known legacy locations in order
and uses the first one that exists.

### What imports

| Category | Tokens | Source entries read |
| --- | --- | --- |
| Config | `config` | `config.toml`, `reasonix.toml`, `settings.json` |
| Credentials | `credentials` | `.env`, provider keys |
| Sessions | `sessions` | `sessions/` history |
| MCP | `mcp` | MCP server configuration |
| Preferences | `preferences` | Theme and interface preferences |

### Import rules

1. Every entry is copied into this build's root; the source tree is never modified.
2. A pre-import backup is written under `~/.reasonix-rs/backup-<timestamp>/` when
   the destination already holds data.
3. Repeating an import is idempotent: existing sessions are matched by session id
   and skipped, so no duplicate conversations appear.
4. One corrupt entry is skipped and counted; the rest still import.
5. A source whose schema version is newer than this build supports holds back the
   config category; history still imports, and the source is not rewritten.
6. The report lists imported / skipped / failed counts and the reason for each
   skipped or failed entry.

## Running both side by side

The two installs resolve disjoint roots. This build writes only under its own
`~/.reasonix-rs` root and never into the upstream or 0.9.0 directory. Keeping both
installed on one machine is supported; their data does not interleave.

## Rollback to Studio 0.3.0

### Data risk

0.9.0 and 0.3.0 share the same `~/.reasonix` directory. Data written by 0.9.0 may use
a newer schema that 0.3.0 cannot read, so starting 0.3.0 against that directory can
fail to open sessions or settings.

### Steps

1. Back up `~/.reasonix` completely before touching anything else.
2. Before installing 0.3.0, rename the data directory (for example
   `~/.reasonix.bak-<timestamp>`) or clear it, so 0.3.0 starts from an empty root.
3. Restore old sessions from the backup only when they are needed.
4. When this build is installed manually later, import from the backup:

```sh
reasonix-rs import --from ~/.reasonix.bak-<timestamp>
```

The 0.3.0 release remains published; this guide describes local data handling only
and does not propose removing or retracting any published release.

## 中文摘要

- **数据根与标识**：本构建数据目录为 `~/.reasonix-rs`（Windows 为
  `%USERPROFILE%\.reasonix-rs`）；CLI 二进制为 `reasonix-rs`；根目录覆盖环境变量为
  `REASONIX_RS_HOME` / `REASONIX_RS_STATE_HOME` / `REASONIX_RS_CACHE_HOME`。
- **导入来源**：0.9.0 与上游 `~/.reasonix`、Electron 的
  `%APPDATA%\Reasonix Studio` 仅作为导入来源，只读不写。
- **迁移命令**：重装本版后运行
  `reasonix-rs import --from <来源目录>`；`--dry-run` 预演，
  `--only sessions,config` 限定类别。导入为复制、幂等；单条损坏跳过不中断；
  目的地已有数据时先写 `backup-<时间戳>/` 快照。两套安装并存时数据互不写入。
- **回退 0.3.0**：0.9.0 与 0.3.0 共用 `~/.reasonix`，0.9.0 写过的新 schema
  数据 0.3.0 大概率读不了。先完整备份 `~/.reasonix`；安装 0.3.0 前把目录改名
  （如 `~/.reasonix.bak-<时间戳>`）或清空，让 0.3.0 空目录启动；需要旧会话时再
  从备份取回；之后手动安装本版时用
  `reasonix-rs import --from <备份目录>` 导入。
- 0.3.0 发布包保持公开，本文不建议删除或撤包。
