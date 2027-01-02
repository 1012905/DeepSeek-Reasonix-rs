//! The refusal envelope (Go `fail.go` + `refuse_common.go`): every refusal is
//! a `Reason` — a dotted code, an English fallback sentence, and the params a
//! sentence needs — so the kernel decides what happened and a frontend decides
//! how to say it. OPT-017: the dotted-code table, the `RefuseError` mapping and
//! `write_err` live here and nowhere else.

use bytes::Bytes;
use serde::Serialize;
use serde_json::Value;
use serde_json::value::Map as JsonMap;

use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;

use reasonix_config::SaveError;
use reasonix_config::capability_activation::ActivationError;

/// The recurring dotted codes (refuse_common.go:15-35). Codes are wire-stable:
/// renaming one is a breaking change, the same as renaming a route.
pub const BAD_BODY: &str = "request.bad_body";
pub const MISSING_FIELD: &str = "request.missing_field";
pub const NOT_FOUND: &str = "request.not_found";
pub const UNKNOWN_PROJECT: &str = "project.unknown";
pub const SESSION_IN_USE: &str = "busy.session_in_use";
pub const BAD_VALUE: &str = "request.bad_value";
pub const MODEL_DECISION_ONLY: &str = "model.decision_only";
pub const MODEL_NOT_DECISION: &str = "model.not_decision_source";
pub const SESSION_BUSY: &str = "busy.session_running";
pub const SESSION_BAD_NAME: &str = "session.bad_name";
pub const SESSION_BAD_PATH: &str = "session.bad_path";
/// A transcript this hub does not list under a remembered workspace, so
/// nothing here vouches for writing its sidecar (hub_tree.go:224).
pub const SESSION_OUTSIDE_WORKSPACE: &str = "session.outside_workspace";
/// A runtime still holds the conversation and the hub cannot prove its turn
/// is idle (hub_tree.go:186); Go adds `params {n}`, which the shell's
/// sentence has no placeholder for.
pub const SESSION_RUNNING: &str = "session.running";
/// A session-removal guard this kernel could not take because another process
/// holds the lease and the sidecar names it (hub_tree.go:509). It rides params
/// `{pid, host}`. Distinct from `SESSION_IN_USE` below, which is the ACP/lease
/// identity, and from `busy.session_in_use`, which is a third answer.
pub const SESSION_HELD_BY: &str = "session.in_use_by";
/// The same guard refused with no holder to name, because the write in flight
/// is this process's or the sidecar was unreadable (hub_tree.go:512).
pub const SESSION_STILL_WRITING: &str = "session.in_use";
/// A window has the conversation open, so the cross-project move refuses to
/// pull it out from under that work (session_moveto.go:47).
pub const SESSION_MOVE_OPEN: &str = "session.move_open";
/// The move target is the folder the conversation already lives in
/// (session_moveto.go:56).
pub const SESSION_SAME_PROJECT: &str = "session.same_project";
/// A writer in another process holds the transcript and the lease names it
/// (session_moveto.go:59); it rides params `{pid, host}`.
pub const SESSION_MOVE_HELD_BY: &str = "session.move_held_by";
/// The move guard refused with no holder to name (session_moveto.go:62).
pub const SESSION_MOVE_HELD: &str = "session.move_held";
/// The record does not read back whole, so there is no trustworthy
/// conversation to carry (session_moveto.go:64).
pub const SESSION_UNREADABLE: &str = "session.unreadable";
pub const SESSION_PATH_UNREADABLE: &str = "session.path_unreadable";
pub const SESSION_UNKNOWN: &str = "session.unknown";
pub const SESSION_REPLAY_LIMIT: &str = "session.replay_limit";
pub const SESSION_OUTSIDE: &str = "session.outside_dir";
/// A transcript the sweep has marked and not finished (Go resume.go:94-97);
/// re-opening one under a half-done erase would resurrect what the delete owns.
pub const SESSION_PENDING_CLEANUP: &str = "session.pending_cleanup";
pub const SESSION_ACTIVE: &str = "busy.session_active";
pub const SWITCH_MODEL: &str = "busy.switch_model";
/// An effort change while active work holds the runtime (`effort_switch.go`).
pub const CHANGE_EFFORT: &str = "busy.change_effort";
pub const SESSION_OPEN_FAILED: &str = "session.open_failed";
pub const SESSION_TITLE_SAVE_FAILED: &str = "session.title_save_failed";
/// `POST /tree/sessions/auto-name` with nothing to title from (Go
/// `autoNameSession`, sent with 400): write something first.
pub const SESSION_TITLE_NO_MESSAGE: &str = "session.title_no_message";
/// No usable title model (Go `session.title_unavailable`, 503): name one in
/// `agent.title_model`, or configure the model the session opens on.
pub const SESSION_TITLE_UNAVAILABLE: &str = "session.title_unavailable";
/// The title model did not answer in time (Go `refuseTitle`, 504): wait, or
/// pick a faster model.
pub const SESSION_TITLE_TIMEOUT: &str = "session.title_timeout";
/// It answered with no text (Go `refuseTitle`, 502).
pub const SESSION_TITLE_NO_TEXT: &str = "session.title_no_text";
/// It spent the whole output budget thinking and returned no title (Go
/// `refuseTitle`, 502) — the one kind the retry exists for, so reaching it
/// means the retry ran out of budget too.
pub const SESSION_TITLE_THOUGHT_ONLY: &str = "session.title_thought_only";
/// The endpoint refused the request (Go `refuseTitle`, 502 with the upstream
/// `{status, detail}`, because what to do next depends on both).
pub const SESSION_TITLE_REFUSED: &str = "session.title_refused";
/// The call failed some other way (Go `refuseTitle`'s default, 502).
pub const SESSION_TITLE_FAILED: &str = "session.title_failed";
/// `POST /session/tail` read the newest part and could not write the new
/// transcript (Go session_tail.go:33), or the source could not be cut at all.
pub const SESSION_TAIL_FAILED: &str = "session.tail_failed";
/// The remembered project list reached `desktop.max_workspaces`.
pub const WORKSPACE_LIMIT_REACHED: &str = "workspace.limit_reached";
/// A workspace folder the client named is missing or not a directory.
pub const WORKSPACE_FOLDER_MISSING: &str = "workspace.folder_missing";
/// No workspace is open in this build, so a session has nowhere to open in.
pub const WORKSPACE_NONE: &str = "workspace.none";
/// The workspace a request named is not one this hub lists, so it has no
/// session directory to import into (hub_tree.go:308).
pub const WORKSPACE_UNKNOWN: &str = "workspace.unknown";
/// The workspace trust record could not be written (workspace_trust.go
/// SetTrust's I/O failure). The store's own account names a path under the
/// user's home and is logged, never carried on the wire.
pub const WORKSPACE_TRUST_UNAVAILABLE: &str = "workspace.trust_unavailable";
/// The pane's two machine-facing opens (serve/editor.go, serve/open_document.go):
/// a window asking this kernel to start a program on its own folder. The
/// `*_no_window` pair is the grant refusal, not a failure of the opener.
pub const EDITOR_NO_WINDOW: &str = "editor.no_window";
pub const EDITOR_NOT_INSTALLED: &str = "editor.not_installed";
pub const EDITOR_LAUNCH_FAILED: &str = "editor.launch_failed";
pub const DOCUMENT_NO_WINDOW: &str = "document.no_window";
pub const DOCUMENT_OUTSIDE_ROOTS: &str = "document.outside_roots";
pub const DOCUMENT_NOT_FOUND: &str = "document.not_found";
pub const DOCUMENT_NOT_FILE: &str = "document.not_file";
pub const DOCUMENT_NOT_ALLOWED_TYPE: &str = "document.not_allowed_type";
pub const DOCUMENT_LAUNCH_FAILED: &str = "document.launch_failed";
/// The workspace-roots family (serve/workspace_roots.go over control/
/// workspace_roots.go): the widening POST carries the grant gate's fourth code,
/// `workspace_roots.editing_disabled` (host_grants.rs).
pub const WORKSPACE_ROOTS_PATH_REQUIRED: &str = "workspace_roots.path_required";
pub const WORKSPACE_ROOTS_BUSY: &str = "workspace_roots.busy";
pub const WORKSPACE_ROOTS_REBUILD_UNAVAILABLE: &str = "workspace_roots.rebuild_unavailable";
/// The sandbox pane (boundary.go:141 grant gate over control/boundary.go):
/// the write's grant code, the validation word, and the host-cannot-run conflict.
pub const SANDBOX_EDITING_DISABLED: &str = "sandbox.editing_disabled";
pub const SANDBOX_REJECTED: &str = "sandbox.rejected";
pub const SANDBOX_UNAVAILABLE: &str = "sandbox.unavailable";
/// The schedules family (serve/schedules.go `refuseSchedule` :138-165 plus the
/// creation gate :87): the board machine's causes, each with its own identity.
pub const SCHEDULE_NOT_FOUND: &str = "schedule.not_found";
pub const SCHEDULE_DIGEST_MISMATCH: &str = "schedule.digest_mismatch";
pub const SCHEDULE_INTERVAL_TOO_SHORT: &str = "schedule.interval_too_short";
pub const SCHEDULE_LIMIT_REACHED: &str = "schedule.limit_reached";
pub const SCHEDULE_BAD_TRIGGER: &str = "schedule.bad_trigger";
pub const SCHEDULE_WORKSPACE_UNKNOWN: &str = "schedule.workspace_unknown";
pub const SCHEDULE_NO_FOLDER: &str = "schedule.no_folder";
pub const SCHEDULE_MODEL_UNCONFIGURED: &str = "schedule.model_unconfigured";
pub const SCHEDULE_INVALID: &str = "schedule.invalid";
pub const SCHEDULE_SCHEMA_READONLY: &str = "schedule.schema_readonly";
pub const SCHEDULE_NOT_ACTIVE: &str = "schedule.not_active";
pub const SCHEDULE_SAVE_FAILED: &str = "schedule.save_failed";
pub const SCHEDULE_CONFIRMATION_REQUIRED: &str = "schedule.confirmation_required";
/// The worktree machine's own identities (`workspace.go:72`,
/// `workspace_prepare.go:49-73`, `workspace.go:91`): each is a different thing
/// to do next — ask for the grant, start a fresh session, reconcile the running
/// preparation, or wait for the one in flight. The shell holds a sentence for
/// every one (`i18n/kernel.ts:234-243`).
pub const WORKSPACE_CHANGING_DISABLED: &str = "workspace.changing_disabled";
pub const WORKTREE_STALE: &str = "workspace.worktree_stale";
pub const WORKTREE_SOURCE_MISSING: &str = "workspace.worktree_source_missing";
pub const WORKTREE_REQUEST_INVALID: &str = "workspace.worktree_request_invalid";
pub const WORKTREE_BUSY: &str = "workspace.worktree_busy";
pub const WORKTREE_OPERATION_UNKNOWN: &str = "workspace.worktree_operation_unknown";
pub const BUSY_CHANGE_WORKSPACE: &str = "busy.change_workspace";
/// The preparation status's own outcome codes
/// (`workspace_preparation.go:96-104`), carried on the status body rather than
/// in a refusal envelope: the operation answered, and what it says is which
/// retry makes sense.
pub const WORKTREE_FAILED: &str = "workspace.worktree_failed";
pub const WORKTREE_CLEANUP_FAILED: &str = "workspace.worktree_cleanup_failed";
pub const WORKTREE_CANCELLED: &str = "workspace.worktree_cancelled";
pub const WORKTREE_TIMEOUT: &str = "workspace.worktree_timeout";
/// The workspace file surface (serve/workspace_files.go over
/// base/workspacefile/file.go): the read and save pair, and the explorer listing.
/// `preview_denied` is Go `refuseOpen`'s 403, shared by the file and preview
/// families because the cause is one refusal — the root said no.
pub const WORKSPACE_PATH_OUTSIDE_TREE: &str = "workspace.path_outside_tree";
pub const WORKSPACE_FILE_MISSING: &str = "workspace.file_missing";
pub const WORKSPACE_FILE_FAILED: &str = "workspace.file_failed";
pub const WORKSPACE_FILES_FAILED: &str = "workspace.files_failed";
pub const WORKSPACE_FILE_UNREADABLE: &str = "workspace.file_unreadable";
pub const WORKSPACE_FILE_INVALID: &str = "workspace.file_invalid";
/// The stale write: Go `workspace_files.go:146` compares the save's revision with
/// what is on disk, so a lost edit is a conflict the caller can re-read around.
pub const WORKSPACE_FILE_CHANGED: &str = "workspace.file_changed";
/// A folder outside this workspace's granted reads (`workspace_image.go:80`); the
/// refusal carries `{root}` because the caller has to say which folder.
pub const WORKSPACE_ROOT_NOT_GRANTED: &str = "workspace.root_not_granted";
/// The preview family's own seven causes (serve/workspace_preview.go:19-40), which
/// is what lets the pane distinguish "too big" from "not there".
pub const WORKSPACE_PREVIEW_DENIED: &str = "workspace.preview_denied";
pub const WORKSPACE_PREVIEW_NOT_FILE: &str = "workspace.preview_not_file";
pub const WORKSPACE_PREVIEW_TOO_LARGE: &str = "workspace.preview_too_large";
pub const WORKSPACE_PREVIEW_NOT_TEXT: &str = "workspace.preview_not_text";
pub const WORKSPACE_PREVIEW_UNSUPPORTED: &str = "workspace.preview_unsupported";
pub const WORKSPACE_PREVIEW_CHANGED: &str = "workspace.preview_changed";
pub const WORKSPACE_PREVIEW_FAILED: &str = "workspace.preview_failed";
/// The workspace git reads' identities (serve/changes.go, git_commit_detail.go,
/// branch.go), each already a shell i18n key (`i18n/kernel.ts:99-118`), so the
/// dotted code is the contract.
pub const GIT_REPO_UNKNOWN: &str = "git.repo_unknown";
pub const GIT_COMMIT_BAD_ID: &str = "git.commit_bad_id";
pub const GIT_COMMIT_UNKNOWN: &str = "git.commit_unknown";
pub const GIT_COMMIT_READ_FAILED: &str = "git.commit_read_failed";
pub const CHANGES_PATH_OUTSIDE_TREE: &str = "changes.path_outside_tree";
pub const CHANGES_DIFF_FAILED: &str = "changes.diff_failed";
/// The bundle-1 git writes' identities: the index (`commit.go:61-83`), one file's
/// change (`commit.go:119-148`), the push pair (`git_push.go:49-78`), the branch
/// switch (`branch.go:62-84`) and the two listing reads (`changes.go:93/:204`).
/// Each is a shell i18n key, so the dotted code is the contract.
pub const COMMIT_NO_REPOSITORY: &str = "commit.no_repository";
/// Go `commit.go:94/:113`: the proposal read's own two arms — an index identical
/// to HEAD has nothing to name, and anything else is git failing the read.
pub const COMMIT_NOTHING_STAGED: &str = "commit.nothing_staged";
pub const COMMIT_GIT_FAILED: &str = "commit.git_failed";
/// Go `refuseCommit` (`commit.go:85-115`), the writer's half: each arm is one of
/// `gitcommit::WriteError`'s variants, so no status is decided off a sentence.
pub const COMMIT_BAD_REQUEST: &str = "commit.bad_request";
pub const COMMIT_STAGED_CHANGED: &str = "commit.staged_changed";
pub const COMMIT_SECRETS_STAGED: &str = "commit.secrets_staged";
pub const COMMIT_EMPTY_MESSAGE: &str = "commit.empty_message";
pub const COMMIT_MESSAGE_INVALID: &str = "commit.message_invalid";
pub const COMMIT_MESSAGE_TOO_LONG: &str = "commit.message_too_long";
pub const COMMIT_IDENTITY_MISSING: &str = "commit.identity_missing";
pub const COMMIT_FAILED: &str = "commit.failed";
pub const STAGE_BAD_REQUEST: &str = "stage.bad_request";
pub const STAGE_UNKNOWN_PATH: &str = "stage.unknown_path";
pub const STAGE_FAILED: &str = "stage.failed";
pub const DISCARD_BAD_REQUEST: &str = "discard.bad_request";
pub const DISCARD_TURN_RUNNING: &str = "discard.turn_running";
pub const DISCARD_UNKNOWN_PATH: &str = "discard.unknown_path";
pub const DISCARD_NOT_DISCARDABLE: &str = "discard.not_discardable";
pub const DISCARD_FAILED: &str = "discard.failed";
pub const PUSH_BAD_REQUEST: &str = "push.bad_request";
pub const PUSH_WORKSPACE_UNTRUSTED: &str = "push.workspace_untrusted";
pub const PUSH_DETACHED_HEAD: &str = "push.detached_head";
pub const PUSH_NO_UPSTREAM: &str = "push.no_upstream";
pub const PUSH_NOTHING_TO_PUSH: &str = "push.nothing_to_push";
pub const PUSH_PROTOCOL_NOT_ALLOWED: &str = "push.protocol_not_allowed";
pub const PUSH_PLAN_CHANGED: &str = "push.plan_changed";
pub const PUSH_REJECTED: &str = "push.rejected";
pub const PUSH_AUTH_REQUIRED: &str = "push.auth_required";
pub const PUSH_FAILED: &str = "push.failed";
pub const PUSH_GIT_FAILED: &str = "push.git_failed";
pub const GIT_HISTORY_FAILED: &str = "git.history_failed";
pub const GIT_REPOS_FAILED: &str = "git.repos_failed";
pub const BRANCH_BAD_REQUEST: &str = "branch.bad_request";
pub const BRANCH_TURN_RUNNING: &str = "branch.turn_running";
pub const BRANCH_NO_REPOSITORY: &str = "branch.no_repository";
pub const BRANCH_BAD_NAME: &str = "branch.bad_name";
pub const BRANCH_UNKNOWN: &str = "branch.unknown";
pub const BRANCH_LOCAL_CHANGES: &str = "branch.local_changes";
pub const BRANCH_IN_USE: &str = "branch.in_use";
pub const BRANCH_SWITCH_FAILED: &str = "branch.switch_failed";
/// The three arms of `POST /branch/at` (Go `refuseBranchAt`, branch_at.go:39-48).
/// The running turn and the unreachable point are both 409 and stay tellable
/// apart; what the producer could not name at all is the family's failure.
pub const CONVERSATION_BRANCH_TURN_RUNNING: &str = "conversation_branch.turn_running";
pub const CONVERSATION_BRANCH_UNAVAILABLE: &str = "conversation_branch.unavailable";
pub const CONVERSATION_BRANCH_FAILED: &str = "conversation_branch.failed";
pub const PROJECT_GRANTS_UNAVAILABLE: &str = "project_grants.unavailable";
/// The legacy data folder a request named is absent, is not a directory, or
/// cannot be listed; nothing was read from it.
pub const IMPORT_SOURCE_UNREADABLE: &str = "session.import_source_unreadable";
/// The destination already holds the conversation the import was carrying.
pub const IMPORT_EXISTS: &str = "session.import_exists";
/// A native session archive that is not one, or is a version this build does
/// not read (composition_archive.go:88-93).
pub const ARCHIVE_INVALID: &str = "session.archive_invalid";
pub const ARCHIVE_UNSUPPORTED: &str = "session.archive_unsupported";
pub const ARCHIVE_TOO_LARGE: &str = "session.archive_too_large";

/// Codes this slice's routes and gates answer with; each is contract-stable
/// like the block above.
pub const BAD_CONTENT_TYPE: &str = "request.bad_content_type";
pub const METHOD_NOT_ALLOWED: &str = "request.method_not_allowed";
pub const AUTH_LAUNCH_TOKEN_REQUIRED: &str = "auth.launch_token_required";
pub const HOST_REJECTED: &str = "serve.host_rejected";
pub const LOOPBACK_HOST_REJECTED: &str = "loopback.host_rejected";
pub const LOOPBACK_ORIGIN_REJECTED: &str = "loopback.origin_rejected";
pub const LOOPBACK_UNAUTHORIZED: &str = "loopback.unauthorized";
pub const LOOPBACK_MISCONFIGURED: &str = "loopback.misconfigured";
pub const NO_RUNTIME_OPEN: &str = "hub.no_runtime_open";
pub const SHELL_UNAVAILABLE: &str = "shell.unavailable_over_http";
pub const PAGE_NOT_BUILT: &str = "page.not_built";
pub const STREAM_UNSUPPORTED: &str = "stream.unsupported";
/// `POST /asks/{id}/answer` for an ask id no open question carries (ask.go
/// `answerAsk`, Go `NotFound`). A late or misdirected answer needs this name to
/// retry against a fresh snapshot.
pub const ASK_NOT_FOUND: &str = "ask.not_found";
/// The answer's epoch no longer matches the broker's (ask.go `answerAsk`, Go
/// `StatusConflict`): the kernel restarted between the snapshot and the answer.
pub const ASK_STALE_EPOCH: &str = "ask.stale_epoch";
/// The operation that asked has ended, so the question closed under the caller
/// (ask.go `answerAsk`, Go `StatusConflict`).
pub const ASK_CANCELLED: &str = "ask.cancelled";
/// The question already settled, and an answer is not revisable (ask.go
/// `answerAsk`, Go `StatusConflict`).
pub const ASK_ALREADY_RESOLVED: &str = "ask.already_resolved";
/// `GET /history/search` with nothing to look for (history_search.go:46). Go
/// trims the query first, so whitespace-only is the same refusal.
pub const HISTORY_QUERY_REQUIRED: &str = "history.query_required";
/// The projection could not answer, which covers a hub that holds no
/// projection at all (history_search.go:52, and Go's nil process catalog).
pub const HISTORY_SEARCH_FAILED: &str = "history.search_failed";

/// A machine-settings family that belongs to a running session, answered while
/// no local runtime is open (hub_settings.go `machineSettings`).
pub const LOCAL_RUNTIME_REQUIRED: &str = "settings.local_runtime_required";
/// A model reference no configured provider/model matches (settings.go
/// `setDefaultModel`).
pub const SETTINGS_UNKNOWN_MODEL: &str = "settings.unknown_model";
/// No writable user config resolved in this profile, so a config write had no
/// target at all. Go has no such arm; this build's path roots can be empty.
pub const CONFIG_UNAVAILABLE: &str = "settings.config_unavailable";
/// The machine-settings families' own write failure (`settings.save_failed`);
/// the per-feature families spell their own code instead.
pub const SETTINGS_SAVE_FAILED: &str = "settings.save_failed";
/// A preset name that is not one of the canonical Agent role settings
/// (settings.go `preset`).
pub const SETTINGS_UNKNOWN_PRESET: &str = "settings.unknown_preset";
/// The current provider cannot be resolved from the session's model ref
/// (`effort_switch.go switchEffort`).
pub const EFFORT_NO_PROVIDER: &str = "effort.no_provider";
/// The provider declares no reasoning-effort levels (`effort_switch.go`).
pub const EFFORT_NOT_CONFIGURABLE: &str = "effort.not_configurable";
/// The level is not one the provider's ladder carries (`effort_switch.go`);
/// params {provider, level, levels}.
pub const EFFORT_UNSUPPORTED_LEVEL: &str = "effort.unsupported_level";
/// The network pane's own rejection (`serve/network.go:29-31`): a proxy that
/// will not compose. The shell already phrases it (`i18n/kernel.ts:642`).
pub const NETWORK_REJECTED: &str = "network.rejected";
/// The pinned-currency pane's three arms (display_currency_settings.go:29-39):
/// an unparseable mode, a runtime that no longer owns a live controller, and a
/// write the file refused. The codes are the shell's i18n keys verbatim.
pub const DISPLAY_CURRENCY_INVALID: &str = "display_currency.invalid";
pub const DISPLAY_CURRENCY_RUNTIME_CHANGED: &str = "display_currency.runtime_changed";
pub const DISPLAY_CURRENCY_SAVE_FAILED: &str = "display_currency.save_failed";
/// The idle-archiving pane's two arms (`auto_archive_settings.go:47-53`): the
/// period the section refuses is the user's value, so it is not a save failure.
pub const AUTO_ARCHIVE_OUT_OF_RANGE: &str = "auto_archive.out_of_range";
pub const AUTO_ARCHIVE_SAVE_FAILED: &str = "auto_archive.save_failed";
/// The persona pane's two arms (`persona_settings.go:43-48`): an oversized
/// persona is the user's value (400); a write failure speaks the shared
/// `internal.failed`, as Go's save arm does.
pub const PERSONA_TOO_LARGE: &str = "persona.too_large";
/// The ask-timeout pane's two arms (`ask_timeout_settings.go:32-35`).
pub const ASK_TIMEOUT_OUT_OF_RANGE: &str = "ask_timeout.out_of_range";
pub const ASK_TIMEOUT_SAVE_FAILED: &str = "ask_timeout.save_failed";
/// The session-reference pane's two arms (`session_ref_settings.go:32-35`).
pub const SESSION_REF_OUT_OF_RANGE: &str = "session_ref.out_of_range";
pub const SESSION_REF_SAVE_FAILED: &str = "session_ref.save_failed";
/// The progress-watch pane's two arms (`progress_watch_settings.go:33-36`).
pub const PROGRESS_WATCH_OUT_OF_RANGE: &str = "progress_watch.out_of_range";
pub const PROGRESS_WATCH_SAVE_FAILED: &str = "progress_watch.save_failed";
/// The feedback-notices toggle has no range to be out of; only the disk can
/// fail (`feedback_level_notice.go:26`).
pub const FEEDBACK_LEVEL_NOTICES_SAVE_FAILED: &str = "feedback_level_notices.save_failed";
/// The tool-boundary panes' arms (tool_settings.go:19, :31, :37, :41): the
/// grant site, a body without the choice, a tool a host feature needs, and a
/// write the file refused.
pub const TOOLS_EDITING_DISABLED: &str = "tools.editing_disabled";
pub const TOOLS_NO_CHOICE: &str = "tools.no_choice";
pub const TOOLS_HOST_REQUIRED: &str = "tools.host_required";
pub const TOOLS_SAVE_FAILED: &str = "tools.save_failed";
/// The config-file pane's arms (config_file.go:19, :30, :36): the grant site
/// on both verbs, and a repair no rewrite can offer.
pub const CONFIG_EDITING_DISABLED: &str = "config.editing_disabled";
pub const CONFIG_NOT_REPAIRABLE: &str = "config.not_repairable";
/// The activation store could not be reached at all (Go `writeCatalogError`'s
/// `config.ErrActivationUnavailable` arm, catalog.go:181).
pub const ACTIVATION_UNAVAILABLE: &str = "activation.unavailable";

/// The tray pane's refusal (`tray.go:171-174`): a save the desktop config
/// refused.
pub const TRAY_REJECTED: &str = "tray.rejected";
/// The notifications pane's refusal (`notifications.go:107-109`): a write the
/// file refused. Go has no bounded read here; the bounded read's own refusal is
/// the shared `request.bad_body`.
pub const NOTIFICATIONS_REJECTED: &str = "notifications.rejected";
/// The host folder picker's two answers (`hub_picker.go:27-33`): this OS has no
/// dialog at all, and a dialog that produced no folder because the helper
/// failed. A dismissal is neither — it answers an empty path with a 200.
pub const PICKER_UNSUPPORTED: &str = "picker.unsupported";
pub const PICKER_FAILED: &str = "picker.failed";
/// The trace-export pane's arms (`observability.go:44-55`): the grant site, the
/// four endpoint/header judgements the config layer names, and a write the file
/// refused.
pub const OBSERVABILITY_EDITING_DISABLED: &str = "observability.editing_disabled";
pub const OBSERVABILITY_ENDPOINT_INVALID: &str = "observability.endpoint_invalid";
pub const OBSERVABILITY_ENDPOINT_CREDENTIALS: &str = "observability.endpoint_credentials";
pub const OBSERVABILITY_HEADER_INVALID: &str = "observability.header_invalid";
pub const OBSERVABILITY_HEADER_ENV_INVALID: &str = "observability.header_env_invalid";
pub const OBSERVABILITY_SAVE_FAILED: &str = "observability.save_failed";
/// The mods pane's arms (`mods.go:14-16`, `:44-50`): the grant site, a budget
/// outside 0..55000, and a switch no runner can turn on yet.
pub const MODS_EDITING_DISABLED: &str = "mods.editing_disabled";
pub const MODS_INVALID_BUDGET: &str = "mods.invalid_budget";
pub const MODS_WITHHELD: &str = "mods.withheld";
/// The write behind `[mods]` is the one the peer settings share
/// (`mods.go:55` names `codePeerSettings`), so a failed mods write speaks it.
pub const PEER_SETTINGS_UNWRITABLE: &str = "peer.settings_unwritable";
/// The settings pane's own arms (`peers.go:45`, and `refusePeer`'s two
/// `peer_settings.go:105-123` judgements at `peers.go:155-158`): the grant site,
/// a released project that is not a folder path, a ceiling below zero.
pub const PEER_EDITING_DISABLED: &str = "peer.editing_disabled";
pub const PEER_INVALID_PROJECT: &str = "peer.invalid_project";
pub const PEER_INVALID_CEILING: &str = "peer.invalid_ceiling";
/// The web-access pane's arms (`web_access_settings.go:26-38`): the grant site,
/// a backend no chain can name, an address no search can be sent to, and a
/// write the file refused.
pub const WEB_ACCESS_EDITING_DISABLED: &str = "web_access.editing_disabled";
pub const WEB_ACCESS_UNKNOWN_BACKEND: &str = "web_access.unknown_backend";
pub const WEB_ACCESS_BAD_SEARXNG_URL: &str = "web_access.bad_searxng_url";
pub const WEB_ACCESS_SAVE_FAILED: &str = "web_access.save_failed";

/// The config-import family's own identities (`reasonix_config::import`). The
/// kernel's prose for a failed entry is never carried: it is an I/O sentence
/// from a file that may hold keys.
pub const CONFIG_IMPORT_SOURCE_UNREADABLE: &str = "config.import_source_unreadable";
pub const CONFIG_IMPORT_DESTINATION_UNAVAILABLE: &str = "config.import_destination_unavailable";
pub const CONFIG_IMPORT_CREDENTIAL_STORE: &str = "config.import_credential_store";
pub const CONFIG_IMPORT_FAILED: &str = "config.import_failed";

/// Codes the device gate and the window-only split answer with
/// (device_gate.go:23-28, reach.go:13). `device.host_only` rides a 404: a
/// frontend already reads that as a kernel with no window.
pub const DEVICE_HOST_ONLY: &str = "device.host_only";
pub const DEVICE_HOST_REJECTED: &str = "device.host_rejected";
pub const DEVICE_ORIGIN_REJECTED: &str = "device.origin_rejected";
pub const DEVICE_UNAUTHORIZED: &str = "device.unauthorized";
pub const DEVICE_PAIRING_INVALID: &str = "device.pairing_invalid";
pub const DEVICE_MISCONFIGURED: &str = "device.misconfigured";
pub const DEVICE_NOT_A_DEVICE: &str = "device.not_a_device";

/// A source was saved but an open conversation on the placeholder could not be
/// moved onto it (Go leaveNoProvider). The save stands; the refusal names what
/// stayed behind.
pub const PROVIDER_ACTIVATION_FAILED: &str = "provider.activation_failed";

/// The host-grant refusals (providers.go:265, context_window.go:52,
/// mcp_follow.go:17, mcp_signin.go:36): the surface exists and this client was
/// never opened it. Sent with no params, as every Go grant site does.
pub const PROVIDER_EDITING_DISABLED: &str = "provider.editing_disabled";
pub const MCP_EDITING_DISABLED: &str = "mcp.editing_disabled";

/// The boundary panes' grant refusals (boundary.go:177, :212, :248,
/// plan_approval.go:17, default_mode_settings.go:17, present_files_settings.go:14):
/// each family spells its own code though all six ride `providerEdit`.
pub const BROWSER_TOOLS_EDITING_DISABLED: &str = "browser_tools.editing_disabled";
pub const PRESENT_FILES_EDITING_DISABLED: &str = "present_files.editing_disabled";
pub const SUBAGENT_CLAIMS_EDITING_DISABLED: &str = "subagent_claims.editing_disabled";
pub const WRITE_LEASE_EDITING_DISABLED: &str = "write_lease.editing_disabled";
pub const PLAN_APPROVAL_EDITING_DISABLED: &str = "plan_approval.editing_disabled";
pub const DEFAULT_MODE_EDITING_DISABLED: &str = "default_mode.editing_disabled";
/// The widening POST's grant refusal (workspace_roots.go:70); the remove
/// narrows and stays open when editing is off.
pub const WORKSPACE_ROOTS_EDITING_DISABLED: &str = "workspace_roots.editing_disabled";
/// The schedules grant refusal (schedules.go:33): pause and delete narrow and
/// stay open; creating, resuming, renewing widen unattended spending.
pub const SCHEDULE_EDITING_DISABLED: &str = "schedule.editing_disabled";
/// The interpreter pane's grant refusal (`frontend/serve/shell.go:24-25`): the gate is the
/// same `providerEdit`, but Go spells the family's own code at the handler.
pub const SHELL_EDITING_DISABLED: &str = "shell.editing_disabled";

/// The storage pane's own refusals (`storage.go:191`, `:204`): moving data is a
/// surface a host opens, and one move at a time is the journal's rule.
pub const STORAGE_MOVING_DISABLED: &str = "storage.moving_disabled";
pub const STORAGE_MOVE_RUNNING: &str = "storage.move_running";

/// A boundary write whose body said nothing (boundary.go:188, :223, :260,
/// plan_approval.go:28, default_mode_settings.go:28, present_files_settings.go:25):
/// the code carries the family, the message names the field.
pub const BROWSER_TOOLS_NO_ENABLED: &str = "browser_tools.no_enabled";
pub const PRESENT_FILES_NO_ENABLED: &str = "present_files.no_enabled";
pub const SUBAGENT_CLAIMS_NO_CHOICE: &str = "subagent_claims.no_choice";
pub const WRITE_LEASE_NO_CHOICE: &str = "write_lease.no_choice";
pub const WRITE_LEASE_BAD_WAIT: &str = "write_lease.bad_wait";
pub const PLAN_APPROVAL_NO_CHOICE: &str = "plan_approval.no_choice";
pub const DEFAULT_MODE_NO_CHOICE: &str = "default_mode.no_choice";
/// A `prefer` outside `edit_shell.go:13-29`, the only rejection this build's
/// setter has: Go folds its launcher probe into the same code, and this build
/// has no launcher probe to fold.
pub const SHELL_REJECTED: &str = "shell.rejected";

/// The user config would not take the write (boundary.go:227, :268,
/// plan_approval.go:32, default_mode_settings.go:32, present_files_settings.go:29),
/// carrying `params.detail`.
pub const BROWSER_TOOLS_SAVE_FAILED: &str = "browser_tools.save_failed";
pub const PRESENT_FILES_SAVE_FAILED: &str = "present_files.save_failed";
pub const SUBAGENT_CLAIMS_SAVE_FAILED: &str = "subagent_claims.save_failed";
pub const WRITE_LEASE_SAVE_FAILED: &str = "write_lease.save_failed";
pub const PLAN_APPROVAL_SAVE_FAILED: &str = "plan_approval.save_failed";
pub const DEFAULT_MODE_SAVE_FAILED: &str = "default_mode.save_failed";
pub const SHELL_SAVE_FAILED: &str = "shell.save_failed";

/// The three display panes' write failure (changed_files_settings.go:26,
/// fold_work_settings.go:26, turn_narration_settings.go:30). They have no
/// `no_choice` code: Go answers the shared `request.bad_body` for a missing
/// flag and an unknown level alike, so the family speaks only for the disk.
pub const CHANGED_FILES_SAVE_FAILED: &str = "changed_files.save_failed";
pub const FOLD_WORK_SAVE_FAILED: &str = "fold_work.save_failed";
pub const TURN_NARRATION_SAVE_FAILED: &str = "turn_narration.save_failed";

/// Go `rebuildFailed`'s busy arm (fail.go:183-189): the file holds the choice
/// and this build has no in-place rebuild, so a live session keeps the one it
/// was assembled with. No params, as there.
pub const RUNTIME_SAVED_WHILE_RUNNING: &str = "runtime.saved_while_running";
/// The interpreter write landed in the file and nothing rebound the tool
/// (`frontend/serve/shell.go:41-44` rebuilds in place): the same shape
/// `workspace_roots.rebuild_unavailable` carries for the same missing rebuild.
pub const SHELL_REBUILD_UNAVAILABLE: &str = "shell.rebuild_unavailable";

/// The wire log's coverage read failed (wirelog.go:82). Not "the session has
/// no frames": that answer is a claim, and a log this handler could not read
/// supports none.
pub const TRAJECTORY_UNREADABLE: &str = "trajectory.unreadable";

/// Surface history read granularity (surface_history.go `codeSurfaceReplayUnreadable`).
pub const SURFACE_REPLAY_UNREADABLE: &str = "surface.replay_unreadable";

/// Go `assignSurfaceSlot`'s cap on recorded placements (`surfaces.go:24`): the
/// map lives in a hand-edited file, so the writer bounds it.
pub const SURFACE_TOO_MANY_SLOTS: &str = "surface.too_many_slots";

/// Go `cancelToolCall` (`tool_calls.go:16-18`): the id names no running call,
/// so the card showing a stop button is told it is out of date.
pub const TOOL_CALL_NOT_RUNNING: &str = "tool_call.not_running";

/// The one code a fault this crate has no identity for is written with, by
/// `write_json` and by a queue refusal the store only reports as a failure.
pub const INTERNAL_FAILED: &str = "internal.failed";

/// Rewind commit refusal identities (control `rewindFail` + checkpoint
/// transaction errors; serve `rewind.go` `/rewind/commit`).
pub const REWIND_UNKNOWN_PLAN: &str = "rewind.unknown_plan";
pub const REWIND_REVISION_MISMATCH: &str = "rewind.revision_mismatch";
pub const REWIND_BARRIER_BUSY: &str = "rewind.barrier_busy";
pub const REWIND_ACTIVE_WRITERS: &str = "rewind.active_writers";
pub const REWIND_WORKSPACE_TOKEN_MISMATCH: &str = "rewind.workspace_token_mismatch";
pub const REWIND_FILE_CONFLICTS: &str = "rewind.file_conflicts";
pub const REWIND_PLAN_DISABLED: &str = "rewind.plan_disabled";

/// An inverse transaction is recorded and recovery has not settled it, which
/// freezes every rewind verb until it does. Distinct from `rewind.barrier_busy`,
/// which says another request holds the barrier and a retry can win.
pub const REWIND_UNDO_RECOVERY_PENDING: &str = "rewind.undo_recovery_pending";

/// The runtime holds no checkpoint store, so no plan can be previewed at all
/// (Go `PrepareRewind`'s `checkpoints unavailable`, which reaches the client as
/// a plain-text 500). The busy arm needs no new code: `busy.session_running`.
pub const REWIND_CHECKPOINTS_UNAVAILABLE: &str = "rewind.checkpoints_unavailable";

/// The pending-queue family (`serve/inbox.go` `writeInboxError`). One row per
/// condition the store names; the shell holds a sentence for each but the last
/// two, which have no Go table row and answer with this kernel's English.
pub const INBOX_EMPTY: &str = "inbox.empty";
pub const INBOX_ITEM_TOO_LARGE: &str = "inbox.item_too_large";
pub const INBOX_CAPACITY_ITEMS: &str = "inbox.capacity_items";
pub const INBOX_CAPACITY_BYTES: &str = "inbox.capacity_bytes";
pub const INBOX_NOT_FOUND: &str = "inbox.not_found";
pub const INBOX_INVALID_STATE: &str = "inbox.invalid_state";
pub const INBOX_PAUSED: &str = "inbox.paused";
pub const INBOX_CLOSED: &str = "inbox.closed";
pub const INBOX_RETRY_MAY_REPEAT: &str = "inbox.retry_may_repeat";
pub const INBOX_FOREIGN_RUN: &str = "inbox.foreign_run";
pub const INBOX_UNRECOVERED: &str = "inbox.unrecovered";
pub const INBOX_IDEMPOTENCY_CONFLICT: &str = "inbox.idempotency_conflict";
pub const INBOX_SCHEMA_READONLY: &str = "inbox.schema_readonly";
pub const INBOX_BAD_IDEMPOTENCY_KEY: &str = "inbox.bad_idempotency_key";
pub const INBOX_REFREEZE_UNAVAILABLE: &str = "inbox.refreeze_unavailable";
pub const STEER_ALREADY_APPLIED: &str = "steer.already_applied";

/// Hook settings family (hooks.go + internal/ext/hook). A rejected rule names
/// what is wrong with it; a settings file that cannot be read or parsed is not
/// overwritten.
pub const HOOKS_UNKNOWN_EVENT: &str = "hooks.unknown_event";
pub const HOOKS_EMPTY_COMMAND: &str = "hooks.empty_command";
pub const HOOKS_TIMEOUT_OUT_OF_RANGE: &str = "hooks.timeout_out_of_range";
pub const HOOKS_INVALID_MATCH: &str = "hooks.invalid_match";
pub const HOOKS_CWD_OUTSIDE: &str = "hooks.cwd_outside_workspace";
pub const HOOKS_CWD_INVALID: &str = "hooks.cwd_invalid";
pub const HOOKS_BAD_RULE: &str = "hooks.bad_rule";
pub const HOOKS_NO_PROJECT: &str = "hooks.no_project";
pub const HOOKS_READ_ONLY: &str = "hooks.read_only";
pub const HOOKS_SETTINGS_MALFORMED: &str = "hooks.settings_malformed";
pub const HOOKS_SETTINGS_UNREADABLE: &str = "hooks.settings_unreadable";
pub const HOOKS_SAVE_FAILED: &str = "hooks.save_failed";

/// Memory read granularity (fail.go `memoryReadReason`).
pub const MEMORY_DIRECTORY_UNREADABLE: &str = "memory.directory_unreadable";
pub const MEMORY_FACT_UNREADABLE: &str = "memory.fact_unreadable";

/// Skill removal family (`serve/skill_remove.go:53-66`): the pane was shown a
/// skill this build will not delete. Go's fourth arm, `skill.other_project`, has
/// no producer here because no root this runtime is not opened on resolves (see
/// the HOST-066 root lane), so nothing sends a code the kernel cannot answer.
pub const SKILL_NOT_REMOVABLE: &str = "skill.not_removable";
pub const SKILL_CHANGED: &str = "skill.changed";
pub const SKILL_REMOVE_FAILED: &str = "skill.remove_failed";

/// The skill update family (`serve/skill_update.go:13-24`): why an update of an
/// installed skill did not happen. Each is a different thing to do next, so none
/// shares a code, and the shell's kernel table has a sentence for every one
/// (`i18n/kernel.ts:798-810`). The first eight are the producer's classes; the
/// ninth is this route's body arm.
pub const SKILLS_UPDATE_BAD_NAME: &str = "skills.update_bad_name";
pub const SKILLS_UPDATE_NOT_RECORDED: &str = "skills.update_not_recorded";
pub const SKILLS_UPDATE_NOT_LOCAL: &str = "skills.update_not_local";
pub const SKILLS_UPDATE_SOURCE_MISSING: &str = "skills.update_source_missing";
pub const SKILLS_UPDATE_PLAN_STALE: &str = "skills.update_plan_stale";
pub const SKILLS_UPDATE_NEEDS_CONFIRM: &str = "skills.update_needs_confirm";
pub const SKILLS_UPDATE_TOO_LARGE: &str = "skills.update_too_large";
pub const SKILLS_UPDATE_FAILED: &str = "skills.update_failed";
pub const SKILLS_UPDATE_PLAN_REQUIRED: &str = "skills.update_plan_required";

/// Theme pack identities (themes.go): a name that cannot address a pack, a
/// pack this build cannot read, and a removal that did not happen. The two
/// unported verbs say so by name instead of answering a shape that would read
/// as a ported one.
pub const THEME_BAD_ID: &str = "theme.bad_id";
pub const THEME_UNREADABLE: &str = "theme.unreadable";
pub const THEME_REMOVE_FAILED: &str = "theme.remove_failed";
pub const THEME_IMPORT_UNPORTED: &str = "theme.import_unported";
pub const THEME_FOLDER_UNPORTED: &str = "theme.folder_unported";

/// The plugin-package family's identities (`docs/PLUGIN_PACKAGES.md` § Studio
/// HTTP routes). Each names the step that refused, so a window can tell a bad
/// source from a blocked plan; the two plan conflicts ride a 200 plan rather
/// than an envelope.
pub const PLUGIN_SOURCE_UNSUPPORTED: &str = "plugin.source_unsupported";
pub const PLUGIN_SOURCE_UNREADABLE: &str = "plugin.source_unreadable";
pub const PLUGIN_BAD_NAME: &str = "plugin.bad_name";
pub const PLUGIN_MANIFEST_MISSING: &str = "plugin.manifest_missing";
pub const PLUGIN_MANIFEST_INVALID: &str = "plugin.manifest_invalid";
pub const PLUGIN_UNSAFE_PATH: &str = "plugin.unsafe_path";
pub const PLUGIN_PACKAGE_INVALID: &str = "plugin.package_invalid";
pub const PLUGIN_PACKAGE_TOO_LARGE: &str = "plugin.package_too_large";
pub const PLUGIN_STATE_UNREADABLE: &str = "plugin.state_unreadable";
pub const PLUGIN_HOME_UNRESOLVED: &str = "plugin.home_unresolved";
pub const PLUGIN_PLAN_MISMATCH: &str = "plugin.plan_mismatch";
pub const PLUGIN_INSTALL_FAILED: &str = "plugin.install_failed";
pub const PLUGIN_REMOVE_FAILED: &str = "plugin.remove_failed";
/// Export has no zip writer in this tree and no dependency was added for one.
pub const PLUGIN_EXPORT_UNAVAILABLE: &str = "plugin.export_unavailable";
/// A plan conflict: the name is already installed.
pub const PLUGIN_NAME_EXISTS: &str = "plugin.name_exists";
/// A plan conflict: the target directory is already occupied.
pub const PLUGIN_TARGET_EXISTS: &str = "plugin.target_exists";
/// `POST /extensions/reload` while this launch still admits work
/// (`serve.go:276-281`, Go's `busyErr("busy.reload_extensions", …)`).
pub const BUSY_RELOAD_EXTENSIONS: &str = "busy.reload_extensions";

// The MCP family (mcp.go). Six verbs have a machine behind them; the rest name
// the machine this build does not have.
pub const MCP_PARSE_FAILED: &str = "mcp.parse_failed";
pub const MCP_RUNTIME_UNAVAILABLE: &str = "mcp.runtime_unavailable";
pub const MCP_RUNTIME_FAILED: &str = "mcp.runtime_failed";
pub const MCP_WRITE_FAILED: &str = "mcp.write_failed";
pub const MCP_LAUNCHER_UNAVAILABLE: &str = "mcp.launcher_unavailable";
pub const MCP_OAUTH_UNWIRED: &str = "mcp.oauth_unwired";
pub const MCP_UPGRADE_UNWIRED: &str = "mcp.upgrade_unwired";
/// The server's transport or credentials make native OAuth inapplicable (Go
/// `ErrMCPSignInIneligible`, projected at refuseMCPSignIn).
pub const MCP_SIGNIN_INELIGIBLE: &str = "mcp.signin_ineligible";
/// The browser callback never came back inside the sign-in bound (Go answers
/// `context.DeadlineExceeded` at refuseMCPSignIn).
pub const MCP_SIGNIN_TIMED_OUT: &str = "mcp.signin_timed_out";
/// Nobody has agreed to be sent to the authorization host yet; the ask names
/// the host and the browser stays shut until the answer comes back (the
/// two-phase shape of Go's blocking consent card).
pub const MCP_SIGNIN_CONSENT_REQUIRED: &str = "mcp.signin_consent_required";
/// The user refused to be sent to the authorization host (Go `refuseMCPSignIn`
/// answers `mcp.signin_declined` with a conflict).
pub const MCP_SIGNIN_DECLINED: &str = "mcp.signin_declined";
pub const MCP_NO_HELD_TOOLS: &str = "mcp.no_held_tools";
pub const MCP_DIGEST_MISMATCH: &str = "mcp.digest_mismatch";
/// The switch is persisted but the server would not start, and the durable
/// state was put back (Go `ErrMCPUnavailable`, projected at catalog.go).
pub const MCP_UNAVAILABLE: &str = "mcp.unavailable";
/// The switch is persisted and the durable state could not be put back either:
/// persisted state disagreeing with the runtime (Go `ErrSwitchNotUndone`). Read
/// before the failure it accompanies — the one outcome worth interrupting over.
pub const MCP_SWITCH_NOT_UNDONE: &str = "mcp.switch_not_undone";
pub const MCP_SCOPE_UNAVAILABLE: &str = "mcp.scope_unavailable";
pub const MCP_OVERRIDE_UNAVAILABLE: &str = "mcp.override_unavailable";
pub const MCP_ACTIVATION_FAILED: &str = "mcp.activation_failed";
pub const MCP_MANAGED_BY_PACKAGE: &str = "mcp.managed_by_package";
pub const MCP_ALREADY_CONFIGURED: &str = "mcp.already_configured";

/// The `/remotes*` family (hub.go:560-572): this kernel wires no remote
/// manager, so every verb answers the gate Go's unconfigured build answers.
pub const REMOTE_NOT_AVAILABLE: &str = "remote.not_available";

/// The `/agent-presets*` reads (`agent_presets.go:236-249`): the store's own
/// identity set, one dotted code per arm the shell already phrases.
pub const PRESET_INVALID: &str = "agent_composition.invalid";
pub const PRESET_UNAVAILABLE: &str = "agent_composition.unavailable";
pub const PRESET_LOCKED: &str = "agent_composition.locked";
pub const PRESET_WORKSPACE_BOUND: &str = "agent_composition.workspace_bound";
pub const PRESET_NOT_FOUND: &str = "agent_composition.not_found";
pub const PRESET_READ_ONLY: &str = "agent_composition.read_only";

/// The terminals family (terminals.go:15-22): the producer codes the platform
/// seam hands over, with the statuses `refuseTerminal` gives each.
pub const TERMINAL_NOT_FOUND: &str = "terminal.not_found";
pub const TERMINAL_SHELL_MISSING: &str = "terminal.shell_missing";
pub const TERMINAL_START_FAILED: &str = "terminal.start_failed";
pub const TERMINAL_UNSUPPORTED: &str = "terminal.unsupported";
pub const TERMINAL_EXITED: &str = "terminal.exited";
pub const TERMINAL_LIMIT: &str = "terminal.limit";

/// The browser family's one wire identity Go's close handler puts on the envelope
/// (`browser_close.go:27`); the engine's own code rides beside it as `cause`.
pub const BROWSER_CLOSE_FAILED: &str = "browser.close_failed";

/// The approval-boundary editor (`boundary.go:55`, `:70`, `:66`, `:105`): the
/// grant, a rule naming no registered tool, a write the caller can still fix,
/// and the remembered revoke's unnamed rule.
pub const PERMISSIONS_EDITING_DISABLED: &str = "permissions.editing_disabled";
pub const PERMISSIONS_RULE_UNKNOWN_TOOL: &str = "permissions.rule_unknown_tool";
pub const PERMISSIONS_REJECTED: &str = "permissions.rejected";
pub const PERMISSIONS_RULE_REQUIRED: &str = "permissions.rule_required";

/// The role table (`roles.go:91`, `:99`, `:115`, `:184`, `:196`): which name is
/// not a role, which reference matches nothing, which entry the user file lacks.
pub const ROLES_EDITING_DISABLED: &str = "roles.editing_disabled";
pub const ROLES_UNKNOWN: &str = "roles.unknown";
pub const ROLES_MODEL_UNKNOWN: &str = "roles.model_unknown";
pub const ROLES_OVERRIDE_NOT_IN_USER_CONFIG: &str = "roles.override_not_in_user_config";

/// The job panel's two refusals (`jobs.go:28`, `:30`): a row that ended, and a
/// row whose stop is still unwinding.
pub const JOB_NOT_RUNNING: &str = "job.not_running";
pub const JOB_STOP_IN_PROGRESS: &str = "job.stop_in_progress";

/// The running-work family's refusals (`processes.go:36`, `subagents.go:96-106`):
/// one read that could not be answered, and the two answers an ownership check
/// gives a reference — nobody holds it, or somebody else does.
pub const PROCESS_READ_FAILED: &str = "process.read_failed";
pub const SUBAGENT_NOT_FOUND: &str = "subagent.not_found";
pub const SUBAGENT_NOT_OWNED: &str = "subagent.not_owned";
pub const SUBAGENT_READ_FAILED: &str = "subagent.read_failed";

/// The market browse pair (`market.go:186-215`): the registry being down, answering
/// unusably, refusing the installable-only filter, naming no such package, and being
/// handed a slug that is not one are five different next steps.
pub const MARKET_UNREACHABLE: &str = "market.unreachable";
pub const MARKET_BAD_RESPONSE: &str = "market.bad_response";
pub const MARKET_FILTER_UNSUPPORTED: &str = "market.filter_unsupported";
pub const MARKET_NOT_FOUND: &str = "market.not_found";
pub const MARKET_BAD_SLUG: &str = "market.bad_slug";

/// `decodeBody` caps bodies at 64KiB (refuse_common.go:94) with real
/// truncation semantics: the stream is read up to the cap and anything past
/// it refuses, whatever Content-Length claimed.
pub const BODY_LIMIT: usize = 64 << 10;

/// A machine-readable refusal: the kernel decides what happened, a frontend
/// decides how to say it. `error` is the English fallback for logs and for
/// clients with no wording for this code — never the translation.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reason {
    pub code: &'static str,
    pub error: String,
    #[serde(default, skip_serializing_if = "JsonMap::is_empty")]
    pub params: JsonMap<String, Value>,
}

impl Reason {
    pub fn new(code: &'static str, error: impl Into<String>) -> Self {
        Self {
            code,
            error: error.into(),
            params: JsonMap::new(),
        }
    }

    pub fn with_param(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.params.insert(key.to_owned(), value.into());
        self
    }

    /// A refusal whose frontend sentence interpolates the cause the kernel
    /// already states: one text answers as `error` for a log and as
    /// `params.detail` for a translated shell, so the two cannot drift apart.
    pub fn with_detail(code: &'static str, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self::new(code, detail.clone()).with_param("detail", detail)
    }

    /// The `config.unparsed` envelope for a save the loader refused: a
    /// `SaveError::LoadedFromUnparsed` names the file and the account but not
    /// the position, so the coordinates the loader never gave stay unwritten.
    pub fn unparsed_config(path: &str, message: &str) -> Self {
        Self::new("config.unparsed", message.to_owned()).with_param("path", path.to_owned())
    }
}

/// One error reaching the boundary (fail.go `coded` plus the writeErr fallback
/// categories). `write_err` maps the categories in Go's order.
#[derive(Debug, Clone)]
pub enum RefuseError {
    /// A refusal that carries its own status and code (Go `coded`).
    Coded { status: StatusCode, reason: Reason },
    /// A memory read failure keeps its granularity (fail.go `memoryReadReason`):
    /// a directory that could not be listed is not one unreadable fact file.
    /// `message` is the kernel's own account (Go `err.Error()`).
    MemoryRead { code: &'static str, message: String },
    /// A config file the kernel could not read keeps its code wherever it
    /// surfaces (409 `config.unparsed`, fail.go `unparsedConfigReason`).
    UnparsedConfig {
        path: String,
        line: i64,
        excerpt: String,
        repair: String,
        recovered: String,
        /// The kernel's own account of the parse failure (Go `err.Error()`),
        /// carried for the reader and never matched on.
        message: String,
    },
    /// A model misplaced between the decision and conversation jobs
    /// (409 `model.decision_only` | `model.not_decision_source`). `has` and
    /// `want` are the typed jobs; the variant stays the identity, the two
    /// labels are the diagnosis the reader needs.
    AnswersMismatch {
        has: reasonix_contract::provider::Answers,
        want: reasonix_contract::provider::Answers,
        model_ref: String,
    },
    /// Anything else: `http.Error` text with the caller's fallback status.
    Plain(String),
}

impl std::fmt::Display for RefuseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RefuseError::Coded { reason, .. } => f.write_str(&reason.error),
            RefuseError::MemoryRead { .. } | RefuseError::UnparsedConfig { .. } => {
                f.write_str("the referenced state could not be read")
            }
            RefuseError::AnswersMismatch { .. } => f.write_str("model answers mismatch"),
            RefuseError::Plain(message) => f.write_str(message),
        }
    }
}

impl RefuseError {
    /// Go `refusal`: an error that `write_err` renders as a Reason.
    pub fn refusal(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self::Coded {
            status,
            reason: Reason::new(code, message),
        }
    }
}

/// Renders the envelope exactly as Go `refuse` writes it: JSON with the
/// encoder's trailing newline, `application/json; charset=utf-8`, and
/// `nosniff` so a client never sniffs the refusal body into another type.
pub fn refuse_response(status: StatusCode, reason: &Reason) -> Response {
    let mut body = serde_json::to_vec(reason).unwrap_or_default();
    body.push(b'\n');
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    raw_response(status, headers, Bytes::from(body))
}

/// Go `http.Error`: plain text, the message plus a newline, and `nosniff` —
/// the fallback shape anything with no code keeps.
pub fn http_error(status: StatusCode, message: &str) -> Response {
    let mut body = message.to_owned().into_bytes();
    body.push(b'\n');
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    raw_response(status, headers, Bytes::from(body))
}

fn raw_response(status: StatusCode, headers: HeaderMap, body: Bytes) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

/// Go `writeErr` (fail.go:88-107): a coded refusal keeps its own status and
/// code; a memory read failure or an unparsable config keeps theirs wherever
/// they surface; anything else keeps the old `http.Error` shape with the
/// caller's fallback status.
pub fn write_err(fallback: StatusCode, err: &RefuseError) -> Response {
    match err {
        RefuseError::MemoryRead { code, message } => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(code, message.clone()),
        ),
        RefuseError::Coded { status, reason } => refuse_response(*status, reason),
        RefuseError::UnparsedConfig {
            path,
            line,
            excerpt,
            repair,
            recovered,
            message,
        } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new("config.unparsed", message.clone())
                .with_param("path", path.clone())
                .with_param("line", *line)
                .with_param("excerpt", excerpt.clone())
                .with_param("repair", repair.clone())
                .with_param("recovered", recovered.clone()),
        ),
        RefuseError::AnswersMismatch {
            has,
            want,
            model_ref,
        } => {
            let code = if *has == reasonix_contract::provider::Answers::Decision
                && *want == reasonix_contract::provider::Answers::Chat
            {
                MODEL_DECISION_ONLY
            } else {
                MODEL_NOT_DECISION
            };
            refuse_response(
                StatusCode::CONFLICT,
                &Reason::new(code, err.to_string())
                    .with_param("model", model_ref.clone())
                    .with_param("has", has.as_str())
                    .with_param("want", want.as_str()),
            )
        }
        RefuseError::Plain(message) => http_error(fallback, message),
    }
}

// The shared refusal helpers (refuse_common.go). Each is one kind of failure
// with one code, so a frontend can say most failures without a code per route.

/// Go `badBody`: the parse error itself is never shown — it names types and
/// offsets, which tells a reader nothing and a translator less.
pub fn bad_body() -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(BAD_BODY, "the request body could not be read"),
    )
}

/// Go `refuseNoRemote` (remote_book.go:406-409): the one answer of every
/// gate-first handler in the remote family, so the status is decided here and
/// never repeated at a mount.
pub fn no_remote() -> Response {
    refuse_response(
        StatusCode::NOT_IMPLEMENTED,
        &Reason::new(
            REMOTE_NOT_AVAILABLE,
            "this kernel does not open panes on other machines",
        ),
    )
}

/// Go `saveFailed` (fail.go:135-143), one path for every config-write family: a
/// source that does not parse is its own conflict — the loader refused to
/// overwrite what the user can still fix — and only a write that was attempted
/// carries the family's save code.
pub fn save_refusal(code: &'static str, error: &SaveError) -> Response {
    match error {
        SaveError::LoadedFromUnparsed { path, message } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::unparsed_config(path, message),
        ),
        // Nothing was written because nowhere was resolved; that is not the
        // disk refusing, and the code says so across every family.
        SaveError::EmptyPath => refuse_response(
            StatusCode::NOT_IMPLEMENTED,
            &Reason::new(
                CONFIG_UNAVAILABLE,
                "no writable user config resolved in this profile",
            ),
        ),
        other => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(code, other.to_string()).with_param("detail", other.to_string()),
        ),
    }
}

/// The activation store's own classes, projected from the producer's typed
/// error rather than re-derived from its sentence: a record that cannot be
/// reached is 500 `activation.unavailable`, and a file that opened and parsed
/// as nothing is the same `config.unparsed` a broken user config gets.
pub fn activation_refusal(error: &ActivationError) -> Response {
    match error {
        ActivationError::Unavailable | ActivationError::UnavailableBecause { .. } => {
            refuse_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &Reason::new(ACTIVATION_UNAVAILABLE, error.to_string()),
            )
        }
        ActivationError::Unparsed { path, line } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::unparsed_config(path, &error.to_string())
                .with_param("line", Value::from(*line)),
        ),
    }
}

/// The removal writer's classes, projected from the producer's typed error and
/// never re-derived from its sentence: a skill that is not the user's own and one
/// that moved under the listing are different answers a pane acts on differently,
/// and only the writer knows which file it tried to delete.
pub fn skill_removal(error: &reasonix_ext::skill::RemovalError) -> Response {
    use reasonix_ext::skill::RemovalError;
    match error {
        // Go passes the sentinel's own text (`err.Error()`) with no params.
        RemovalError::NotRemovable | RemovalError::Changed => {
            let code = if matches!(error, RemovalError::NotRemovable) {
                SKILL_NOT_REMOVABLE
            } else {
                SKILL_CHANGED
            };
            refuse_response(StatusCode::CONFLICT, &Reason::new(code, error.to_string()))
        }
        RemovalError::NotFound { name } => not_found("skill", name),
        // Go sends `err.Error()` for both the message and `params.detail`, and its
        // own text names the path that failed, so the shell can say what went.
        RemovalError::Io { .. } => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::with_detail(SKILL_REMOVE_FAILED, error.to_string()),
        ),
    }
}

/// The updater's classes, projected from the producer's typed error and never
/// re-derived from its sentence (skill_update.go:68-86). Go answers each with
/// `err.Error()` and no params; a failure is the one arm whose sentence names the
/// path it could not move, so it goes out under `params.detail` like the removal
/// writer's does.
pub fn skill_update(error: &reasonix_ext::skillupdate::Error) -> Response {
    use reasonix_ext::skillupdate::Error;
    if let Error::Failed { .. } = error {
        return refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::with_detail(SKILLS_UPDATE_FAILED, error.to_string()),
        );
    }
    let (status, code) = match error {
        Error::BadName => (StatusCode::BAD_REQUEST, SKILLS_UPDATE_BAD_NAME),
        Error::NotRecorded => (StatusCode::NOT_FOUND, SKILLS_UPDATE_NOT_RECORDED),
        Error::NotLocal => (StatusCode::CONFLICT, SKILLS_UPDATE_NOT_LOCAL),
        Error::SourceMissing => (StatusCode::CONFLICT, SKILLS_UPDATE_SOURCE_MISSING),
        Error::Stale => (StatusCode::CONFLICT, SKILLS_UPDATE_PLAN_STALE),
        Error::NeedsConfirm => (StatusCode::CONFLICT, SKILLS_UPDATE_NEEDS_CONFIRM),
        Error::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, SKILLS_UPDATE_TOO_LARGE),
        Error::Failed { .. } => (StatusCode::INTERNAL_SERVER_ERROR, SKILLS_UPDATE_FAILED),
    };
    refuse_response(status, &Reason::new(code, error.to_string()))
}

pub fn missing_field(field: &str) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(MISSING_FIELD, format!("missing {field}")).with_param("field", field),
    )
}

/// Go `notFound`: only for things that could exist and do not. A name that is
/// merely invalid is a 400, never this.
pub fn not_found(kind: &str, name: &str) -> Response {
    refuse_response(StatusCode::NOT_FOUND, &not_found_reason(kind, name))
}

/// The same envelope as a caller that already knows its status, so a coded
/// refusal elsewhere cannot drop the `{kind}`/`{name}` the sentence needs.
pub fn not_found_reason(kind: &str, name: &str) -> Reason {
    Reason::new(NOT_FOUND, format!("no {kind} named {name}"))
        .with_param("kind", kind)
        .with_param("name", name)
}

pub fn unknown_project(root: &str) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(UNKNOWN_PROJECT, "project is not open here").with_param("root", root),
    )
}

pub fn session_in_use(detail: &str) -> Response {
    refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(SESSION_IN_USE, detail).with_param("detail", detail),
    )
}

pub fn bad_value(field: &str, allowed: &[&str]) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(
            BAD_VALUE,
            format!("{} is not one of {}", field, allowed.join(", ")),
        )
        .with_param("field", field)
        .with_param("allowed", allowed),
    )
}

pub fn session_busy() -> Response {
    refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(SESSION_BUSY, "a turn owns this session until it lands"),
    )
}

pub fn method_not_allowed() -> Response {
    refuse_response(
        StatusCode::METHOD_NOT_ALLOWED,
        &Reason::new(METHOD_NOT_ALLOWED, "that method is not accepted here"),
    )
}

pub fn bad_content_type() -> Response {
    refuse_response(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        &Reason::new(BAD_CONTENT_TYPE, "the body must be application/json"),
    )
}

/// Reads a JSON body leniently: unknown fields are ignored and trailing bytes
/// after the first value are dropped, which is what a bare Go
/// `json.NewDecoder(..).Decode(..)` does. The tree-family handlers the desktop
/// window drives were written against that decoder, so they keep it; every
/// other route uses `decode_body`, which refuses an unknown field.
#[allow(clippy::result_large_err)] // the refusal is a response, not a boxed error
pub(crate) async fn read_lenient<T: serde::de::DeserializeOwned>(
    request: axum::extract::Request,
) -> Result<T, axum::response::Response> {
    read_lenient_bounded(request, BODY_LIMIT).await
}

/// `read_lenient` with the caller's own byte cap, for a body Go bounds wider
/// than the common 64KiB (`http.MaxBytesReader` at `hub_tree.go:241`).
#[allow(clippy::result_large_err)]
pub(crate) async fn read_lenient_bounded<T: serde::de::DeserializeOwned>(
    request: axum::extract::Request,
    limit: usize,
) -> Result<T, axum::response::Response> {
    let Ok(raw) = axum::body::to_bytes(request.into_body(), limit).await else {
        return Err(bad_body());
    };
    let mut de = serde_json::Deserializer::from_slice(&raw);
    match serde_ignored::deserialize(&mut de, |_| {}).ok() {
        Some(body) => Ok(body),
        None => Err(bad_body()),
    }
}

/// Reads a JSON body under the 64KiB cap (OPT-004: the stream itself is
/// bounded, so a lying Content-Length or a chunked overrun is caught) and
/// rejects unknown fields the way Go `decodeBody`'s DisallowUnknownFields
/// does — a client sending a field this build does not have is not saying
/// what it thinks it is saying. Trailing bytes after the first value are
/// tolerated, as Go's single `Decode` tolerates them.
#[allow(clippy::result_large_err)] // the typed boundary error is shared, not boxed per call
pub async fn decode_body<T: serde::de::DeserializeOwned>(body: Body) -> Result<T, RefuseError> {
    let raw = axum::body::to_bytes(body, BODY_LIMIT)
        .await
        .map_err(|_| RefuseError::Plain("request body could not be read".to_owned()))?;
    decode_json(&raw)
}

#[allow(clippy::result_large_err)] // the typed boundary error is shared, not boxed per call
pub fn decode_json<T: serde::de::DeserializeOwned>(raw: &[u8]) -> Result<T, RefuseError> {
    let mut unknown = false;
    let mut de = serde_json::Deserializer::from_slice(raw);
    let value = serde_ignored::deserialize(&mut de, |_| unknown = true)
        .map_err(|_| RefuseError::Plain("request body did not parse".to_owned()))?;
    if unknown {
        return Err(RefuseError::Plain(
            "unknown fields in request body".to_owned(),
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    async fn body_of(response: Response) -> (StatusCode, String) {
        let status = response.status();
        let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn envelope_serializes_code_error_params_in_go_order() {
        let reason = Reason::new(NOT_FOUND, "no runtime named r9")
            .with_param("kind", "runtime")
            .with_param("name", "r9");
        let response = refuse_response(StatusCode::NOT_FOUND, &reason);
        let (status, body) = body_of(response).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.ends_with('\n'), "Go's encoder appends a newline");
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        let keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["code", "error", "params"]);
        assert_eq!(json["code"], NOT_FOUND);
        assert_eq!(json["params"]["kind"], "runtime");
        assert_eq!(json["params"]["name"], "r9");
    }

    #[tokio::test]
    async fn params_given_as_a_pair_list_reach_the_envelope() {
        // `Reason::with_param` is the only route into `params`: a set given one
        // pair at a time, of mixed value types, is the envelope the shell reads.
        let mut reason = Reason::new(BAD_VALUE, "that value is not accepted");
        for (key, value) in [
            ("field", Value::from("timeout")),
            ("min", Value::from(0)),
            ("max", Value::from(120)),
            ("required", Value::from(true)),
        ] {
            reason = reason.with_param(key, value);
        }
        let (status, body) = body_of(refuse_response(StatusCode::BAD_REQUEST, &reason)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            json["params"]
                .as_object()
                .expect("the params field is an object")
                .len(),
            4,
            "every pair given is a pair written: {json}"
        );
        assert_eq!(json["params"]["field"], "timeout");
        assert_eq!(json["params"]["min"], 0);
        assert_eq!(json["params"]["max"], 120);
        assert_eq!(json["params"]["required"], true);
    }

    #[tokio::test]
    async fn json_envelope_carries_nosniff() {
        let response = refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(BAD_VALUE, "that value is not accepted"),
        );
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::X_CONTENT_TYPE_OPTIONS),
            Some(&HeaderValue::from_static("nosniff"))
        );
    }

    #[tokio::test]
    async fn reason_without_params_omits_the_field() {
        let response = refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(SESSION_BUSY, "a turn owns this session until it lands"),
        );
        let (_, body) = body_of(response).await;
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(json.get("params").is_none());
    }

    #[tokio::test]
    async fn write_err_keeps_a_coded_refusal_status_and_code() {
        let err = RefuseError::refusal(
            StatusCode::CONFLICT,
            SWITCH_MODEL,
            "cannot switch model while a turn is running",
        );
        let (status, body) = body_of(write_err(StatusCode::INTERNAL_SERVER_ERROR, &err)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(body.contains(SWITCH_MODEL));
    }

    #[tokio::test]
    async fn write_err_falls_back_to_http_error_text() {
        let err = RefuseError::Plain("runtime open is not part of this build".to_owned());
        let response = write_err(StatusCode::INTERNAL_SERVER_ERROR, &err);
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            response.headers().get(CONTENT_TYPE),
            Some(&HeaderValue::from_static("text/plain; charset=utf-8"))
        );
        let (_, body) = body_of(response).await;
        assert_eq!(body, "runtime open is not part of this build\n");
    }

    /// The memory read boundary keeps the kernel's two identities apart and
    /// writes the 500 the caller passed, not the 409 the config cohort uses.
    #[tokio::test]
    async fn write_err_keeps_a_fact_read_and_a_directory_read_apart() {
        for (code, message) in [
            (
                "memory.directory_unreadable",
                "read memory directory /m: denied",
            ),
            ("memory.fact_unreadable", "read memory fact /m/a.md: denied"),
        ] {
            let err = RefuseError::MemoryRead {
                code,
                message: message.to_owned(),
            };
            let (status, body) = body_of(write_err(StatusCode::INTERNAL_SERVER_ERROR, &err)).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            let json: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(json["code"], code);
            assert_eq!(json["error"], message);
            assert_eq!(json["params"], serde_json::Value::Null);
        }
    }

    /// The two decision/conversation identities are selected by the typed
    /// jobs, never by matching the kernel's prose.
    #[tokio::test]
    async fn write_err_selects_the_answers_code_from_the_jobs() {
        use reasonix_contract::provider::Answers;
        let decision_only = RefuseError::AnswersMismatch {
            has: Answers::Decision,
            want: Answers::Chat,
            model_ref: "vendor/planner".to_owned(),
        };
        let (status, body) =
            body_of(write_err(StatusCode::INTERNAL_SERVER_ERROR, &decision_only)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["code"], "model.decision_only");
        assert_eq!(json["params"]["model"], "vendor/planner");
        assert_eq!(json["params"]["has"], "decision");
        assert_eq!(json["params"]["want"], "chat");

        let not_decision = RefuseError::AnswersMismatch {
            has: Answers::Chat,
            want: Answers::Decision,
            model_ref: "vendor/chat".to_owned(),
        };
        let (status, body) =
            body_of(write_err(StatusCode::INTERNAL_SERVER_ERROR, &not_decision)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["code"], "model.not_decision_source");
    }

    /// The unparsed-config refusal is a 409 with the file's coordinates and the
    /// repair the loader knows, not a bare 500.
    #[tokio::test]
    async fn write_err_unparsed_config_names_the_file_and_the_repair() {
        let err = RefuseError::UnparsedConfig {
            path: "/w/reasonix.toml".to_owned(),
            line: 7,
            excerpt: "model = [".to_owned(),
            repair: "close the array".to_owned(),
            recovered: "defaults".to_owned(),
            message: "TOML parse error at line 7".to_owned(),
        };
        let (status, body) = body_of(write_err(StatusCode::INTERNAL_SERVER_ERROR, &err)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["code"], "config.unparsed");
        assert_eq!(json["error"], "TOML parse error at line 7");
        assert_eq!(json["params"]["path"], "/w/reasonix.toml");
        assert_eq!(json["params"]["line"], 7);
        assert_eq!(json["params"]["excerpt"], "model = [");
        assert_eq!(json["params"]["repair"], "close the array");
        assert_eq!(json["params"]["recovered"], "defaults");
    }

    #[test]
    fn decode_json_rejects_unknown_fields_and_bad_json_alike() {
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct Req {
            root: String,
        }
        let ok: Req = decode_json(br#"{"root":"/w"}"#).unwrap();
        assert_eq!(ok.root, "/w");
        assert!(decode_json::<Req>(br#"{"root":"/w","extra":1}"#).is_err());
        assert!(decode_json::<Req>(b"not json").is_err());
        assert!(decode_json::<Req>(b"").is_err());
    }

    #[test]
    fn decode_json_tolerates_trailing_bytes_like_go_single_decode() {
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct Req {
            root: String,
        }
        let ok: Req = decode_json(br#"{"root":"/w"}trailing"#).unwrap();
        assert_eq!(ok.root, "/w");
    }
}
