---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-20
---

# Reasonix TUI — how to run it / 怎么运行

Extract this whole archive somewhere and run the `rikka-tui` binary from inside
that directory. The binary is not standalone: the launch profiles shipped in
`startup.toml` name every adapter payload as `${RIKKA_TUI_EXE_DIR}/adapters/...`,
and that variable is always the directory holding the running executable.

The front end also falls back to a `startup.toml` beside the executable, so
moving the binary out on its own leaves the picker with no shipped group; only a
file in the launch directory or the data root can still supply one. Move the
whole tree and everything keeps working.

The canonical copy of this page is `docs/TUI_QUICKSTART.md` in
`DeepSeek-Reasonix-rs`, and each release page carries the same steps. The
`tui-v1.0.0-alpha.1` archive holds no copy of it — staging this file at the
archive root is the packaging half that follows this release, so read the page
matching the build you hold.

## What you type

Three names are in play and only one of them goes at the prompt: the release line
is Reasonix TUI, the archive is `RikkaTUI-*`, and the binary you run is
`rikka-tui` (`rikka-tui.exe` on Windows), which is the upstream project's name.
Type `rikka-tui`. Of the others, only the `RIKKA_TUI_*` environment variables
below are yours to set.

The rename covers the archive, not the program's self-naming: `--version` and
`--help` still print `agent-tui`, and config and data still live under
`%APPDATA%\agent-tui`. `TUI/rikka/` is a verbatim upstream import, so those
strings move only upstream, and moving the data root is a migration of your own
state rather than a packaging change (#480).

## Layout after extraction

| Path | What it is |
| --- | --- |
| `rikka-tui[.exe]` | the terminal frontend |
| `startup.toml` | the launch profiles `/kernel` picks from |
| `adapters/acp2rsjp/acp2rsjp[.exe]` | ACP-to-profile bridge |
| `adapters/acp2rsjp/profiles/*.toml` | one profile per ACP agent |
| `adapters/reasonix/reasonix-adapter[.exe]` | talks to the Reasonix kernel |
| `adapters/opencode/` | Node adapter: `main.js` plus its dependencies |
| `LICENSE`, `THIRD_PARTY_LICENSES.md` | licences |

## Windows

```powershell
cd $env:USERPROFILE\Downloads
$zip = "RikkaTUI-<version>-x86_64-pc-windows-msvc.zip"
$h = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
$want = (Get-Content "$zip.sha256").Split(" ")[0]
if ($h -eq $want) { "sha256 ok" } else { throw "sha256 mismatch: $h != $want" }
Expand-Archive $zip -DestinationPath "$env:LOCALAPPDATA\Programs\RikkaTUI"
& "$env:LOCALAPPDATA\Programs\RikkaTUI\rikka-tui.exe" --version
```

Then start it from that directory:

```powershell
cd "$env:LOCALAPPDATA\Programs\RikkaTUI"
.\rikka-tui.exe
```

## Linux

```bash
cd ~/Downloads
a=RikkaTUI-<version>-x86_64-unknown-linux-gnu.tar.gz
sha256sum -c "$a.sha256"        # must print "<archive>: OK"
mkdir -p ~/.local/share/RikkaTUI
tar -xzf "$a" -C ~/.local/share/RikkaTUI
cd ~/.local/share/RikkaTUI
./rikka-tui --version && ./rikka-tui
```

## First run, and what correct looks like

- `rikka-tui --version` prints two lines: `agent-tui <version>` and
  `protocol <major>`. The version equals the release tag without `tui-v`; the
  first word is the name the imported tree gives itself, not the file you ran.
- `rikka-tui --smoke` prints `smoke ok`. It is headless and needs no model, no
  API key and no adapter process.
- Plain `rikka-tui` opens the kernel picker, not a session. There is no built-in
  adapter: `adapter.command` has no default, so when no `--adapter` flag or
  configured command is given the front end renders the startup-group list and
  restarts itself into the group you confirm. Start a group directly with
  `rikka-tui --kernel reasonix` or `rikka-tui --kernel acp-opencode`. Only
  `--adapter <program>` or a configured `adapter.command` skips the picker and
  launches that process.
- `/kernel` inside the UI opens the same list, and it is only a command while a
  startup file has groups. `--kernel <id>` names a group from `startup.toml`; an
  unknown id is refused and lists the available ones. With no startup file and no
  configured adapter, `rikka-tui` prints its usage and exits.

## Config, data and logs

| Location | Windows | Linux |
| --- | --- | --- |
| Data root | `%APPDATA%\agent-tui` | `$XDG_CONFIG_HOME/agent-tui`, else `~/.config/agent-tui` |
| Config file | `<data root>\config.toml` | `<data root>/config.toml` |
| Config override | `RIKKA_TUI_CONFIG=<path>`, or `--config <path>` | same |
| Profile overrides | `RIKKA_TUI_STARTUP_CONFIG=<path>`, else cwd, else data root, else the executable's own directory | same |

The frontend keeps no settings or session log of its own. While a screen holds the
alternate screen it does redirect the process's stderr to `agent-tui.stderr.log`
in the system temp directory, truncated at each start, so a library's stray
printing cannot smear the frame.

A failure the running adapter reports reaches the screen as an error on the item
it belongs to; a run whose adapter will not start ends on the terminal instead,
with `agent-tui: <reason>` and the adapter's own stderr lines after it. Startup
warnings carry the same prefix. Both variables above are read by the frontend
only; `RIKKA_TUI_EXE_DIR` is not something you set — the frontend computes it from
its own path and passes it to each adapter.

## How the adapters relate to the kernel and Studio

The terminal frontend speaks the TUI protocol to one adapter process. Three
routes ship, and each needs something this archive does not contain:

| Profile | Adapter | What else it needs |
| --- | --- | --- |
| `reasonix` | `adapters/reasonix/reasonix-adapter` | the Studio host binary; see below |
| `acp-opencode`, `acp-doubao` | `adapters/acp2rsjp/acp2rsjp` with a profile TOML from `adapters/acp2rsjp/profiles/` | the ACP agent that profile names |
| `opencode` | `node adapters/opencode/main.js` | Node on `PATH` |

`startup.toml` hands the reasonix route `--host-bin reasonix-studio-host`. That
flag is a path rather than a program name: the adapter searches nothing and
refuses with `host binary ... does not exist` unless the value resolves to a
file. The host ships with the desktop line's installer, not with this archive, so
the shipped group only starts when that name happens to resolve relative to the
directory you launched from.

To use it reliably, copy the host beside `rikka-tui` and write your own group.
The value is opened as given, so name the file your platform calls it:
`reasonix-studio-host.exe` on Windows, `reasonix-studio-host` on Linux.

```toml
[[kernel]]
id = "reasonix-local"
description = "Reasonix Studio (local host)"
args = ["--adapter", "${RIKKA_TUI_EXE_DIR}/adapters/reasonix/reasonix-adapter", "--", "--host-bin", "${RIKKA_TUI_EXE_DIR}/reasonix-studio-host.exe"] # drop .exe on Linux
```

Launch with `--kernel reasonix-local`, or pick it under `/kernel`. Your copy goes
in `<data root>/startup.toml`, which is searched before the archive's — and the
first file that yields any group wins outright, so that file has to repeat every
shipped group you still want, not just your new one.

Studio and this terminal are two independent frontends over one kernel. Neither
contains the other, and neither updates the other.

## Upgrade and remove

There is no updater: no catalog, no self-update command. Upgrading means
downloading the new archive for your target, extracting it into a fresh
directory, and re-checking its sidecar.

Your settings live under the data root, so they survive; the conversations belong
to the adapter you ran, not to this frontend, and the `reasonix` route's host
keeps them in the same data directory Studio uses. Remove the product by deleting
the extracted directory; delete `<data root>` too if you want the settings gone.
