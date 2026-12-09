//! MCP client wire protocol and lifecycle.
//!
//! Parity target: `internal/ext/plugin` (MCP contract §0-3). This slice owns
//! the JSON-RPC wire, era negotiation, tool naming, and lifecycle state;
//! subprocess and network transports arrive as a later slice.

pub mod auth_required;
pub mod cache;
pub mod cancellation;
pub mod catalog;
pub mod catalog_gate;
pub mod composition;
pub mod deferred;
pub mod elicit;
pub mod host_meta;
pub mod http;
mod http_connector;
pub mod http_headers;
pub mod http_transport;
pub mod install;
pub mod launcher_lock;
pub mod lazy;
pub mod lifecycle;
pub mod naming;
pub mod notifications;
pub mod oauth;
pub mod overrides;
pub mod projection;
pub mod prompts;
pub mod proxy;
pub mod reconnect;
pub mod registration_scope;
pub mod resources;
pub mod seam;
pub mod security;
pub mod session;
pub mod sse;
pub mod startup;
pub mod status;
pub mod stdio;
pub mod stdio_resolve;
pub mod tasks;
pub mod toolpin;
pub mod toolresult;
pub mod types;
pub mod version;
pub mod vision;
pub mod wire;

pub use auth_required::{AuthenticationRequiredError, HttpStatusError, InsufficientScopeError};
pub use cache::{
    CachedSchema, CachedTool, legacy_schema_cache_key, load_cached_schema, load_cached_schema_any,
    load_cached_schema_for_spec, save_cached_schema, schema_cache_key, slug,
};
pub use cancellation::{
    CANCEL_NOTIFY_LIMIT, CANCELLED_METHOD, CancelCause, INITIALIZE_METHOD, cancel_notifiable,
    cancel_params, cancel_reason, cancel_request,
};
pub use catalog::{
    CatalogFailure, CatalogTool, CycleDecision, MAX_LIST_PAGES, MAX_TOOL_LIST_TTL_MS,
    MIN_TOOL_LIST_TTL_MS, PageFailure, PageRead, RefreshCycle, TOOL_LIST_CHANGED_METHOD,
    TOOL_LIST_REFRESH_ATTEMPTS, ToolCatalog, TtlRefresh, build_tool_catalog, clamp_tool_list_ttl,
    next_tool_refresh_delay_ms, read_all_pages, read_tool_catalog, tool_catalog_fingerprint,
    tool_catalog_payload_json, tool_list_refresh_timeout_ms,
};
pub use catalog_gate::{
    CatalogCell, CatalogChanged, CatalogRead, CatalogReader, RefreshScheduler, RefreshWait,
    ThreadScheduler, ThreadWait, TimerStop, ToolListGate, ToolListSubscription, ToolListWatch,
};
pub use composition::{
    CompositionError, CompositionGuardSet, CompositionHook, CompositionReason, CompositionRuling,
    CompositionToolGuard, composition_process_root, composition_transport_state,
};
pub use deferred::{CancelToken, DeferredSpawns, SpawnAttempt, SpawnOutcome};
pub use elicit::{
    BOOL_NO, BOOL_YES, BadElicitation, ELICIT_ATTEMPTS, ELICIT_MAX_CHOICES, ELICIT_MAX_FIELDS,
    ELICIT_MAX_LABEL, ELICIT_MAX_MESSAGE, ELICIT_METHOD, Elicit, ElicitClaim, ElicitFailure,
    ElicitField, ElicitProp, ElicitRegistration, ElicitReply, ElicitRequest, ElicitRouter,
    ElicitStop, MAX_EXACT_INTEGER, elicit, elicit_content, elicit_url, elicitation_reply,
    format_holds, parse_elicitation, parse_elicitation_properties, valid_elicit_url,
};
pub use host_meta::{
    MAX_META_WRITABLE_ROOTS, META_CWD_KEY, META_READ_ONLY_KEY, META_WRITABLE_ROOTS_KEY,
    meta_writable_roots, with_host_context,
};
pub use http::{
    EventStream, HttpClient, HttpClientConfig, HttpError, HttpReply, SseEvent, same_origin,
};
pub use http_headers::{
    HeaderAnnotationError, ParamHeader, encode_header_value, header_scalar, modern_request_headers,
    param_headers_for_args, tool_param_headers,
};
pub use http_transport::{StreamableHttpConfig, StreamableHttpTransport};
pub use install::{
    InstallAction, InstallProbeError, InstallResult, InstallState, install_and_connect,
    install_result_for_error, ready_install_result,
};
pub use launcher_lock::{
    LauncherLocator, LauncherLock, LauncherLockError, LauncherStore, Pep508,
    PersistentLauncherStore, STATE_FILENAME, STORE_VERSION, apply_launcher_resolution,
    apply_stored_launcher_lock, digest_text, is_full_git_commit, is_network_git_remote,
    is_wildcard_version, launcher_kind_for_command, launcher_locator, launcher_lock_fingerprint,
    npm_package_name, parse_pep508, prepare_persistent_launcher, resolve_git_locator,
    resolve_launcher_locator, resolve_npm_package, resolve_pypi_package,
};
pub use lazy::{
    ExecuteOutcome, LazySpawn, Placeholder, RealTool, SpawnState, SwapDecision, ToolRegistry,
    execute_outcome, lazy_toolset, reconcile_live_safety, swap_decision,
};

pub use lifecycle::{
    DEFAULT_CALL_TIMEOUT_MS, DEFAULT_START_CONCURRENCY, DEFAULT_START_TIMEOUT_MS, Host,
    LifecycleError, McpProcessMode, Removal, START_PHASES, Spec, StartPhase, StartPlan,
    StartPlanEntry, StartPolicy, StartupFailure, TransportKind, build_start_plan,
    canonical_mcp_runtime_transport, check_deferred_generation, effective_concurrency,
    new_startup_failure, parse_transport_type, spawn_key,
};
pub use naming::{
    MAX_MODEL_TOOL_NAME, NamingError, bounded_tool_name, mcp_connect_permission_name, mcp_roots,
    mcp_roots_from_absolute, model_tool_name, normalize_name, short_name_hash, tool_name,
    tool_prefix, validate_mcp_tool_names,
};
pub use notifications::{
    NotificationHandler, SharedRouter, Subscription, watches_tool_list_changes,
};
pub use oauth::{
    AuthorizationRequest, BearerChallenge, OAuthError, OAuthState, OAuthUrl,
    ProtectedResourceMetadata, TokenResponse,
};
pub use overrides::{
    CODEGRAPH_DAEMON_IDLE_TIMEOUT_DEFAULT_MS, CODEGRAPH_DAEMON_IDLE_TIMEOUT_ENV, CodegraphSlot,
    CodegraphSlotError, MAX_CODEGRAPH_INSTANCES, acquire_codegraph_slot, apply_known_overrides,
};
pub use projection::{ProjectedSpec, SecretField, SecretRisk, literal_secret_risks, project_spec};
pub use prompts::{
    Prompt, PromptArg, flatten_prompt_messages, list_prompts, positional_arguments, prompt_command,
    prompt_get_params,
};
pub use proxy::{HostedClient, ProxyError, ServerHost, ServerProxy};
pub use reconnect::{CLOSE_WAIT_BUDGET_MS, DEFAULT_DIAL_BUDGET_MS, ReconnectingTransport};
pub use registration_scope::{
    ClientRegistry, HostClientRef, RecordState, RegistrationScope, RegistrationScopeAborted,
};
pub use resources::{
    DEFAULT_RESOURCE_READ_BYTES, RESOURCE_READ_TOOL_DESCRIPTION, RESOURCE_READ_TOOL_NAME,
    RESOURCE_READ_TOOL_READ_ONLY, Resource, ResourceGate, ResourceRead, ResourceReadTool,
    ResourceRefusal, TemplateCheck, declares_resources, flatten_resource_contents,
    list_resource_templates, read_declared_resource, resource_read_schema, resource_read_tool,
    template_admits, uri_matches_template,
};
pub use seam::{Dialer, OwnedTransport, Transport, TransportError};
pub use security::{
    CachedToolSafety, IDENTITY_URL_REDACTED, IdentityError, LiveTarget, ProjectLaunchIdentity,
    SafetyDrift, build_project_launch_identity, canonical_path, credential_url_query_key,
    file_sha256, identity_transport, launch_identity_digest, launch_identity_payload_json,
    legacy_normalize_identity_url, mcp_state_dir, normalize_identity_url,
    normalize_launch_identity, project_launch_identity_digest, reconcile_cached_tool_safety,
    safety_drift_message, workspace_fingerprint,
};
pub use session::{
    CODE_SESSION_EXPIRED, FreshSessionProbe, ProbeRecovery, ProgressSink, ProgressTransport,
    ProtocolVersioned, RedialGate, Session, SessionError, SessionExpiredProbe, TaskFollow,
    declares_tool_list_changed, format_timeout, raw_tool_name, resolve_call_timeout,
};
pub use sse::{LegacySseConfig, LegacySseTransport, SSE_REPLY_QUEUE_BOUND};
pub use startup::{
    DEFAULT_BACKGROUND_STARTUP_TIMEOUT_MS, DEFAULT_STARTUP_WAIT_BUDGET_MS, format_elapsed,
    startup_failure, startup_timeout_ms, startup_wait_budget_ms,
};
pub use status::{
    Failure, LaunchApprovalError, NullStatusSink, ServerSnapshot, ServerStatus, StatusLedger,
    StatusSink, ToolInfo, launch_declaration_changed, requires_launch_approval,
    summarize_failure_error,
};
pub use tasks::{
    DEFAULT_TASK_POLL, ERR_MCP_TASK_CANCELLED, ERR_MCP_TASK_FAILED, ERR_MCP_TASK_GONE,
    ERR_MCP_TASK_UNKNOWN_STATUS, ERR_MCP_TASK_UNSUPPORTED, FollowOutcome, MAX_CONCURRENT_TASKS,
    MAX_TASK_POLL, MAX_TASK_POLL_ERRORS, MIN_TASK_POLL, McpTask, SlotPermit, TASK_CANCEL_GRACE,
    TASK_JOB_CEILING, TaskJobRun, TaskJobStarter, TaskSlots, TaskStatus, clamp_task_poll,
    classify_task_status, follow_outcome,
};
pub use toolpin::{
    AcceptError, HeldClass, HeldTool, PinJudgment, ToolPins, accept_held_tools, held_digest,
    judge_tool_pins, mcp_tool_digest, tool_pins_follow, tool_pins_path,
};
pub use toolresult::{
    ImageJudge, MAX_TOOL_RESULT_IMAGE_BYTES, MAX_TOOL_RESULT_IMAGES, ParsedToolResult,
    ReportedError, ToolResultError, parse_tool_result, parse_tool_result_default,
};
pub use types::{ContentBlock, McpRoot, McpTool, ToolCallResult};
pub use version::{
    CODE_HEADER_MISMATCH, CODE_MISSING_CLIENT_CAPABILITY, CODE_UNSUPPORTED_PROTOCOL_VERSION,
    DISCOVER_METHOD, ERA_CODES, Era, EraPlan, MAX_INPUT_REQUESTS, MAX_INPUT_ROUNDS,
    MAX_REQUEST_STATE_SZ, META_CLIENT_CAPABILITIES, META_CLIENT_INFO, META_PROTOCOL_VERSION,
    MODERN_PROBE_WAIT_MS, MODERN_PROTOCOL_VERSION, MODERN_VERSIONS, OLDEST_PROTOCOL_VERSION,
    PROTOCOL_VERSION, ProbeReply, SUPPORTED_PROTOCOL_VERSIONS, TASKS_EXTENSION, VersionError,
    check_input_bounds, classify_probe_result, client_capabilities, client_meta, connect_era,
    discover_result, initialize_params, negotiated_version, pick_era, with_meta,
};
pub use vision::ProductionImageJudge;
pub use wire::{
    InboundMessage, RpcError, RpcRequest, RpcResponse, ServerReply, ServerResult,
    decode_inbound_message, decode_rpc_response, format_mcp_progress, is_notification_id,
    progress_token_key, rpc_error_from_response, server_request_reply,
};
