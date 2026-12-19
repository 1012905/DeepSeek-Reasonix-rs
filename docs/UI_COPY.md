---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-20
---

# Studio UI copy

Purpose: the standard for user-facing wording in the Studio shell. What a machine
can check is held by the frontend i18n suite; the rest is taste a review holds, and
is written down here so a reviewer names a rule instead of a preference.

## Rules a copy change SHOULD follow

| ID | Rule |
| --- | --- |
| C1 | One visual focus per view; secondary actions stay quieter than the primary. |
| C2 | Density down: a screen states one thing at a time, not a paragraph of it. |
| C3 | No decorative text — a label that carries no decision is removed, not styled. |
| C4 | A button reads as a verb and stays short: "Save", not "Save your changes now". |
| C5 | A hint is at most two lines; longer explanation belongs in a document. |
| C6 | A new term is defined at its first use, in the UI or in the glossary below. |
| C7 | Developer-facing prose never ships: no internal ids, error enums, config keys, or mechanism narration. |
| C8 | A control is removed from the tree, not hidden with `display:none !important`. |

## What is already gated

These run in `pnpm test` on any `GUI/desktop-tauri/**` change, so a copy edit trips
them before review. Do not add a second harness for behavior they already hold.

| Suite | Holds |
| --- | --- |
| `i18n.test.ts` | Every Chinese string on screen resolves in the English catalogue; no duplicate key across catalogue files. |
| `msg/msg.test.ts` | Every key is worded in both languages with matching `{placeholders}`; no dead or orphaned key. |
| `notice_wording.test.ts` | Every notice placeholder is actually supplied by a caller. |
| `terminology.test.ts` | A recurring term keeps one English word, ratcheted by a shrinking budget. |

Key parity, placeholder parity, coverage, dedup and dead-key removal are therefore
already enforced. The `terminology.test.ts` budget is the piece this change adds.

## Glossary

One Chinese source term maps to one English word product-wide. The ratcheted rows
are enforced today; the rest are the target a review steers toward.

| Term | English | Not | Status |
| --- | --- | --- | --- |
| 会话 | session | conversation | ratcheted |
| 供应商 / 服务商 | provider | vendor | ratcheted |
| 工作区 | workspace | work area | clean |
| 审批 | approval | authorization | target |
| 拒绝 | refusal | denial | target |
| 检查点 | checkpoint | snapshot | target |
| 记忆 | memory | remember | target |
| 技能 | skill | ability | target |
