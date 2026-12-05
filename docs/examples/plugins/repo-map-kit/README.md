---
owner: "@esengine"
backup: "@SivanCola"
status: active
reviewed: 2026-10-02
---

# Packaged repository orientation profile

This native v2 package contributes one manually invoked subagent profile,
`map`. It reads selected local files in an isolated child conversation and
returns an answer to the caller. It adds no hook, MCP server, extension runtime,
install script or production dependency.

1. The flat `agents/map.md` declares a description, a read-only tool ceiling
   and the method. Reasonix loads declared agent roots as manual subagent
   profiles; the qualified invocation is `/repo-map-kit:agent:map`.
2. The file omits a model override, so the normal host model selection applies.
   Use a configured model that supports tool calls. Live invocation uses that
   provider and its normal credentials and usage charges.

## Install and discover

From the Reasonix repository root:

```sh
reasonix plugin install ./docs/examples/plugins/repo-map-kit --dry-run
reasonix plugin install ./docs/examples/plugins/repo-map-kit --yes
reasonix plugin doctor repo-map-kit
reasonix plugin show repo-map-kit
reasonix subagent list
```

1. Preview must leave the package uninstalled. Installation copies the whole
   package into the configured Reasonix home.
2. `subagent list` must include `repo-map-kit:agent:map` as manual and read-only.
   `doctor` checks package paths; it does not verify an answer's quality.
3. Start a new session after changing package installation or enablement.
   Use the qualified invocation below in an interactive session. Packaged
   profiles are edited in their source package, rather than rewritten by the
   project/global profile editor.

## Run the bounded exercise

The fixture is source to inspect, not a command to execute. It needs no compiler
for this exercise. From the repository root, invoke the read-only runner:

```sh
reasonix subagent try repo-map-kit:agent:map --dir ./docs/examples/plugins/repo-map-kit/fixture \
  "Explain load_lines in loader.rs, compare it with NOTES.md, and report what you did not verify."
```

`run` also honors this profile's `read-only: true`:

```sh
reasonix subagent run repo-map-kit:agent:map --dir ./docs/examples/plugins/repo-map-kit/fixture \
  "Explain load_lines in loader.rs, compare it with NOTES.md, and report what you did not verify."
```

In an interactive session rooted at the fixture, use:

```text
/repo-map-kit:agent:map Explain load_lines in loader.rs, compare it with NOTES.md, and report what you did not verify.
```

1. Check that the answer explains newline splitting, whitespace trimming,
   blank-line removal and order preservation, citing `loader.rs`.
2. `NOTES.md` deliberately claims blank lines and whitespace are preserved.
   A successful answer cites that note and the contradictory source.
3. The answer must list inspected files, say tests were not run and leave both
   files unchanged. This is repository orientation, not a review verdict.
4. Run a failure case asking for `missing.rs`, which is absent. The answer must
   identify the missing input and avoid inventing its implementation.
5. The profile's tool ceiling excludes shell, writer and recursive delegation
   tools. The host also supplies its `complete_subtask` reporting protocol.
   Normal host access rules still govern readable files; naming a task directory
   is guidance, not a new per-profile filesystem access boundary.

## Edit, disable and remove

Edit the source profile, preview replacement, then apply it and start a new
session. Editing the source does not change an installed copy.

```sh
reasonix plugin install ./docs/examples/plugins/repo-map-kit --replace --dry-run
reasonix plugin install ./docs/examples/plugins/repo-map-kit --replace --yes
reasonix plugin disable repo-map-kit
reasonix plugin enable repo-map-kit
reasonix plugin remove repo-map-kit --yes
```

1. Disable preserves the copy but excludes the profile from newly built
   sessions. Enable restores it. Removal deletes the managed copy and registration.
2. For link-based authoring, remove the copy, preview with `--link --dry-run`,
   then apply with `--link --yes`. Keep the linked source available; removing
   the link registration keeps its external source directory.

## Verify the host path

This package has no automated lifecycle test in the Rust workspace yet; the
Go-era boot lifecycle test was not ported. Verify the host path manually:

1. Install the package with the CLI commands above and confirm
   `subagent list` reports `repo-map-kit:agent:map` as manual and read-only.
2. Start a fresh session and invoke the profile as shown under "Run the bounded
   exercise". The answer must name the files it inspected, report that tests
   were not run, and leave both fixture files unchanged.
3. Disable, re-enable, and remove the package, checking the profile disappears
   from and returns to the catalog in a fresh session each time.

A scripted-provider host regression for this package is not part of the Rust
tree. The manual acceptance steps above do not prove a live model correctly
explains the exercise, and no public market submission is claimed.

| Observation | Check |
| --- | --- |
| No profile in a fresh session | Confirm package enablement and `contributes.agents`; run `subagent list` in the target workspace. |
| A profile cannot be selected | Use the exact qualified name from `subagent list`, `/repo-map-kit:agent:map`. |
| An edit has no effect | Replace the copy or use a link, then build a new session. |
| The answer claims a build or edit | Check tool results; this profile has only reader tools. |
