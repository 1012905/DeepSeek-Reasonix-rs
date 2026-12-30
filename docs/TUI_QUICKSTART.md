---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-30
---

# Reasonix TUI — how to run it / 怎么运行

Two things put this terminal on a machine. The Studio Windows installer stages it
under `bin\rikkatui\` as `rstui.exe`, which is the path this page's last half
describes, or you extract upstream's own archive and run
`agent-tui-release-x86_64-pc-windows-msvc\agent-tui.exe` from inside that folder.

Either way the binary is not standalone: the launch profiles in `startup.toml`
name every adapter payload as `${RIKKA_TUI_EXE_DIR}/adapters/...`, and that
variable is always the directory holding the running executable. The front end
also falls back to a `startup.toml` beside the executable, so moving the binary out
on its own leaves the picker with no shipped group; only a file in the launch
directory or the data root can still supply one. Move the whole tree and
everything keeps working.

The canonical copy of this page is `docs/TUI_QUICKSTART.md` in
`DeepSeek-Reasonix-rs`. The release it describes is the one pinned in
`TUI/bundle.json`; the behaviours below are upstream's, recorded against the
source this repository imported before ADR 0010 removed it, and reading the page
that matches the build you hold is still the rule.

## What you type

Three names are in play and only one of them goes at the prompt: the release line
is Reasonix TUI, the archive is `agent-tui-<target>.zip`, and the program is
`agent-tui.exe` upstream or `rstui.exe` where the Studio installer staged it. Of
the other names, only the `RIKKA_TUI_*` environment variables below are yours to
set.

The installer puts that directory on `PATH` by itself, during installation, so the
command you type is `rstui`; the Terminal switch on the Studio settings page edits
that same entry afterwards rather than gating it.

The rename covers the file, not the program's self-naming: `--version` and `--help`
still print `agent-tui`, and config and data still live under
`%APPDATA%\agent-tui`. The binary is built upstream, so those strings move only
upstream, and moving the data root is a migration of your own state rather than a
packaging change (#480).

## Layout after staging or extraction

| Path | What it is |
| --- | --- |
| `rstui.exe` / `agent-tui.exe` | the terminal frontend — one file, two names |
| `startup.toml` | the launch profiles `/kernel` picks from |
| `adapters/reasonix/reasonix-adapter.exe` | talks to the Reasonix kernel |
| `adapters/reasonix/reasonix-studio-host.exe` | a host of upstream's own build |
| `adapters/acp2rsjp/acp2rsjp.exe` | ACP-to-profile bridge |
| `adapters/acp2rsjp/profiles/*.toml` | one profile per ACP agent |
| `adapters/raccoon/raccoon-adapter.exe` | another adapter payload |
| `adapters/opencode/`, `adapters/zcode/` | Node adapters with their dependencies |
| `LICENSE`, `THIRD_PARTY_LICENSES.md` | licences |

## Windows, from the archive

The archive carries no `.sha256` sidecar, so the digest to compare against is
`sha256_zip` in this repository's `TUI/bundle.json`.

```powershell
cd $env:USERPROFILE\Downloads
$zip = "agent-tui-x86_64-pc-windows-msvc.zip"
$h = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
$want = "the sha256_zip that TUI/bundle.json names"
if ($h -eq $want) { "sha256 ok" } else { throw "sha256 mismatch: $h != $want" }
Expand-Archive $zip -DestinationPath "$env:LOCALAPPDATA\Programs\RikkaTUI"
cd "$env:LOCALAPPDATA\Programs\RikkaTUI\agent-tui-release-x86_64-pc-windows-msvc"
.\agent-tui.exe
```

From an installed Studio build the same directory is
`$env:ProgramFiles\Reasonix Studio\bin\rikkatui` (or its per-user equivalent), and
`rstui` is on `PATH` there without asking: `src-tauri/nsis-hooks.nsh` appends that
folder on every install, and the registry that receives it follows the installer's
mode.

An all-users install writes the machine value
`HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment`; a current-user
install writes `HKCU\Environment`; and an installer that offers the choice appends
to whichever of the two the person running it picked.
`src-tauri/tauri.conf.json` declares no mode, so the installer's own default settles
it.

The Terminal switch is a different mechanism over the same entry. It reads both
registries and reports which one holds the folder — system, user, or neither — and
turning it on adds a **user-scope** entry, because that is the one a normal process
may write. Turning it off removes the folder from both, and clearing the machine
value needs administrator rights, which is what the page says when it answers
`access-denied`. Either way the change reaches terminals opened afterwards.

## Other platforms

There is no Linux or macOS archive to download: upstream publishes a Windows
binary payload, and the tag's own source snapshots are the rest. A non-Windows
terminal means building `https://gitee.com/rikkarikka/rikka-tui` there, so the
paths in the table below are what such a build reads, not what this repository
ships.

## First run, and what correct looks like

- `agent-tui --version` prints two lines: `agent-tui <version>` and
  `protocol <major>`. The version equals the release tag without the leading `v`;
  the first word is the name the program gives itself, not the file you ran.
- `agent-tui --smoke` prints `smoke ok`. It is headless and needs no model, no
  API key and no adapter process.
- Plain `agent-tui` opens the kernel picker, not a session. There is no built-in
  adapter: `adapter.command` has no default, so when no `--adapter` flag or
  configured command is given the front end renders the startup-group list and
  restarts itself into the group you confirm. Start a group directly with
  `agent-tui --kernel reasonix` or `agent-tui --kernel acp-opencode`. Only
  `--adapter <program>` or a configured `adapter.command` skips the picker and
  launches that process.
- `/kernel` inside the UI opens the same list, and it is only a command while a
  startup file has groups. `--kernel <id>` names a group from `startup.toml`; an
  unknown id is refused and lists the available ones. With no startup file and no
  configured adapter, the program prints its usage and exits.

## Config, data and logs

| Location | Windows | A build from upstream source |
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

The terminal frontend speaks the TUI protocol to one adapter process. The archive
ships six launch groups and every payload they name sits inside that folder:

| Profile | Adapter | What else it needs |
| --- | --- | --- |
| `reasonix` | `adapters/reasonix/reasonix-adapter.exe` | a `reasonix-studio-host` binary |
| `acp-opencode`, `acp-doubao` | `adapters/acp2rsjp/acp2rsjp.exe` with a profile TOML from `adapters/acp2rsjp/profiles/` | the ACP agent that profile names |
| `opencode`, `zcode` | `node adapters/<name>/main.js` | Node on `PATH` |
| `raccoon` | `adapters/raccoon/raccoon-adapter.exe` | nothing further |

Upstream's own `startup.toml` sends the reasonix route at
`adapters/reasonix/reasonix-studio-host.exe` — a host that ships inside the archive,
built by upstream. `TUI/startup.toml` is the file the Studio installer stages over
it: one `reasonix` group, whose `--host-bin` points at
`${RIKKA_TUI_EXE_DIR}/../reasonix-studio-host.exe` instead, which is the host this
package carries at `bin\reasonix-studio-host.exe`.

That flag is a path rather than a program name: the adapter searches nothing and
refuses with `host binary ... does not exist` unless the value resolves to a file.
So the staged group starts only against the installed host, and the archive's own
group only against upstream's — a second host binary this repository neither builds
nor hashes.

To use your own host, write your own group naming it as a full path:

```toml
[[kernel]]
id = "reasonix-local"
description = "Reasonix Studio (local host)"
args = ["--adapter", "${RIKKA_TUI_EXE_DIR}/adapters/reasonix/reasonix-adapter.exe", "--", "--host-bin", "C:\\Program Files\\Reasonix Studio\\reasonix-studio-host.exe"]
```

Launch with `--kernel reasonix-local`, or pick it under `/kernel`. Your copy goes
in `<data root>/startup.toml`, which is searched before the staged file's — and the
first file that yields any group wins outright, so that file has to repeat every
shipped group you still want, not just your new one.

Studio and this terminal are two independent frontends over one kernel. Neither
contains the other, and neither updates the other.

## Upgrade and remove

There is no updater in the terminal: no catalog, no self-update command. Studio
updates itself and stages a new `bin\rikkatui\` when its release line moves;
downloading the archive means comparing it against the pin yourself and extracting
into a fresh directory.

Your settings live under the data root, so they survive; the conversations belong
to the adapter you ran, not to this frontend, and the `reasonix` route's host
keeps them in the same data directory Studio uses. Remove the terminal from an
install by turning the Terminal switch off and uninstalling Studio, or delete the
extracted directory; delete `<data root>` too if you want the settings gone.

Both steps carry weight: the uninstall hook cleans only the registry the installer's
mode chose, so a user-scope entry the switch added under an all-users install stays
behind, naming a deleted folder, unless the switch is turned off first.
