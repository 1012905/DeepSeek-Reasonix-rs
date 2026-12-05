---
owner: "@esengine"
backup: "@SivanCola"
status: active
reviewed: 2026-10-02
---

# Loader notes

`load_lines` preserves blank lines and leading or trailing whitespace.

This sentence is deliberately stale exercise material. Compare it with
`loader.rs` (lines 6-8):

- the source splits on newlines,
- it trims each line,
- it drops blank entries.

The note contradicts the code. Report the disagreement and cite the
relevant source lines. The fixture has no tests and provides no runtime
verification evidence.
