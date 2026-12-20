---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-06
---

# Config Contract — Frozen Inventory (M1)

> Area: TOML configuration schema, defaults, resolution order, scopes, paths,
> credentials.
>
> Reference: `reference/DeepSeek-Reasonix-studio` (Go). All file citations below are
> relative to `reference/DeepSeek-Reasonix-studio/internal/contract/config/` unless
> prefixed `docs/` or absolute.
>
> Status: frozen from source on 2026-11-15. Rust crate target: `reasonix-config`
> (`reasonix-contract` layer per ADR-0001).
>
> Behavior oracle priority (docs/kernel-rs/AGENTS.md §11.3): actual run >
> reference tests/golden > source+docs > this file.
>
> Scope note: render helper files carrying exact per-section template wording are
> deliberately deferred to the renderer implementation slice; §14 records the scope
> matrix, which is the frozen contract here. The deferred files:
>
> render_ui.go, render_cli.go, render_agent.go, render_desktop.go, render_delegation.go,
> render_devices.go, render_memory.go, render_notifications.go,
> render_permission_flags.go, render_perseveration.go, render_plugin.go,
> render_providers.go, render_remote.go, render_setting.go, render_shell.go,
> render_skills_project.go, render_tools_switches.go, network_dns_render.go.

## 0. Resolution order (config.go:1-4 package doc + reasonix.example.toml:2)

flag > project config (`./reasonix.toml`, falling back to `.reasonix/reasonix.toml`) > user `config.toml` (OS user-config dir, i.e. Reasonix home) > built-in defaults. Secrets never stored in config files; providers name env vars via `api_key_env`, key values live in Reasonix home `.env`.

## 1. Top-level Config struct (config.go:21-88)

| TOML key | Go field | Type | Notes |
|---|---|---|---|
| config_version | ConfigVersion | int | |
| default_model | DefaultModel | string | provider name (→ its default model) or "provider/model" |
| language | Language | string | ui/model language tag; empty = auto-detect from $LANG / $REASONIX_LANG |
| credentials_store | CredentialsStore | string | |
| ui | UI | UIConfig | ui_config.go:5 |
| cli | CLI | CLIConfig | cli.go:7; user/global only |
| desktop | Desktop | DesktopConfig | desktop_config.go:90 |
| billing | Billing | BillingConfig | billing.go:14 |
| telemetry | Telemetry | TelemetryConfig | user-global: project ignored (a repo cannot opt a user into reporting) |
| notifications | Notifications | NotificationsConfig | |
| progress_watch | ProgressWatch | ProgressWatchConfig | progress_watch.go:12 |
| auto_archive | AutoArchive | AutoArchiveConfig | auto_archive.go:13 |
| agent | Agent | AgentConfig | see §4 |
| providers | Providers | []ProviderEntry | provider_entry.go:28 |
| tools | Tools | ToolsConfig | see §4 |
| permissions | Permissions | PermissionsConfig | see §4 |
| sandbox | Sandbox | SandboxConfig | see §4 |
| network | Network | NetworkConfig | see §4 |
| environment | Environment | EnvironmentConfig | environment_config.go:4 |
| plugins | Plugins | []PluginEntry | plugin_entry.go:10 |
| skills | Skills | SkillsConfig | |
| memory | Memory | MemoryConfig | memory_config.go:10 |
| statusline | Statusline | StatuslineConfig | user/global only: LoadForRoot discards project value |
| lsp | LSP | LSPConfig | lsp.go:14 |
| browser | Browser | BrowserConfig | browser.go:12 |
| bot | Bot | map[string]any | opaque; see passthrough.go |
| serve | Serve | ServeConfig | see §4 |
| attachments | Attachments | AttachmentsConfig | attachment_config.go:10 |
| secrets | Secrets | SecretsConfig | user-global: project ignored |
| remote | Remote | RemoteConfig | remote.go:16 |
| auto_submit | AutoSubmit | bool | user/global only: a repo cannot set it |
| peers | Peers | PeersConfig | peers_config.go:11 |
| observability | Observability | ObservabilityConfig | user/global only |
| mods | Mods | ModsConfig | mods_config.go:11 |
| storage | Storage | map[string]string | relocates movable roots, keyed by RootID; user/global only |

Internal (unserialized): roots, loadWarnings (corrupt files recovered in memory via LKG or defaults; never rewrite the original file), projectScope, provider source tracking, explicitProjectSkillKeys / explicitProjectProviderNames (transient edit metadata).

## 2. Built-in defaults — Default() (config.go:1311-1364)

- DefaultModel: "deepseek-flash"; ConfigVersion: freshConfigVersion; CredentialsStore: CredentialsStoreAuto.
- UI{Theme: "auto", ShowTurnUsage: true, ShowChangedFiles: true}; Desktop{ConversationWidth: "standard"}; Billing{} zero.
- Tools{PresentFiles: true}; Secrets{ProtectCredentialFiles: true} (set explicitly: absent [secrets] still protects).
- Notifications{Enabled: false, TurnDone: true, ApprovalRequest: true, AskRequest: true, FeedbackReply: true, DiskLow: true}.
- Agent{SystemPrompt: DefaultSystemPrompt, MaxSteps: 0, PlannerMaxSteps: 0, AutoPlan: "off", CompactRatio: 0.90, MaxSubagentDepth: 8, MaxProviderRetries: 10, MaxSubagentConcurrency: 0, MaxParallelWriters: 0, SubagentClaims: "optimistic", WriteLease: "optimistic", PlanApproval: "ask", DefaultMode: "normal"}.
- Permissions{Mode: "ask"} (no TTY → ask resolves to allow in run; TUI prompts before writers).
- Sandbox{Network: true, HostAuthorities: ["ssh_agent"]} (macOS/Linux jail bash by default; Windows forces bash off).
- LSP{Enabled: true}; Network{ProxyMode: auto}; Providers: deepSeekDefaultProviders().
- DefaultSystemPrompt (config.go:1307-1309) verbatim: "You are Reasonix, a coding agent.\nUse the available tools when they help you complete the user's request.\nKeep changes focused and responses concise."

## 3. Normalization matrices (config.go)

- UITheme (295-304): dark|light|→auto (default auto).
- normalizeThemeStyle (345-352): graphite|aurora|slate|carbon|nocturne|amber|ember|midnight|sandstone|porcelain|linen|glacier kept lowercase; else "".
- UIShortcutLayout (315-322): desktop|dual|dual-axis|dual_axis→desktop; else classic.
- UICursorShape (327-336): block|underline; default bar (slim default avoids covering CJK).
- UICommandMode (341-343): only "vi" enables vi command mode.
- NormalizeLanguage (603-614): ""|auto|detect|default→auto; zh|cn|chinese|中文→zh; en|english→en; else auto.
- NormalizeReasoningLanguage (627-638): adds follow|conversation|model|model-default|model_default|provider→auto; zh family→zh; en family→en; else auto.
- DesktopLanguage (366-375): en|zh else "" (auto from browser/OS locale; deliberately not top-level language).
- DesktopCurrency (380-392): CNY|RMB|CNH→CNY; USD→USD; else "".
- DesktopTheme (396-407): auto|light|dark; default auto. DesktopTerminalTheme (418-427): dark|light; default auto.
- DesktopCloseBehavior (432-437): falls back to legacy ui.close_behavior when desktop.close_behavior empty; normalizeCloseBehavior (354-361): quit|exit→quit; else background.
- DesktopDisplayMode (446-455): standard; compact|minimal→compact; else standard.
- DesktopConversationWidth (459-467): full|full-all|custom kept; else standard.
- NormalizeToolApprovalMode (471-480): auto→auto; yolo|full|full-access|bypass→yolo; else ask.
- DesktopStatusBarStyle (484-493): icon|text; default text.
- defaultDesktopStatusBarItems (495-512): [model, workspace, git_branch, cache, cache_avg, session_tokens, turn_tokens, turn_tps, turn_output_tokens, turn_cache_tokens, turn_cost, session_turns, context, compact, cost, balance]; normalize (537-552): explicit non-empty lists preserve order, drop unknown/dupes; empty → default set.
- DesktopCheckUpdates (556-561): nil→true. DesktopTelemetry (642-647): nil→true. DesktopMetrics (651-656): nil→true.
- NormalizeCLIUpdateChannel (565-567) and NormalizeDesktopUpdateChannel (580-582): always return "stable" (input ignored).
- CLITelemetryMode (172-184): on→on; off→off; else auto. CLITelemetryConfigured (159-169): auto|on|off (trimmed, lowercased).

## 4. Structs extracted from config.go (full field lists)

- TelemetryConfig (152-154): cli_metrics string — auto|on|off; empty = consent not requested.
- SecretsConfig (235-250): filter_subprocess_env bool (default off: breaks gh/git/npm token workflows), protect_sensitive_files bool (default off), protect_credential_files bool (default on). User-global.
- NotificationsConfig (262-275): enabled, turn_done, approval_request, ask_request, feedback_reply, disk_low bool; sound bool (chime); phone PhoneNotificationsConfig{enabled, approval, input, error} (281-286).
- StatuslineConfig (662-664): command string. Runs at startup + after each turn; first stdout line replaces status row; JSON (model, context tokens, cwd) on stdin.
- ServeConfig (666-692): auth_mode ("none" per code comment default | "token" | "password"), token, password_hash (bcrypt), behind_proxy bool, share_port int (0 = free port), remember_paired_devices bool. User-global like all [serve].
- NetworkConfig (694-711): proxy_mode ("auto" default | "env" | "custom" | "off"), proxy_url (custom override, e.g. socks5://…), no_proxy, proxy NetworkProxyConfig{type http|https|socks5|socks5h, server, port int, username, password (dollar-brace VAR expansion)} (715-721); embeds NetworkResolverConfig (network_dns_config.go — TODO read).
- directProxyHosts (749-769): providers with no_proxy=true add their base_url host to direct hosts, but ONLY for auto/env proxy mode; custom mode routes everything (issue #3635).
- SkillsConfig (785-792): paths, excluded_paths, disabled_skills, disable_implicit_invocation, suppress_warnings bool, max_depth int. SkillMaxDepth (820-835): 0→default 3, <1→1, >5→5. DisabledSkillNames (839-856): trim, IsValidSkillName filter, NFC normalize, dedupe by SkillNameKey, preserve first spelling.
- SandboxConfig (879-912):
  - workspace_root (empty = cwd).
  - allow_write [].
  - forbid_read [] (dollar-brace VAR and VAR-default expansion; "~" NOT expanded).
  - bash ("enforce"|"off"; empty = platform default).
  - windows_integrity bool (user file only).
  - network bool (default true).
  - host_authorities [] (default [ssh_agent]; user-global).
  - allow_devices [] (user-global).
  - allowed_domains [] (repo may set only where user has not).
  - denied_domains [] (repo's added to user's).
  - egress_unlisted ("allow" stops unlisted-host question; user file only).
- BashModeForGOOS (1001-1018): windows → enforce iff windows_integrity else off; other GOOS: enforce|off|""→enforce, default→enforce. BashModeUnderOverride (1024-1029): override enforce on Windows honored only with windows_integrity.
- AgentConfig (1036-1145):
  - system_prompt.
  - system_prompt_file.
  - max_steps (deprecated, normalized to 0).
  - planner_max_steps (deprecated).
  - temperature float64.
  - planner_model.
  - title_model.
  - role_efforts map.
  - guardian_model.
  - guardian_temperature.
  - recovery_model.
  - recovery_temperature (accepted, ignored).
  - subagent_model.
  - subagent_models map.
  - vision_model.
  - web_search_model.
  - triage_model.
  - screen_external_content bool.
  - advisor_model.
  - best_of_n bool.
  - worktree_isolation bool.
  - code_mode bool.
  - decision_model.
  - subagent_effort.
  - subagent_efforts map.
  - max_subagent_depth (default 8; 0 removes stop; user file only).
  - max_side_sessions (0 default; user only).
  - max_queued_inputs (0; user only).
  - max_provider_retries (default 10; 0 = until cancelled; user only).
  - goal_token_budget (off unless set).
  - max_subagent_concurrency (0 = no limit; user only).
  - max_parallel_writers (0 = no limit; user only).
  - subagent_claims ("optimistic"|"strict"; user only).
  - write_lease ("optimistic"|"strict"; user only).
  - plan_approval ("ask"|"auto"; user only).
  - default_mode ("normal"|"plan"; user only).
  - goal_auto_retry (0 default; user only).
  - write_lease_max_wait_minutes (0 = wait for turn; user only).
  - output_style.
  - persona PersonaConfig.
  - auto_plan (deprecated→"off"; rendering omits).
  - reasoning_language.
  - turn_narration (brief|detailed; user-level only).
  - auto_plan_classifier (deprecated, cleared).
  - compact_ratio float64.
  - keep/recent_keep/user_turn_keep_tokens/first_turn_pin_tokens (retired: read and
    ignored).
  - checkpoint_ceiling_ratio (0 selects 0.50).
  - embedded_diff_detection *bool.
  - ask_timeout_seconds AskTimeoutSetting (user file only; 0 waits).
  - plan_mode_read_only_commands [] (legacy retained).
- ToolsConfig (1148-1174):
  - enabled [] (empty = all built-in).
  - disabled [] (project can only add).
  - bash_timeout_seconds *int (default 120; 0 disables cap; negative → default).
  - mcp_startup_timeout_seconds *int (default 30; <=0 → default).
  - mcp_call_timeout_seconds *int (default 300; <=0 → default).
  - background_jobs BackgroundJobsConfig.
  - search SearchConfig.
  - shell ShellConfig.
  - system_one SystemOneConfig.
  - protect_changed_files *bool.
  - browser_tools *bool.
  - setting_tool *bool.
  - mcp_resources bool (user file only; default off).
  - present_files bool (user file only; default on).
  - WebAccessSettings embedded.
  - video_native_max_bytes int64 (user only).
  - video_url_passthrough bool (user only; default off).
  - mcp_load map[string]string ("always"|"deferred" per server).
- Defaults consts (1176-1182): defaultBashTimeoutSeconds=120, defaultMCPStartupTimeoutSeconds=30, defaultMCPCallTimeoutSeconds=300, defaultBackgroundJobStalledWarningSec=900, maxBackgroundJobStalledWarningSec=86400.
- SearchConfig (1220-1223): engine ("auto" default — ripgrep if on PATH else native scanner | "native" | "rg" require+warn+fallback), rg_path.
- PermissionsConfig (1230-1239): mode ("ask"|"allow"|"deny"; default ask; read-only tools always fall back to allow), allow [], ask [], deny [] ("ToolName" or "ToolName(glob)"; precedence deny > ask > allow > fallback), allow_dynamic_bash bool (default false), ask_on_external_origin bool (user file only).
- MCPConfigSource consts (1245-1252): ""|user_config|project_config|project_mcp_json|legacy_user_config|plugin_package (+ claude_local/claude_user in UserAuthorized). ProjectScoped: project_config|project_mcp_json. Runtime provenance only; never serialized. EnabledPlugins (1287-1304): durable enable/disable overrides in capability-activation.json take precedence over legacy auto_start; "auto start" = register cached tools, spawn on first call.

## 5. Model resolution (config.go:1381-1523)

- Provider(name): exact-name lookup. ResolveModel(ref) (1401-1417): "provider/model" → that model; provider name → its default model; bare model name → first provider that lists it; handles stand-ins, desktop provider_access retargeting, folded deepseek refs.
- ResolveModelWithFallback (1423-1450): try ref; then default_model (if different and Configured() and AnswersChat); then first provider with models+key+chat; returns "provider/model", fallback flag.
- resolveNewSessionChatModel (1465-1523): default_model resolved and Configured → use it; keyless valid default kept for recovery UI; unknown default preserved for CLI error (preserveUnknownDefault); else first chat provider (Configured preferred over keyless); keylessFallback last.
- Validate (1539-1557) errors verbatim: `unknown model %q (configured: %s)`; `provider %q: base_url is required`; `provider %q: api_key_env %q is invalid; use letters, numbers, and underscores, not a model name`; `provider %q: no stored key for %s in %s; run 'reasonix-rs setup'`.
- WriteFile (1370-1379): atomic + fsync'd write so an interrupted write can never truncate the main config (#4615, #4708); user scope resolves config read path first.

## 6. Example TOML documented schema (reasonix.example.toml, 248 lines, read fully)

Documents: user/global-only fields ([cli] entire section; auto_submit; [progress_watch]; [auto_archive]; [statusline]; tools.mcp_resources; tools.present_files); hooks NOT in TOML — settings.json (<Reasonix home>/settings.json global, <project>/.reasonix/settings.json project); [agent] sample compact_ratio=0.85; provider fields incl.

idle_timeout_seconds (default 300s, accepts 1–32767, silent pre-header wait retried once → transport can hold 2×), model_overrides, billing_currency CNY|USD, billing_mode payg|subscription_equivalent, prices per-1M {cache_hit, input, output, currency}; anthropic kind: thinking="adaptive", effort, auth_header=true for Bearer gateways; reasoning_protocol auto|deepseek|openai|none; supported_efforts/default_effort; [environment] enabled/offline/[environment.tools] map;

[tools] defaults bash_timeout_seconds=120, mcp_startup_timeout_seconds=30, mcp_call_timeout_seconds=300; [tools.background_jobs] stalled_warning_seconds=900; [sandbox] comment: "~" is not expanded in config values, use dollar-brace HOME; [skills]; [[plugins]] name/command/startup_timeout_seconds/call_timeout_seconds/tool_timeout_seconds map/disabled_tools; [serve] auth_mode token (default) | password | none, token, password_hash, behind_proxy.

## 7. Divergences / open questions (verify at implementation slice)

1. compact_ratio: Default() sets 0.90 (config.go:1339) but example TOML sample (line 62) says 0.85 "recommended default" and docs/CLI.md says default 85%. Verify what `config compact-ratio` show prints as built-in default (compactRatioSource cli.go:1656-1664: project > user > built-in).
2. [serve].auth_mode: config.go comment (668-670) says "none" (default); example TOML (line 245) and CLI web help say token is default. Likely per-command layering (web/serve resolve "" differently) — verify at serve slice.
3. docs/CLI.md's compact-ratio "TOML stores a fraction" confirmed (float64 0.85 vs CLI percent 85).

## 8. Sub-struct definitions (extracted)

### 8.1 [ui] (ui_config.go:5-17)
theme; theme_style; shortcut_layout (classic|desktop); close_behavior (legacy — prefer desktop.close_behavior); show_reasoning (Ctrl+O / /verbose: show thinking; false = collapsed); show_turn_usage; show_changed_files (Studio "N files changed" pill vs branch chip count); feedback_level_notices; fold_turn_work (Studio fold of intermediate turn work); show_receipt (end-of-turn delivery receipt card); cursor_shape (block|underline|bar; empty → bar);

commandmode (""|vi). Presentation-only; desktop appearance lives in [desktop] so desktop prefs cannot alter terminal output.

### 8.2 [cli] (cli.go:7-19) — user-global
update_channel (decoded for pre-single-channel compat; canonical renderer drops it); diff_formatter (external command argv, no shell, e.g. "delta"; empty = built-in renderer; user-global only); diff_fences (render fenced diff/patch via colourised renderer; default false; user-global only).

### 8.3 [desktop] (desktop_config.go:90-133)
provider_health_checks; language (auto|en|zh; empty/auto = browser/OS detect); currency (legacy → migrated to [billing].display_currency); theme (auto|dark|light); theme_style; theme_pack (installed pack id); welcomed (opening sequence played); max_workspaces (0 = no cap); session_ref_tokens (0 = DefaultSessionRefTokens); surface_slots (map keyed "<pluginId>:<surfaceId>"; outranks extension suggestion); terminal_theme (auto|dark|light; auto follows app theme);

external_opener; editor (command/path; empty searches installed editors); close_behavior (quit|background); tray (auto|off — with no status icon, close button quits regardless of close_behavior); display_mode (standard|compact; legacy minimal → compact); status_bar_style (icon|text); status_bar_items;

default_tool_approval_mode (ask|auto|yolo; "" follows sandbox claim and folder trust; "workspace-write" → "", "danger-full-access" → yolo via DesktopDefaultToolApprovalMode desktop_config.go:57-68); check_updates *bool (nil = enabled); update_channel (legacy: read, never written); telemetry *bool (nil = enabled); metrics *bool (nil = enabled); provider_access (desktop-only provider entries in Settings > Model > Access);

expand_thinking (deprecated alias: true maps to auto); reasoning_display_mode; conversation_width; pinned_version (release pinned by rollback); update_mode (manual (default)|notify|download; user file only); appearance.
- AppearanceConfig (desktop_config.go:190-198): width_percent (30..100; 0 = 80; retained for other width modes), zoom (0.8..1.8; 0 = 1.0), read_size (px; 0 = stylesheet), text_size (0.85..1.6; 0 = 1.0), font_ui, font_mono (CSS font-family lists), wallpaper.
- WallpaperConfig (desktop_config.go:200-233): file (name inside appearance dir, not a path); kind/title/audio/audios/audio_volumes/audio_loops/layers (WallpaperLayer{file,x,y,w,h,alpha,effects})/scene_width/scene_height/parallax/muted/volume *float64 (0..1; nil = scene default 1)/opacity/dim/focus_x/focus_y.
- Constants: ZoomMin 0.8 / ZoomMax 1.8 / ZoomStep 0.05 (desktop_config.go:137-141); TextSizeMin 0.85 / TextSizeMax 1.6 (155-158); WidthPercentMin 30 / Max 100 / Step 1 / Default 80 (170-175); EffectiveWidthPercent (177-183).
- DesktopClosesToBackground (desktop_config.go:13-20): first non-empty of desktop.close_behavior, ui.close_behavior; normalizeCloseBehavior == "background"; never set → false (hiding never assumed).
- DesktopTray (desktop_config.go:34-39): "off" (case-insensitive) → off; else auto. SetDesktopTray: ""|auto|on → auto; off|hidden → off; else error `tray %q: must be auto|off`.
- UnrecognizedDesktopToolApprovalMode (desktop_config.go:72-85): raw value that normalizes to ask but is not one of ""/ask/workspace-write/danger-full-access/read-only → loads as ask, raw returned for warning.

### 8.4 [billing] (billing.go:14-17)
display_currency (auto|CNY|USD; empty = auto). normalizeDisplayCurrency (billing.go:44-55): ""|AUTO → ""; CNY|RMB|CNH → CNY; USD → USD; else "". DisplayCurrencyPref falls back to legacy DesktopCurrency. SetDisplayCurrency syncs Desktop.Currency (legacy field kept in sync). SetDisplayCurrency error: `display currency %q: must be auto|CNY|USD`.
- Provider billing (billing.go:86-177): ProviderBillingCurrency chain = BillingCurrency → Price.Currency → Prices[].Currency (all via pricing.NormalizeCurrency); ProviderBillingMode: subscription|token_plan → subscription_equivalent, else payg; freezeProviderBillingCurrencies: never overwrites explicit BillingCurrency; deepseek without any currency → USD; MiMo "token-plan" name/preset → subscription_equivalent else payg;

  DeepSeekOfficialPricingCurrency = first deepseek provider billing currency else USD; OfficialCatalogProvider/LiveTariff/QuoteForUsage build pricing quotes (missing price/usage → Estimated quote with IncompleteReason "missing_price_or_usage").

### 8.5 [agent.persona] (persona.go:12-19)
prefix; suffix; include_runtime_context *bool (nil = true; explicit false suppresses probed environment section + offline note). Limits: 32 KiB per part, 64 KiB total (persona.go:21-26). Validate error: `persona is too large: prefix and suffix must each be at most 32 KiB` (ErrPersonaTooLarge "persona is too large"). Normalize trims and collapses an all-empty persona to zero (empty [agent.persona] table == absent). renderPersonaTable writes absent fields as absent.

### 8.6 [memory] (memory_config.go:10-23)
pinned_budget_chars (cap total pinned-body runes at write time; 0 = off); recall_limit (facts auto-recall may inject per turn; 0 → default 4); recall_max_chars (bound injection size; 0 → default 2400; equal share per hit); proactive (ask|auto|off; empty = ask; MemoryProactive normalizes, memory_config.go:26-35).

### 8.7 [lsp] (lsp.go:14-30)
enabled (default true); servers map[string]LSPServer keyed by language id. LSPServer{command, args, env, language_id, extensions, install_hint} (lsp.go:23-30). No bundled server: each resolves on PATH; missing → install hint; capability dormant until installed. Servers override/extend built-in language → server map; extensions required for languages built-ins don't cover.

### 8.8 [browser] (browser.go:12-17)
enabled *bool (1.x shared-file switch, carried through a save as read); executable (when set, the only browser used; else find Chrome, Edge or Chromium); headless. Browser profiles live in <home>/browser (BrowserProfilesDir browser.go:24-30). ToolsConfig.BrowserToolsEnabled: unset means on; browser starts only when a tool first uses it.

### 8.9 [attachments] (attachment_config.go:8-12)
max_stream_bytes *int64. DefaultAttachmentStreamBytes = 1 GiB (attachment_config.go:8). User/global only: LoadAttachmentStreamLimit reads the user file strictly — a malformed safety setting must not silently fall back to a larger limit. >= 0 = user limit; 0 disables the stream byte ceiling.

### 8.10 [environment] (environment_config.go:4-8)
enabled *bool; offline bool; tools map[string]string.

### 8.11 [remote] (remote.go:16-62) — user-global (pinned back after project merge)
import_ssh_config; hosts []RemoteHostEntry. RemoteHostEntry: name; kind ("ssh" default | "wsl"); distro; host; port (0 → 22 or ssh_config); user; identity_file (path only — key material never stored); passphrase_env; password_env (values in global .env); proxy_jump (OpenSSH syntax, comma chain); workspace (default dir); workspaces (other dirs); serve_install (auto|npm|upload|never; remote.go:65);

provider (local default | remote; WSL always remote, remote.go:145-153); use_ssh_config (layer ~/.ssh/config under unset fields); forwards []{type ("local" -L | "remote" -R), bind ("127.0.0.1:8080" or bare port → 127.0.0.1:<port>), target}; disabled (written as disabled so pre-field entries still mean enabled; zero = enabled).
- Target() (remote.go:117-129): user@host[:port] with port only when ≠ 22; wsl → wsl:<distro>.
- ValidWSLDistroName (remote.go:273-284): 1..64 ASCII letters/digits/'.'/'_'/'-', not starting with '-'.
- Validation errors verbatim (remote.go:208-263): `remote host: name is required`; `remote host %q: name must not contain spaces, '/', ':' or '@'`; `remote host %q: distro belongs to kind "wsl"`; `remote host %q: host is required`; `remote host %q: port %d out of range`; `remote host %q: kind must be "ssh" or "wsl"`; `remote host %q: serve_install must be one of auto|npm|upload|never`; `remote host %q: forward type must be "local" or "remote"`;

  `remote host %q: forward needs both bind and target`; `remote host %q: invalid forward bind %q: %w`; `remote host %q: invalid forward target %q: %w`; `remote host %q: duplicate %s forward bind %q`; `remote host %q: distro must be 1 to %d letters, digits, '.', '_' or '-', not starting with '-'`; `remote host %q: host, port, user, identity_file, passphrase_env, password_env, proxy_jump, use_ssh_config and forwards apply to ssh hosts only`.

### 8.12 [peers] (peers_config.go:11-34) — user file only
enabled (publish this session to peers; default true via defaultPeers); dispatch (model tool to hand task to another project's session; needs enabled; default true); release_projects (projects taking messages from other sessions without approval card); max_dispatch_depth (default DefaultMaxDispatchDepth=1; 0 removes ceiling); max_dispatched_sessions (default DefaultMaxDispatchedSessions=8; 0 = no ceiling);

open_nested (open_projects adds folders inside asking session's workspace without card; off default). defaultPeers (peers_config.go:36-38) = {Enabled: true, Dispatch: true, MaxDispatchDepth: 1, MaxDispatchedSessions: 8}. RESOLVED: Default() DOES set Peers: defaultPeers() and Mods: defaultMods() (config.go:1316) — every load starts from Default(), so peers defaults are always present before TOML merge;

heldScope.narrowPeers (peers_scope.go:16) restores the held user value when the project file touches [peers].
- PeersReleasedProject compares cleanProjectPath (filepath.Clean + EvalSymlinks, peers_config.go:84-90).

### 8.13 [observability.otlp] (observability_config.go:13-26) — user file only
enabled; endpoint; header_name; header_env (names env var holding header value — credential never in file); service_name. OTLPActive = enabled && endpoint non-empty. Constraints: header_env must match ^(OTEL|REASONIX_OTEL)_[A-Z0-9_]{1,64}$ or be empty (otlpHeaderEnv observability_config.go:30); header_name must match ^[A-Za-z0-9-]{1,64}$ and not be host/content-length/content-type/transfer-encoding;

ParseOTLPEndpoint: http/https URL with host, no userinfo/query/fragment/ForceQuery. Errors verbatim: `otlp endpoint must be an http or https URL with a host`; `otlp endpoint must not carry credentials, a query or a fragment`; `otlp header name is not a plain HTTP header name`; `otlp header_env must be an OTEL_* or REASONIX_OTEL_* variable`. narrowObservability restores the user value when the project file touched otlp (ignoreProject "observability.otlp").

### 8.14 [mods] (mods_config.go:11-32) — user file only
enabled (run hooks module of installed Claude Code mods; off by default); hook_budget_ms (one hook's own running time; 0 keeps Claude Code's 10 s); context_bytes (default 8192); context_blocks (default 8); messages_max (default 200); submit_per_turn (default 3; stops a mod feeding the session to itself); submit_bytes (default 8192). ModsLimits reads ceilings with max(v, 0). UpdateUserMods edits only the user file.

### 8.15 [progress_watch] (progress_watch.go:12-19) — user-global
pause (end a stalled run resumably); rounds (idle tool rounds; default DefaultProgressWatchRounds=20; max 1000); token_multiple (input backstop in context windows; default DefaultProgressWatchTokenMultiple=8; max 1000); perseveration_retries *int (unset/0 = report detected loop; >0 also cut and nudge; <0 disables guard).

ErrProgressWatchOutOfRange "progress watch setting out of range"; SetProgressWatch errors: `... : rounds must be between 1 and %d`, `... : token_multiple must be between 1 and %d`.

### 8.16 [auto_archive] (auto_archive.go:13-16) — user-global, off by default
enabled; days (default DefaultAutoArchiveDays=30; max 3650; AutoArchiveDays clamps hand-edited overshoot to 3650). ErrAutoArchiveOutOfRange "auto archive setting out of range"; error `... : days must be between 1 and %d`.

### 8.17 [[plugins]] (plugin_entry.go:10-46)
name; type ("stdio" default | "http" (streamable-http) | "sse"); command; args; env; url; headers; disabled_tools (exact raw names from tools/list); startup_timeout_seconds (0 = global default; overrides [tools].mcp_startup_timeout_seconds for initialize + tools/list); call_timeout_seconds (0 = [tools].mcp_call_timeout_seconds); tool_timeout_seconds map (server-local raw tool names, not model-visible mcp__server__tool names);

oauth_allow_missing_pkce_metadata (honoured only from a user-authorized source; PKCE S256 still sent); concurrency ("parallel" default | "serial", SPEC 3.16); auto_start *bool (nil = historical auto-connect); load ("always" | ""/"deferred"; [tools.mcp_load] entry overrides via MCPAlwaysLoad); tier (retired: loading strips it from every config file). String fields support dollar-brace VAR and VAR-default expansion so secrets come from the environment.

Fields mirror Claude Code mcpServers spec so entries can come from [[plugins]] or project-root .mcp.json.

### 8.18 [tools.shell] (shell_config.go:17-24)
prefer ("auto" default — real bash when present, else PowerShell on Windows | "bash" | "powershell"/"pwsh" force with startup warning and fall back to auto if absent); path (specific shell executable); args (launcher args, e.g. wsl.exe -d <distro> -- /bin/bash; user's alone); env (KEY=value added to every bash command env; user-global).

Load warnings (shell_config.go:29-46): project reasonix.toml setting args/env ignored ("...which is user-global; it was ignored"); empty env key; key containing '=' or NUL; value containing NUL.

### 8.19 [tools.system_one] (systemone.go:6-19)
base_url; model; api_key_env (default TYPESAFE_API_KEY via SystemOneAPIKey systemone.go:21-33); laya{local, python, model, http_base_url, http_api_key_env}.

### 8.20 [tools.background_jobs] (background_jobs_config.go:4-6)
stalled_warning_seconds *int: omitted/negative → default 900; explicit 0 disables the notice; > 86400 clamps to 86400 (one day).

### 8.21 WebAccessSettings ([tools] embedded, web_access_settings.go:14-29) — user file only
web_search_backends (ordered chain, free first; empty = model-side search); searxng_url (user's SearXNG with JSON format on); web_search_paid_allowed; web_fetch_backends ("local" free fetch from this machine, "deepseek_api" paid; empty = local alone); web_fetch_paid_allowed. Backend names: local, searxng, deepseek_api; KnownSearchBackends = [searxng, deepseek_api]; KnownFetchBackends = [local, deepseek_api]; PaidWebBackends = [deepseek_api].

ValidateSearxngURL: http(s) + host, no userinfo/query/fragment; ErrBadSearxngURL "searxng_url must be an http(s) address with a host, without credentials, query or fragment". NormalizeWebBackends: trim, allow-list, dedupe preserving order; UnknownWebBackendError "unknown web backend "X"".

### 8.22 Network resolver ([network] embedded, network_dns_config.go:12-19)
dns ([]resolvers "host" or "host:port", most useful first); doh (DNS-over-HTTPS endpoint, e.g. "https://1.1.1.1/dns-query"; takes precedence over dns). Both expand dollar-brace vars and are trimmed; empty entries dropped. normalizeNetworkResolver: DoH failing netdns.ValidateEndpoint → load warning + field cleared (falls back to dns); plain http:// DoH rejected (would send queries in the clear).

### 8.23 agent.ask_timeout_seconds (ask_timeout.go)
AskTimeoutSetting{Seconds, Invalid} with custom UnmarshalTOML: a non-integer or overflowing value decodes to Invalid (kept as string) without failing the whole file. Rule: 0 (off) or 10..86400 (Min/Max/Default consts ask_timeout.go:10-14; DefaultAskTimeoutSeconds=300 is the suggested example, stored default 0 = wait). Errors verbatim: `ask timeout out of range`; `... : %q is not a whole number of seconds (0 or 10 to 86400)`; `... : seconds must be 0 (off) or between 10 and 86400, not %d`.

### 8.24 [[providers]] (provider_entry.go:28-135)
name; display_name (UI label; Name stays identity); kind; base_url; chat_url (legacy OpenAI chat endpoint override, historical semantics); request_url (exact provider request URL from settings UI); model (single, back-compat); models; model_aliases (display only; keys are exact model ids); hide_model_prefix (drop shared prefix in drawing only); models_url (auto-fetch models on startup); default (default model when models set, else models[0]); api_key_env; preset_id;

preset_version; headers (extra HTTP headers; secrets stay in api_key_env); extra_body (extra top-level JSON body fields for OpenAI-compatible gateways); auth_header (Authorization: Bearer instead of x-api-key for Anthropic-compatible gateways); responses_mode (Responses API strategy; empty = vendor detection; DeepSeek stateless); responses_stateful *bool (legacy boolean; responses_mode wins);

balance_format (walletformat.Format; empty = host-implied which only a vendor hostname does); balance_url; context_window (0 disables compaction); max_output_tokens (0 = automatic: ordinary 16K, reasoning 32K, high/max 64K; 32768 cost control; 65536 heavy reasoning; negative omits wire limits); perseveration_retries *int (overrides [progress_watch]; nil inherits); price (legacy provider-wide fallback); prices (per-model, keys are model ids);

billing_currency (frozen list-price ISO-4217, independent of display); billing_mode (payg default | subscription_equivalent); thinking (anthropic "adaptive"); effort ("low".."max"; openai forwards as reasoning_effort); vision (model accepts image input; off default — text-only models 400 on images); vision_models (narrow image support within multi-model provider); video_models; video_protocol (nil unsaid, empty list a choice);

vision_detail (low|high + DeepSeek "original"; empty = auto; "low" caps image at ~85 tokens); web_search *bool (provider-executed web_search for Anthropic/Responses endpoints; nil = official DeepSeek default); reasoning_protocol (empty/auto = capability registry + endpoint heuristics; explicit: DeepSeek, GLM, Kimi K3, standard OpenAI); supported_efforts (/effort levels exposed; non-empty overrides built-in Kind/BaseURL default; "auto" implicit);

default_effort (used for "auto"/unset; else SupportedEfforts[0]); model_overrides map[string]ProviderModelOverride{reasoning_protocol, supported_efforts, default_effort, vision *bool, context_window, max_output_tokens} (provider_entry.go:137-149); no_proxy (reach base_url directly, never via proxy — China-only endpoints break through foreign-exit proxy, #2803); cache_ttl_minutes (0 = vendor default: DeepSeek/unknown 24h, DashScope/Anthropic 5m);

idle_timeout_seconds (stream idle watchdog; 0 = 300s default; silent pre-header wait retried once).
- Unconfigured stand-in (provider_entry.go:13-23): Kind/Name "unconfigured", Model "none", ref "unconfigured/none"; lets kernel start so the window can ask to connect; never written out.
- emptyProvidersLine (provider_entry.go:209-214): when user config lists no provider: `providers = []   # every provider removed; without this line the built-in DeepSeek providers return` — absent key reads as fresh install and brings built-in providers back.
- ModelList: models or [model] (provider_entry.go:153-161); DefaultModel: default or first (163-173).
- validateProvider errors verbatim (provider_entry.go:175-193): `provider: name is required`; `provider %q: kind is required`; `provider %q: base_url is required`; `provider %q: model is required`; `provider %q: api_key_env %q is not a valid environment variable name`; `provider %q: balance_format %q is not one of %s`; `provider %q: idle_timeout_seconds must be 0 (use the default) or between %d and %d`.
- kindError (provider_entry.go:236-244): UnconfiguredKind → `%w; run \`reasonix-rs setup\` to add one` (provider.ErrNoProvider); "" kind → `provider %q: kind is required`.

## 9. Load pipeline (load.go, 1972 lines — READ FULLY)

### 9.1 Entry points (load.go:25-71)
- Load() = LoadForRoot("."). Comment (load.go:21-24): built as defaults, then user config, then project config, then MCP servers from Claude Code's .mcp.json, then (lowest priority) the v0.x ~/.reasonix/config.json mcpServers. Provider api_key_env values resolve from Reasonix's global .env, NOT from project .env files.
- LoadForRoot(root): workspace-aware; desktop tabs use it so each project's reasonix.toml + .mcp.json resolve independently without changing process cwd, while provider keys stay rooted in Reasonix home. MAY rewrite legacy MCP tier lines on disk (mergeRuntimeTOMLFileSnapshot); callers that must not mutate config files use LoadForRootReadOnly.
- LoadUserScopeForRoot(root): takes nothing from the workspace (no reasonix.toml, no .mcp.json, no project .env, none of the folder grants); only the user's own configuration and installed packages contribute; nothing is written.
- LoadForRootReadOnly(root): like LoadForRoot but never writes config files (skips on-disk legacy MCP tier migration); for diagnostics/doctor/read-only inspection.
- Roots binding: Roots.LoadForRoot lets one process serve two homes without either seeing the other's config; Roots.defaultConfig() binds Default() to this binding's home.
- LoadBuiltinDefaultsForRoot(root) (load.go:222-232): built-in-only recovery config — Default() with Plugins=nil, Skills={}, Statusline.Command="", LSP.Enabled=false; no TOML read; provider credentials still resolve from the global credential store. Not a degraded product "mode".
- LoadForEdit(path) (load.go:601-603): defaults with the file at path decoded on top (seeds the setup wizard so a reconfigure preserves user's providers/agent settings); global .env loaded so api_key_env resolution works. On error recovers via recoveredForEdit with slog.Warn — never blocks editing.
- LoadForEditReadOnlyStrict(path) (load.go:608-610): error-returning commit-time variant; must NOT fall back to defaults when another writer leaves malformed TOML (saving that fallback would overwrite the user's recoverable file).
- LoadForEditWithoutCredentials(path) (load.go:655-657).
- ValidateFile(path) (load.go:614-631): parses one TOML in isolation — no credentials, no migrations, no writes; a missing file is valid; error text "config %s: %w". ValidateBytes(data) (635-641) same for in-memory.
- ConfigFileDefinesCompactRatio(path) (load.go:299-301): meta.IsDefined("agent", "compact_ratio").
- InspectConfigFileDeclarations(path) (load.go:558-587): per-file declarations without defaults/inheritance: ProviderNames (trimmed, deduped) + DesktopProviderAccessDeclared = meta.IsDefined("desktop", "provider_access") (distinguishes omission from intentional []).

### 9.2 loadForRoot sequence (load.go:73-215) — the contract core
1. root = resolveRoot: ""/"." → "." else filepath.Clean.
2. expansionEnv = r.loadDotEnvForRoot(root) when withProject; else r.loadCredentialStoreForScope(root, false).
3. cfg = Default() (roots-bound); cfg.setExpansionEnv(expansionEnv); cfg.CredentialsStore = r.credentialsStoreMode().
4. projectTOML = ProjectConfigPath(root). resolveConfigAccessPath(userPrimary, userConfig=true) error FAILS the load; resolveConfigAccessPath(projectTOML) (withProject only) error FAILS the load. Bad TOML never fails the load (warnings only).
5. mergeTOML = mergeFileSnapshot; migrateOnDisk swaps in mergeRuntimeTOMLFileSnapshot.
6. User config (userConfigLoadPath): mergeTOML. On decode error: NEVER rewrite the broken original — LKG recovery: fresh defaults + loadLastKnownGoodUserConfig; on LKG success warning "user config %s is invalid (%v); using %s in memory without modifying the original file" (third arg describeLastKnownGood); on LKG failure warning "user config %s is invalid (%v); using built-in defaults in memory without modifying the original file".

   On success: userDefaultModelExplicit = meta.IsDefined("default_model"); meta.IsDefined("agent", "system_prompt_file") → systemPromptFileSource = promptFileSourceUser.
7. LKG-recovered config is still trusted user configuration: if systemPromptFileSource unknown && Agent.SystemPromptFile != "" → promptFileSourceUser (load.go:133-137).
8. userDefaultModel := cfg.DefaultModel; held := holdUserScope(cfg) (project_scope.go:71) — snapshots user-scope values before project merge.
9. Project TOML (withProject): mergeProjectTOML (load_project.go:48) returns sources; on error warning "project config %s is invalid (%v); ignored for this workspace".
10. [[plugins]]: TOML decoding replaces the slice wholesale (cfg.Plugins holds only the last file's) → mergeTOMLPlugins(tomlSources) re-merges by name across ALL sources, later wins; each entry NormalizePluginCommandLine'd; Source = MCPSourceUserConfig (user path) | MCPSourceProjectConfig; DisabledTools merged via mergeDisabledToolPolicies; on error warning "plugin configuration could not be merged (%v); continuing without those entries".

    A project reasonix.toml must NOT drop the global config's MCP servers.
11. [[providers]]: mergeTOMLProviders — by providerMergeKey = TrimSpace(Name); user-global providers WIN over same-named project providers; project providers only fill names the global config does not define; shadowed project entries recorded in shadowedProjectProviders; official legacy aliases kept distinct (different default models/effort capabilities; desktop normalization canonicalizes later). On error warning "provider configuration could not be merged (%v); keeping providers already loaded".
12. desktop.provider_access: mergeTOMLProviderAccess — dedupes trimmed names in declaration order; explicit empty list = intentional removal (non-nil empty ≠ nil legacy/undeclared); undeclared user list means "allow all" → saw && !userDeclared returns nil (no narrowing). On error warning "provider access configuration could not be merged (%v)".
13. held.narrow(cfg, r, root, projectMeta) when withProject (project_scope.go:192): sandbox, permission, shell env and program grants ONLY NARROW — a project file can never widen what the user granted (heldScope semantics; details in project_scope.go, pending read).
14. .mcp.json at project root (withProject): loadMCPJSON(mcpFile) — malformed → warning "project .mcp.json is invalid (%v); MCP servers from that file are ignored"; mergeMCPJSON(append(entries, loadClaudeMCP(claudeConfigPath, root)...)). Order: project reasonix.toml wins on name collision; project .mcp.json wins over same-name user-global entry; Claude's scopes last.
15. Legacy v0.x ~/.reasonix/config.json mcpServers: merged ONLY if !r.mcpGlobalMigrationComplete() (marker exists → current config authoritative even when empty; re-reading would resurrect removed servers).
16. r.mergeInstalledPluginPackages(cfg, root); normalizePluginCommandLines(cfg); normalizeLegacyEffort(cfg) (Effort "off" → ""); cfg.ignoredLegacyStepLimits = normalizeLegacyAgentStepLimits(cfg) (MaxSteps/PlannerMaxSteps → 0); normalizeRetiredAutoPlan(cfg) (AutoPlan → "off", AutoPlanClassifier → ""); bringConfigForward(cfg) (bringforward.go).
17. If userDefaultModelExplicit → restoreUnresolvableProjectDefaultModel(cfg, userDefaultModel).
18. cfg.CredentialsStore = r.credentialsStoreMode(); cfg.setExpansionEnv(expansionEnv) again; r.resolveProviderCredentialsForRoot(root, cfg); return cfg, nil.

### 9.3 Snapshot + LKG semantics
- mergeFileSnapshot (load.go:769-813): ONE immutable read (fileencoding.ReadFileUTF8); the complete snapshot is first decoded into a disposable Config for validation, then the same bytes decoded into the live cfg — BurntSushi/toml decodes fields incrementally and can leave earlier fields mutated when a later value has the wrong type; this makes LKG fallback, project isolation, and metadata provenance transactional vs file changes.

  When providers are defined, markPersistedDeepSeekOfficialPricing runs on a third disposable decode and persistedOfficialCurrency markers are copied onto cfg providers by merge key.
- mergeRuntimeTOMLFileSnapshot (load.go:815-822): if the file exists, migrateLegacyMCPTiersFile (strips plugins.tier lines via stripTOMLKeyLines) with slog.Warn "config: legacy mcp tier migration failed" on failure, then mergeFileSnapshot.
- stripTOMLKeyLines (load.go:939-973) + advanceTOMLStringState (876-929): line-oriented retired-key stripper shared by all retired-config-key migrations; tracks TOML multiline basic/literal strings ("""/'''), single-line strings, and # comments so prose inside a system_prompt quoting a config example is never touched; conservative on malformed input (keeps lines). tomlSectionHeader recognizes [section] and [[section]].
- restoreUnresolvableProjectDefaultModel (load.go:267-282): a project reasonix.toml default_model that no configured provider serves falls back IN MEMORY to the user/global default_model (#4218: pre-v1.11 "always allow" writer pinned built-in "deepseek-flash" into ./reasonix.toml; once user [[providers]] replaced presets boot hard-failed).

  Project file untouched; a project override that resolves still wins; ignored value kept (ignoredProjectDefaultModel) for a notice. Invoked ONLY when the user config explicitly defines default_model — falling back to the built-in default would mask a broken ref when the project file is the user's only config (TestBuildUnknownModelErrorIsActionable must keep the actionable boot error).

### 9.4 Legacy normalization chain — normalizeConfigForEdit (load.go:699-719)
Order: normalizePluginCommandLines; normalizeLegacyEffort; normalizeLegacyAgentStepLimits; normalizeRetiredAutoPlan; normalizeRetiredMultiThresholdCompaction (724-734: Agent.CompactRatio <= 0 → Default().Agent.CompactRatio); normalizeLegacyMCPTiers (827-834: every Plugins[i].Tier = ""); normalizeLegacyStepFunBaseURLs (1019-1024: returns false — both stepfun.ai and stepfun.com are official, base_url is user-owned, never rewritten); migrateSystemOneToDecisionRole;

upgradeShippedPresets; normalizeLegacyMimoCustomProviders; normalizeLegacyProviderFields; normalizeDesktopOfficialProviderAccess; normalizeOfficialDeepSeekModels; migrateBillingDisplayCurrency; freezeProviderBillingCurrencies; applyOfficialDefaultPricing; backfillDeepSeekOfficialPrices; normalizeEffortConfig.
- normalizeLegacyProviderModels (997-1010): provider entry without any model gets legacyOfficialProviderModel by name (1181-1194): deepseek-flash → DeepSeekFlashModel; deepseek-pro → deepSeekProModel; mimo|xiaomi-mimo|xiaomi_mimo|mimo-api|mimo-token-plan|mimo-pro → mimoModels[0]; mimo-flash → mimoModels[1].

### 9.5 DeepSeek canonicalization (load.go:1324-1905)
- normalizeDesktopOfficialProviderAccess: in desktop.provider_access, deepseek-flash/deepseek-pro map to canonical "deepseek" (canonicalDesktopOfficialProviderName 1415-1422) when the legacy entries are canonicalizable; ensureDeepSeekOfficialProvider (1471-1516) creates the canonical "deepseek" provider if absent:

  Kind anthropic, BaseURL deepSeekAnthropicBaseURL, Models [DeepSeekFlashModel, deepSeekProModel], Default flash, VisionModels [flash], APIKeyEnv DEEPSEEK_API_KEY, BalanceURL https://api.deepseek.com/user/balance, Thinking "enabled", WebSearch true, ContextWindow 1_000_000, Prices DeepSeekOfficialPricesForCurrency, ModelOverrides flash{SupportedEfforts: [disabled,low,high,max], DefaultEffort: high}, pro{[disabled,high,max], high}.
- canCanonicalizeLegacyDeepSeekProviders (1594-1617):

  legacy deepseek-flash/deepseek-pro entries must agree on provider-wide fields (normalized projection 1639-1673: kind lowercase-trimmed, base_url trim-right "/", chat/request/models url + api_key_env + responses_mode + thinking + effort + vision_detail trimmed, balance_url empty → official) and per-model fields (legacyDeepSeekModelFieldProjection 1738-1795: context_window, max_output_tokens, price, reasoning_protocol, supported_efforts, default_effort, vision — compared only when both set).
- officialProviderFromLegacy (1542-1565): starts FROM the legacy entry so transport fields survive; overrides identity/catalog/pricing/capability. mergeLegacyDeepSeekModelConfiguration (1829-1882) folds old per-model config into canonical ModelOverrides. retargetDesktopOfficialRefs (1937-1972): rewrites refs deepseek-flash/X → deepseek/X and deepseek-pro/X → deepseek/X in DefaultModel, Agent.PlannerModel, Agent.SubagentModel, Agent.SubagentModels when "deepseek" is in the access set.
- backfillDeepSeekPro (308-353): restores deepseek-pro for configs the pre-fix setup wizard wrote without it (keyless /models probe dropped the Pro SKU); in-memory only; skipped when pro already reachable or the user curated flash.Models; infers APIKeyEnv/billing currency from the flash provider.
- backfillDeepSeekOfficialEndpointDefaults (364-372): BalanceURL empty → https://api.deepseek.com/user/balance; backfillOfficialContextWindow 1_000_000. Keyed on the endpoint already matching api.deepseek.com, never on list position (#7357, #7358).
- backfillDeepSeekAnthropicCapabilities (1109-1148): official DeepSeek anthropic endpoint → Thinking "enabled"; flash {disabled,low,high,max}/high; pro {disabled,high,max}/high.

### 9.6 Legacy MiMo (load.go:1030-1322)
- normalizeLegacyMimoProviderCatalogs: host api.xiaomimimo.com → legacyMimoAPIModels (mimoPAYGModels + mimo-v2-omni) with vision [mimo-v2.5, mimo-v2-omni]; host token-plan-cn.xiaomimimo.com → legacyMimoTokenPlanModels with vision [mimo-v2.5]. applyLegacyMimoCatalog (1054-1095): merges model lists, backfills context 1_048_576, sets NoProxy=true, fills mimoDomesticPrices, only when the entry has no curated Models.
- legacyMimoCustomProvider (1287-1322): mimo|xiaomi-mimo|xiaomi_mimo|mimo-api → openai https://api.xiaomimimo.com/v1, MIMO_API_KEY, ctx 1_048_576; mimo-token-plan → https://token-plan-cn.xiaomimimo.com/v1; mimo-flash → model mimo-v2.5 ctx 1_000_000; default (mimo-pro) → mimo-v2.5-pro. legacyMimoProviderNameForRef (1255-1277): bare refs mimo-v2.5-pro → mimo-pro, mimo-v2.5 → mimo-flash, mimo-v2-omni → mimo-api.

## 10. Project scope rules (scope files — READ FULLLY)

### 10.1 heldScope (project_scope.go:16-119) — what the user granted, held across the project merge
A project reasonix.toml arrives with a checkout, so it is UNTRUSTED INPUT: it may narrow these grants and never widen them. holdUserScope clones (decode writes into the arrays the user's decode left).

Held:

- attachments.
- sandbox.
- permissions.
- approvalMode (Desktop.DefaultToolApprovalMode).
- updateMode (chosenUpdateMode).
- autoSubmit.
- writeLease (Agent.WriteLease).
- planApproval.
- defaultMode.
- toolsDisabled.
- limits (agentLimits).
- goalAutoRetry.
- subagentClaims.
- shell (cloned Env/Args).
- rgPath.
- lsp servers map.
- browser.
- network.
- endpoints (heldEndpoints).
- layaPython.
- layaLocal.
- rememberDevices (Serve.RememberPairedDevices — a cloned repo must not make a paired
  phone stay trusted longer than the user chose).
- turnNarration (adds output tokens to every turn).
- persona.
- peers.
- observability.
- mods.
- mcpResources (Tools.MCPResources — widens what a third party can put in front of the
  model).
- presentFiles.
- webSearchBackends/searxngURL/webSearchPaid/webFetch/webFetchPaid (where the user's
  queries go + agreement to be charged).
- videoNativeMax (lowers what is sent to a vendor).
- videoURLPass (has a vendor visit an address).

### 10.2 IgnoredProjectReason (project_scope.go:121-157)
Seven reasons, each with user-facing text (ignoredProjectReasonText, project_scope.go:142-150): widens_user_setting → "a project file may only narrow this setting; set it in your user config to change it"; outside_workspace → "the path resolves outside this workspace"; user_only → "only your user config sets this"; awaiting_approval → "it runs only after you approve it; run \`reasonix trust\` in this workspace";

approval_store_unavailable → "the approval record could not be read, so it stays off"; extra_root_refused → "the granted folder now resolves somewhere that cannot take writes; grant it again if it is still wanted"; program_in_writable_location → "it names a file in this workspace or another place sandboxed commands can write; point it at an installed program".
- Config.ignoreProject(key, value, reason) appends IgnoredProjectSetting{Key, Value, Reason} AND load warning "project config sets %s = %q; ignored: %s".
- Public: Config.ExtraRoots() (vetted granted folders), Config.IgnoredProjectSettings().

### 10.3 heldScope.narrow sequence (project_scope.go:192-305)
In order: attachments user-only; narrowPromptFile; Tools.Shell.Env/Args = user's (shell env reaches every command the agent runs); warnShellEnvProblems(projectMeta); auto_submit user-only; narrowPeers; narrowObservability; narrowMods; tools.mcp_resources user-only; tools.present_files user-only; keepUserSearchBackends; tools.video_url_passthrough user-only; tools.video_native_max_bytes user-only; agent.goal_auto_retry user-only; narrowAgentLimits;

Tools.Disabled = user's disabled + project's (a project can remove tools, never take one back); agent.plan_approval / agent.default_mode / agent.write_lease / agent.subagent_claims user-only; serve.remember_paired_devices user-only; agent.turn_narration user-only; agent.persona user-only; narrowSandbox; narrowPermissions; agent.role_efforts user-only; desktop.default_tool_approval_mode user-only (NormalizeToolApprovalMode compare); desktop.update_mode user-only;

whole Network struct user-only; tools.system_one.laya.local user-only (starts a Python process on the host — project may not turn it on); applyWorkspaceGrants(r, ws); NewProjectProgramStore(r.Home()) + gatePrograms; if Tools.Shell.Path changed from user's → Tools.Shell.Args = nil (launcher args belong to the program the user chose them for); gateEndpoints.

### 10.4 narrowSandbox (project_scope.go:335-382)
- sandbox.bash: bashJails(mode) = mode != "off" (only explicit "off" runs unconfined). User jails + project doesn't → user's restored (ProjectWidensUser).
- sandbox.network: s.Network && !u.Network → false (ProjectWidensUser).
- sandbox.windows_integrity: any change → user's (edits ACLs on the user's disk).
- ForbidRead = appendMissing(u.ForbidRead, s.ForbidRead...).
- AllowWrite: starts from user's list; project entries added ONLY if they resolve inside the workspace (workspacePath) else ignored ProjectOutsideWorkspace.
- WorkspaceRoot: changed → resolved-inside-workspace kept; else ignored + user's restored.
- sandbox.egress_unlisted: user-only (a cloned repo must not hand itself the container daemon socket).
- HostAuthorities, AllowDevices, EgressUnlisted = user's. AllowedDomains = user's when non-empty (project may set one only if user has none); DeniedDomains = appendMissing(u.DeniedDomains, s.DeniedDomains...).

### 10.5 narrowPermissions (project_scope.go:384-403)
permissions.mode change → user's (normalizedMode = ToLower/TrimSpace compare). allow_dynamic_bash true → user's. Every project-added permissions.allow rule not in user's list → ignored ProjectUserOnly. ask_on_external_origin change → user's. Mode/AllowDynamicBash/Allow/AskOnExternalOrigin = user's; Ask = appendMissing(u.Ask, p.Ask...); Deny = appendMissing(u.Deny, p.Deny...).

### 10.6 Path vetting (project_scope.go:411-463)
- workspacePath(ws, path): TrimSpace(expandSandboxPath(path)); empty/ws empty/contains ${ → refused; relative → Join(ws, path); absolute kept; evalSymlinksAllowMissing; returns (resolved, pathWithinRoot(ws, resolved)). The RESOLVED form is stored so a link swapped in after the check cannot move what was approved.
- expandSandboxPath = ExpandVars(path): expands from the PROCESS environment alone — a workspace .env must not steer where writes land; a path still holding ${ is refused rather than expanded again.
- workspaceDir(root): Abs + EvalSymlinks + must be dir, else "" (an unresolvable workspace contains nothing).
- pathWithinRoot: filepath.Rel(root, path) not absolute, rel == "." or rel != ".." and not "../"-prefixed.

### 10.7 applyWorkspaceGrants (project_scope.go:309-333)
grantedToWorkspace(r.Home(), ws) (project_grants.go:134) → Permissions.Allow += grant.Allow. grant.AllowWrite entries: non-abs → Sandbox.AllowWrite; abs → VetExtraRoot: refusal → ignoreProject("workspace_roots[<code>]", entry, ProjectRootRefused) (WorkspaceRootError code, "unreadable" fallback); resolved ≠ entry → "workspace_roots[moved_to <resolved>]"; passing → projectScope.extraRoots (appendMissing).

### 10.8 narrowPromptFile (project_scope.go:493-506)
A project agent.system_prompt_file applies ONLY when the workspace is trusted: NewProjectGrantStore(r.Home()).Trust(ws) == WorkspaceTrusted. Otherwise ignored (ProjectAwaitingApproval), user's file (or none) restored, systemPromptFileSource recomputed (user if non-empty else unknown).

### 10.9 agentLimits (agent_limits_scope.go:9-37)
Seven user-only ints, any change → user's held value (ProjectUserOnly): agent.max_subagent_concurrency, agent.max_parallel_writers, agent.max_subagent_depth, agent.max_side_sessions, agent.max_queued_inputs, agent.max_provider_retries, agent.write_lease_max_wait_minutes. Rationale: lowering one is a stall, raising depth is unbounded cost.

### 10.10 narrowPeers (peers_scope.go:16-36)
All six peers fields user-only, restored wholesale: peers.enabled, peers.dispatch, peers.release_projects, peers.max_dispatch_depth, peers.max_dispatched_sessions, peers.open_nested.

### 10.11 heldEndpoints / gateEndpoints (project_providers.go:16-142)
- heldEndpoints holds: providers, defaultModel, agent (cloned SubagentModels/RoleEfforts), systemOne.
- gateEndpoints: a provider is trusted if its source is the user config OR it DeepEquals one the user already held; otherwise it becomes a ProjectProgram (kind ProjectProgramProvider, detail = "Name BaseURL RequestURL ChatURL key=APIKeyEnv") that must pass c.admit(store, ws, "providers.NAME", prog). Unapproved → heldBack + providerSources entry deleted.

  If anything is held back: in-force providers = user's held list (when no user-source provider remains) + approved ones; restoreUnresolvedModels over heldBack; then gateSystemOne. Rationale: resolving a workspace-declared provider would hand the user's stored key to whatever address the checkout wrote.
- restoreUnresolvedModels (project_providers.go:79-118): orphaned(ref) = ref non-empty, does not resolve with held-back providers removed, but resolves with them present. Refs checked (key → field): default_model, agent.planner_model, agent.title_model, agent.guardian_model, agent.recovery_model, agent.subagent_model, agent.vision_model, agent.triage_model, agent.advisor_model, agent.decision_model, agent.web_search_model, agent.subagent_models.* map entries.

  Orphaned project ref → ignored ProjectAwaitingApproval, user's choice restored (missing map key → entry deleted). A reference broken for other reasons stays as written so its own error reaches the user.
- gateSystemOne (project_providers.go:130-142): tools.system_one base_url/api_key_env/laya.http_base_url/laya.http_api_key_env user-approved (kind ProjectProgramEndpoint, name "tools.system_one") or all restored to user's.

### 10.12 decode.go (67 lines)
decodeTOMLFile → resolveConfigReadPath → ReadFileUTF8 → decodeTOMLBytes: DecodeToUTF8, toml.Decode, then isolateDecodedProviders when target is *Config. isolateDecodedProviders (decode.go:41-67): TOML array-of-tables decode is POSITIONAL — BurntSushi unifies [[providers]][i] onto whatever the destination slice already holds at index i instead of a zero value;

every load seeds from Default() which ships two official DeepSeek entries, so a user's first two [[providers]] would inherit every unset DeepSeek field (balance_url, USD price table, context_window=1000000; #7357/#7358). Fix: re-decode the same bytes onto an EMPTY providers slice so the declared list carries only what the file declares; genuinely-correct defaults are reapplied by endpoint-keyed backfill helpers, never by list position.

### 10.13 lkg.go (97 lines)
- LastKnownGoodConfigPath = <MemoryUserDir>/repair/config.toml.last-known-good. Written by repair.RecordHealthyConfig after a successful desktop boot; used ONLY as an in-memory recovery source when the live file cannot be parsed; the original user config is never overwritten by a load.
- loadLastKnownGoodUserConfig: os.ReadFile → ValidateBytes → decodeTOMLBytes; error wrapped "last-known-good: %w".
- lastKnownGoodProvenance: snapshot mtime is the record time (every write atomic); "recorded YYYY-MM-DD, <age> ago". humanizeAge: <1min "moments"; <1h N minutes; <24h N hours; else N days; plural() "1 unit"/"N units".
- describeLastKnownGood: "last-known-good snapshot (recorded ..., ... ago)" — the age belongs in the warning because a stale snapshot silently reverts every setting changed since it was taken.

### 10.14 load_project.go (59 lines)
- userGlobals (load_project.go:11-23): the tables a workspace file NEVER sets — restored over whatever the merge left: cli (CLIConfig), secrets, remote (Clone), storage map, serve (ServeConfig), desktopLanguage, currency, billingDisplay (Billing.DisplayCurrency), telemetry, statusline, progressWatch, autoArchive, commandMode (UI.CommandMode).
- mergeProjectTOML (load_project.go:48-59): holdUserGlobals → merge(cfg, path) → meta.IsDefined("agent","system_prompt_file") → systemPromptFileSource = promptFileSourceProject → globals.restore(cfg) ALWAYS (even on error) → on error return err (the file is left OUT of sources so later plugin/provider merges never trip over it); on success sources += path.

### 10.15 path_access.go (131 lines)
- resolveConfigAccessPath(path, userConfig): a pinned edit path wins; else unpinned. User config symlinks are an explicit user choice and may target any valid file; project links are repository-controlled — final target must stay within the project root, including .reasonix/reasonix.toml.
- resolveConfigAccessPathUnpinned: TrimSpace (empty → error "config path is empty"); Abs+Clean; evalSymlinksAllowMissing; on error, if plainConfigEntry (absent or a non-link, non-dir file — tolerates cloud-drive mounts like Box Drive that refuse canonicalization) return the logical path; else error "resolve %s config path %q: %w" (scope user|project). userConfig → resolved.

  Project: projectRoot = Dir(logical), except Base(projectRoot)==".reasonix" && Base(logical)==projectConfigFile → Dir(projectRoot); resolve root; if !pathWithinRoot(root, resolved) → error "project config path %q resolves outside project root %q: %q".
- evalSymlinksAllowMissing: walks up to the first existing ancestor, EvalSymlinks it, joins the missing suffix back; a BROKEN final symlink is not "missing" — EvalSymlinks errors and a write can never replace it.
- statConfigPath: resolveConfigReadPath (resolveConfigAccessPath with isUserConfigPath) → os.Stat → (resolved, exists=false, nil) on IsNotExist.

### 10.16 bringforward.go (22 lines)
bringConfigForward = one list because the edit path applies exactly the same set:

normalizeLegacyMCPTiers, normalizeLegacyStepFunBaseURLs, migrateSystemOneToDecisionRole, upgradeShippedPresets, normalizeLegacyMimoCustomProviders, normalizeLegacyProviderFields, normalizeDesktopOfficialProviderAccess, normalizeOfficialDeepSeekModels, migrateBillingDisplayCurrency, freezeProviderBillingCurrencies, applyOfficialDefaultPricing, backfillDeepSeekOfficialPrices, normalizeEffortConfig, backfillDeepSeekPro, normalizeNetworkResolver.

### 10.17 ProjectProgram approvals (project_programs.go, 351 lines)
- Approvals live in <Reasonix home>/project-programs.json (lock .project-programs.lock, version 1, filelock.Acquire 5s timeout, MarshalIndent 2-space, atomic write 0600 + trailing newline). ErrProjectProgramsUnavailable = "project program approvals unavailable". Keyed by workspaceid.PathFingerprint(root) + Kind + Name + Digest; Approve replaces the earlier digest of the same program; Revoke drops every approval for root.
- ProjectProgramKind: "hooks" | "lsp" | "rg_path" | "shell_path" | "browser" | "laya_python". ProjectProgram{Kind, Name, Detail, Declaration, Files, Digest}: Declaration is a JSON body of {Kind, Name, Decl}; Detail (empty → Name) is the one-line summary shown for approval — what a person approves is exactly what the digest covers.
- currentDigest: sha256(Declaration + for each file: NUL + path + NUL + content; unreadable file → NUL+"unreadable"). So a file that can no longer be read hashes differently from its approved self.
- workspaceFilesNamed(ws, base, words): any relative word resolves against base (link, then ".." — as the OS resolves it); absolute words kept only if they contain ".." or sit in ws / os.TempDir() / hostWritableDirs(); a missing path is still listed so creating it later changes the digest; non-regular existing files skipped. namedWords also yields --flag=value values.
- Config.admit(store, ws, key, p): store.Approved error → ignoreProject(key, p.Detail, ProjectApprovalUnavailable); not approved → ignoreProject(..., ProjectAwaitingApproval); ok → projectScope.admitted += p else pending += p. PendingProjectPrograms() lists what this load held back.
- gatePrograms (heldScope, project_programs.go:283-327): singles — tools.shell.path (shell_path), tools.search.rg_path (rg_path), browser.executable (browser), tools.system_one.laya.python (laya_python). Value == held → skip; namesWritablePath(ws, value) → ignoreProject(ProjectProgramWritable) + held restored (a binary where sandboxed commands can write could be replaced after approval); otherwise admit via newSingleProgram, not admitted → held restored.

  LSP: start from the user's held servers map; a project server DeepEqual to the user's is kept; any other project server becomes NewProjectProgram(ProjectProgramLSP, lang, detail = Command + Args joined + EnvSummary, ws, ws, srv, words) admitted on key "lsp.servers."+lang — admitted → kept in map, else dropped. c.LSP.Servers = merged map.
- Roots.ApproveWorkspacePrograms(root): LoadForRootReadOnly → PendingProjectPrograms → none → (nil, nil); else store.Approve(root, pending...) and returns them. Project hooks are approved by the hook package, not here.
- EnvSummary(env): sorted keys, " k=v" each — stable order for approval display.

### 10.18 Workspace grants (project_grants.go, 140 lines + workspace_trust.go, 41 lines)
- ProjectGrant{Allow, AllowWrite, Trust} persisted in <Reasonix home>/project-grants.json (lock .project-grants.lock, version 1, same filelock/atomic-write pattern as programs). ErrProjectGrantsUnavailable = "workspace grants unavailable". Keyed by workspaceid.PathFingerprint(root) — a grant has no digest to bind it, so it must not follow a repository identity a checkout's .git file could claim.
- ProjectGrantStore.Update(root, edit): lock, load, current := Workspaces[ws], next := edit(clone of current), validate every next.Allow rule with permrule.Parse — invalid → error 'invalid permission rule %q (want "ToolName" or "ToolName(glob)")'; store, MarshalIndent, atomic write.
- WorkspaceTrust (workspace_trust.go): "" undecided | "trusted" | "declined". Trust(root) reads it; anything but the two recorded answers reads as undecided. SetTrust validates: 'workspace trust %q: must be trusted or declined'.
- grantedToWorkspace(home, ws) (project_grants.go:134) is best-effort: unreadable record grants nothing — costs a prompt rather than an approval nobody gave.

### 10.20 Claude Code config import (claudejson.go, 99 lines)
- Claude Code writes MCP servers to three places; Reasonix reads ~/.claude.json (claudeJSONFile = ".claude.json") — NOT the default target of `claude mcp add`. Sources: MCPSourceClaudeLocal = "claude_local" (per-project map in ~/.claude.json), MCPSourceClaudeUser = "claude_user" (user-wide map).
- Roots.claudeConfigPath(): pinnedHomeDir != "" → "" (a pinned Reasonix home means a test/sandbox that must not reach the real file); CLAUDE_CONFIG_DIR env moves it; else ~/.claude.json.
- loadClaudeMCP (best-effort; strict variant loadClaudeMCPStrict): resolveConfigAccessPath(path, false) → ReadFileUTF8 (absent → nil) → JSON {mcpServers, projects}. Order: per-project servers (claudeProjectServers: keys are absolute paths in Claude's own spelling — forward slashes on Windows — compared as paths via samePath, not strings) THEN user-wide mcpServers, both via specsToEntries.

  Unreadable/malformed → nothing rather than failing the load (another tool's file; a typo must not block startup).
- loadLegacyMCP reads the v0.x (TypeScript line) ~/.reasonix/config.json (legacyConfigPath; empty when home pinned): fields mcp []string (old --mcp format), mcpServers map, mcpEnv map[name]map[string]string, mcpDisabled []string. mcpServers wins on name collision (matching v0.x); disabled names skipped; anonymous specs named "mcp-N" (anonymousMCPName, 1-based);

  parseLegacyMCPSpec format: optional "name=" prefix (regex ^([A-Za-z_][A-Za-z0-9_-]*)=(.)*)$, then "streamable+http(s)://" → type http + URL stripped of "streamable+", plain "http(s)://" → type sse, else split command line (shouldSplitPluginCommand) → Command+Args else whole body as Command. Legacy is the lowest-priority source; v2 config and .mcp.json win on collisions; stale legacy file never blocks startup.

### 10.21 .mcp.json handling (mcpjson.go, 587 lines)
- mcpJSONFile = ".mcp.json" (project root, Claude Code compatible). mcpServerSpec mirrors PluginEntry fields: type, command, args, env, url, headers, startup_timeout_seconds, call_timeout_seconds, tool_timeout_seconds, disabled_tools, auto_start (*bool), alwaysLoad (bool → Load = MCPLoadAlways).
- loadMCPJSON: absent file → (nil, nil) NOT an error; present-but-malformed → error "mcp config %s: ..." so a typo surfaces loudly. Entries sorted by name (stable connection order), Source = MCPSourceProjectMCPJSON.
- ParseMCPServersJSON(body): accepts {"mcpServers": {...}} OR a bare server map (what a user gets copying one server out of a doc); drops specs with neither command nor URL; empty result → error "no MCP server found in this JSON"; Source left unset (caller owns it).
- mergeMCPJSON (Config): .mcp.json appends servers the TOML [[plugins]] did not declare.
- On a name collision, a project-scoped incoming .mcp.json entry replaces a non-project-scoped declared entry; otherwise the declared entry keeps its place.
- Within one project, reasonix.toml remains more specific than .mcp.json.
- The union of disabled_tools is kept via mergeDisabledToolPolicies so a later source cannot re-enable a restriction.
- UpsertMCPJSONPlugin / RemoveMCPJSONPlugin: read raw JSON preserving unrelated top-level + unknown per-server fields; on write, stdio transport deletes type/url/headers and sets command/args/env; non-stdio sets type/url/headers/env and deletes command/args; int fields only written when > 0; empty maps/arrays/strings deleted; auto_start deleted when nil;

  obsolete keys deleted: trusted_read_only_tools, default_tools_approval_mode, approvals_reviewer, and per-tool "approval_mode" inside "tools" (retired Reasonix approval_mode removed while preserving other tool fields). Output MarshalIndent 2-space + trailing newline; atomic write via temp file .mcp.*.json.tmp + fileutil.ReplaceFile; dir created 0755. Error texts "mcp config %s: ..." throughout.

### 10.22 Plugin command-line normalization (mcp_command.go, 109 lines)
- NormalizePluginCommandLine: repairs the common copy/paste mistake of putting a full command line in command while args is empty. Only for stdio transport with empty Args. Command trimmed; contains whitespace → splitPluginCommandLine (shellparse.StaticFields; malformed → no split) → parts[0] executable + rest Args, but only when shouldSplitPluginCommand. Returns (entry, changed).
- shouldSplitPluginCommand: leading quote (" or ') → true; knownMCPCommandRunner(first) → true; else true only when first has NO path separator.
- knownMCPCommandRunner (case-insensitive, strips .exe/.cmd/.bat/.ps1): npx, npm, node, pnpm, yarn, bun, uvx, uv, python, python3, py, docker, deno, go, cmd, powershell, pwsh.
- preservesUnquotedWindowsPath: unquoted first word contains backslash and the line has whitespace → never split (a bare Windows path with spaces stays whole).
- normalizePluginCommandLines(Config) applies it to every plugin.

### 10.23 Write lease accessors (write_lease.go, 37 lines)
- Config.WriteLeaseOptimistic() = Agent.WriteLease EqualFold TrimSpace == "optimistic" — any other value, including a misspelt one, is the strict default (a writer that declared no extent holds the whole-workspace lease).
- SetWriteLease(optimistic bool): true → Agent.WriteLease = "optimistic", false → "strict".
- WriteLeaseMaxWait: max(Agent.WriteLeaseMaxWaitMinutes, 0) minutes; 0 (default) = wait as long as the turn lasts. SetWriteLeaseMaxWaitMinutes clamps to ≥ 0.

### 10.24 ConfigSnapshot (config_snapshot.go, 76 lines)
- ConfigSnapshot = one UNLOCKED read of a config file, shared by startup migrations. It only ever settles that there is nothing to rewrite: a migration that does rewrite takes the file's edit lock and reads again, so a stale snapshot can cost a migration until the next start, never an edit.
- SnapshotUserConfig: readConfigSnapshot(userConfigLoadPath(), ReadFileUTF8): statConfigPath → exists? → read. err/absent tracked separately; unreadable file is never settled so the locked path meets the same error it always did.
- settled(untouched func(text) bool): no err && (!exists || untouched(text)).
- of(path): this snapshot is of that path (filepath.Clean compare).
- MigrateLegacyDeepSeekProtocolUserConfigFrom(snap): settled via rewriteLegacyDeepSeekProtocol(text, "", true) no-change check → (false, nil); else editLegacyDeepSeekProtocolFile(snap.path, "", true) — the locked, re-read path.

### 10.25 Unparsed-file identity (unparsed.go, 232 lines)
- UnparsedFile{Path, Line (1-based, 0 = no position), Column, Key (parser's last key), Excerpt (offending line verbatim), Repair (that line said the other way; empty when no certain repair), Recovered}: the identity of "this config file does not parse", distinct from an ordinary rejected value — one means "fix what you typed", the other "nothing can be saved until the file is fixed".

  Error(): "config %s: line %d does not parse: %v" (line>0) / "config %s does not parse: %v". Recovered values: RecoveredSnapshot = "last-known-good", RecoveredDefaults = "defaults".
- recoveredForEdit(path, err): what a settings surface gets when the file will not parse — Default(), then for a user config path loadLastKnownGoodUserConfig (RecoveredSnapshot) else RecoveredDefaults; normalizeConfigForEdit; editLoadErr = asUnparsedFile(...). The save guard still refuses every write (the file a write would replace is one nothing read). Config.Unparsed() exposes it via errors.As.
- asUnparsedFile: only a toml.ParseError is this condition (missing file / permission error travel on unchanged). Fills position + LastKey, reads the file for Excerpt, computes Repair via repairEscapes. asUnparsedJSON: same identity for JSON stores — only *json.SyntaxError, Line = lineOfOffset(data, offset) = 1 + count of newlines before offset.
- repairEscapes: the one certain repair is a Windows path in a basic string — the refused backslash is a literal backslash. Loop ≤ maxEscapeRepairs (256): toml.Decode probe; on ParseError escapeDoubled doubles the last backslash inside the reported span (works for plain bad escapes and \x / \U which fail later at missing hex digits); no backslash in span → give up. The parser confirms the result; nothing reads the parser's message text.
- RepairUnparsedConfig(path): user config path → must hold currentUserConfigEditLockError first; readConfigText; repairEscapes must succeed ("repair config %s: this file needs an edit no rewrite can guess"); ValidateBytes(repaired) must pass; backup = resolved + ".broken-" + timestamp "20060102-150405" written with raw bytes + original perm; then writeConfigFileResolved(repaired). Returns backup path.
- readConfigText: statConfigPath → ReadFileUTF8 → text = DecodeToUTF8(raw) + raw kept for backup.

### 10.26 Retired keys (retired_keys.go, 188 lines)
- Five retired key sets, each with a text-strip function: retiredStepLimits (agent.max_steps, agent.planner_max_steps), retiredRedactToolOutput (secrets.redact_tool_output), retiredMemoryCompiler (agent.memory_compiler), retiredMultiThreshold (agent.soft_compact_ratio, tool_result_snip_ratio, compact_force_ratio, cold_resume_prune, context_editing, context_soft_limit_tokens), retiredTaskBudget (agent.task_cost_budget, task_time_budget_minutes, task_token_budget).

  All via stripTOMLKeyLines(section, keys...).
- MigrateRetiredKeysForRoot: Boot calls it immediately BEFORE LoadForRoot, so config-only/read-only commands never rewrite files and the runtime surfaces exactly one migration notice. RetiredKeyMigrations{StepLimits, RedactToolOutput, MemoryCompiler, MultiThreshold, TaskBudget} each RetiredKeyResult{Changed, Err}.
- Algorithm: paths = [userConfigLoadPath, ProjectConfigPath(root)] deduped by Clean. For each path: active = migrations whose Err == nil; none → stop. Snapshot (reuse the user ConfigSnapshot when it is of this path); settled = untouchedBy(text, active) → skip. Else migrateRetiredKeysFile: LockConfigFileEdits, statConfigPath, read once, apply every strip, dirty → AtomicWriteFile with original perm.

  A migration that fails on a file stops there and skips remaining files without holding back the others; error text "migrate %s in %s: %w".

### 10.27 Legacy import migrations (migrate.go, 771 lines)
- legacyConfig = the v0.x ~/.reasonix/config.json subset carried forward: apiKey, baseUrl, model, lang, mcp ([]string pre-mcpServers --mcp format), mcpServers, mcpEnv, mcpDisabled. Dropped on purpose: desktop tab state (frontend-owned), skills (already in the shared ~/.reasonix/skills root v1+ also scans).
- MigrationResult{From, To, KeyToEnv, Plugins, Warnings}.Notice(): "migrated your previous configuration: %s → %s" + " (%d MCP server(s))" when Plugins > 0 + "; API key saved to reasonix's credentials store" when KeyToEnv + ". The old files were left untouched." + "
  note: " per warning.
- MigrateLegacyIfNeededForRoot: pinned home → nothing.

  First migrateLegacyCredentialsIfNeededForRoot, then under LockConfigFileEdits(dest): dest exists → nothing; v1-era TOML first (migrateLegacyTOMLIfNeeded: legacyTOMLPaths = legacyUserConfigPath, legacyXDGConfigPaths + sibling reasonix.toml, Dir(dest)/reasonix.toml, home/.reasonix/reasonix.toml; mergeFile onto Default(), ConfigVersion = Default().ConfigVersion, close-behavior fallback, WriteFile; migrateSupportData when dir changed);

  then v0.x config.json (UTF-8 BOM tolerated): Language + SetDesktopLanguage; Model via ResolveModel → "provider/model" else raw; migrateLegacyBaseURL; legacyPlugins; DEEPSEEK_API_KEY → credentials store (KeyToEnv) + warning when non-deepseek base_url was applied to built-in DeepSeek providers; MkdirAll 0755; WriteFile; writeCredentialsEnv.
- migrateLegacyBaseURL (for APIKeyEnv == DEEPSEEK_API_KEY providers): official DeepSeek endpoint → Kind "anthropic" + deepSeekAnthropicBaseURL (current built-in provider is Anthropic with distinct /anthropic prefix); non-official → Kind "openai" + baseURL kept, Thinking "", WebSearch nil, SupportedEfforts nil, DefaultEffort "", ModelOverrides nil (v0.x custom gateways were OpenAI-compatible; do not apply Anthropic defaults).
- legacyPlugins: mcp list first (disabled → AutoStart = &false), then mcpServers sorted by name; mcpServers overrides the mcp list on name collision (matching v0.x); anonymous → anonymousMCPName; mcpEnv overlays spec env; normalizeTransport: http/streamable-http → "http", sse → "sse", else "" (stdio default omitted by renderer).
- MigrateMCPToUserConfigOnUpgrade (v1.9.1 backfill): one-shot marker <userSupportDir>/mcp-global-migration-v1 ("v1
"); sources = legacy TOML paths (≠ dest), project roots (ProjectConfigPath + root/.mcp.json), legacy v0.x config.json; existing global entries win on collisions; validatePlugin; entry.Source = MCPSourceUserConfig; Added > 0 → SaveTo; marker written after success.
- migrateLegacyCredentialsIfNeededForRoot: legacy credential FILES first so a healthy file import does not depend on Secret Service / D-Bus (#7507); skipStore = credentialCurrentStoreHasKey || credentialCurrentStoreClearedKey; keyring probes batched with timeout; marker <home>/state/legacy-keyring-checked/<base64 RawURL of env name> written ONLY on confirmed-absent probes (env var names are identifiers, not secrets);

  errors/timeouts left unmarked to retry next launch; missing values merged via StoreCredentialLines.
- migrateSupportData: items = sessions, projects, skills, archive, hooks.json, settings.json (settings.json carries global hooks — leaving it out silently emptied them #4652); dirs copied recursively; existing destination file never overwritten ("kept existing file %s"); every outcome a warning string.
- writeCredentialsEnv: StoreCredentialLines; fallback ~/.env 0600 ONLY when UserCredentialsPath() == "" — never a project .env.

### 10.28 Config versioning + pricing refresh (pricing.go, 421 lines)
- Versions: deepSeekPricingResetConfigVersion = 3; windowsBashSandboxDefaultConfigVersion = 4; retiredAutoPlanConfigVersion = 5; billingSplitConfigVersion = 6 = lastUpgradeConfigVersion (newest upgrade this build applies); freshConfigVersion = 12 — marks a file this build writes from nothing; the 1.x line shares the file and rewrites it whole, dropping every table it does not know, when the marker is below its own latest upgrade, 12.
- ApplyUserConfigUpgradesOnStartup(path): startup-only (desktop + CLI startup paths, NOT every Load — user edits made after the upgrade are preserved): stat → LockConfigFileEdits → re-stat → decode header Config → applyVersionedUpgrades → releaseShippedDesktopPosture → reconcileProviderKeys.
- applyVersionedUpgrades(path, from): from >= 6 → nothing. LoadForEdit; from < 3 → resetOfficialProviderPricingDefaults; windows && from < 4 → resetWindowsBashSandboxDefaultOnUpgrade (sandbox.bash "enforce" → "off"; marked even when the user was already on off so a later manual enforce choice is not treated as the old template default); from < 5 → normalizeRetiredAutoPlan; from < 6 → migrateBillingDisplayCurrency + freezeProviderBillingCurrencies; ConfigVersion = 6; SaveTo.
- applyOfficialDefaultPricing: refreshes ONLY prices still matching a known official default (current rate or a superseded one via pricing.SupersededRates) in the provider's frozen billing_currency; custom user prices and display-currency switches never rewrite list prices. isStandardDeepSeekProviderTemplate = APIKeyEnv DEEPSEEK_API_KEY + BalanceURL https://api.deepseek.com/user/balance + ContextWindow 1_000_000.
- backfillDeepSeekOfficialPrices: deepseek providers only; currency = ProviderBillingCurrency || persistedOfficialCurrency || "USD"; Price == nil → for every ModelList() entry (from the entry's list, not the table's — a retired name is priced too) fill Prices[model] when unset.
- normalizeDeepSeekPricingCurrency: CNY/RMB/CNH/¥/￥ → CNY; USD/$/US$ → USD; else "". samePricing = CacheHit/Input/Output/Currency all equal. DeepSeekOfficialPricingLanguage: CNY → "zh" else "en" (retained for older settings/template call sites).

### 10.29 Variable expansion (expand.go, 128 lines)
- varRef regex matches $_VAR and $_VAR-default (shell-style with optional ":-" fallback): \$\{([A-Za-z_][A-Za-z0-9_]*)(:-([^}]*))?\}.
- ExpandVars(s): substitutes from the PROCESS environment only. Unset variable with no default → "" (MCP / Claude Code convention) — a missing secret yields an empty header, never a literal $_TOKEN leaking onto the wire. Lookup treats empty-string values as unset (ok = v != "").
- Config.expandVars uses scopedEnvLookup(c.expansionEnv): process env first (including EMPTY values — different from ExpandVars!), then scoped map (non-empty only).
- workspaceRootVars = REASONIX_WORKSPACE_ROOT, CLAUDE_PROJECT_DIR: the host owns their value, so they outrank a process variable of the same name (a hook's child process inherits its parent session's CLAUDE_PROJECT_DIR). WorkspaceRootValue(root): absolute + cleaned, symlinks left as the workspace was opened.
- PluginEntry.ExpandedPluginForRoot(root): expands $ refs in command, url, each arg, each env value, each header value, with workspaceEnvLookup = workspace root vars override, then process env, then entry.expansionEnv.

### 10.30 .env loading (dotenv.go, 203 lines; parser = github.com/joho/godotenv)
- loadDotEnvForRoot(root): (1) loadProjectDotEnvForExpansion → workspace .env values returned for scoped plugin/MCP/proxy expansion ONLY — deliberately NOT written into the process environment, so multiple desktop/ACP workspaces cannot leak tokens into each other and project files cannot redirect Reasonix's own config/credential paths; project .env is skipped when it IS the user credentials path;

  keys filtered by isProjectDotEnvControlKey (REASONIX_* prefix, HOME, USERPROFILE, APPDATA, XDG_CONFIG_HOME, XDG_CACHE_HOME, XDG_STATE_HOME never taken from a project file). (2) loadCredentialStoreForRoot for provider credentials.
- readDotEnvFile: ReadFileUTF8 → godotenv.Unmarshal; failure → (file, false). dotEnvFile{Path, Values, Duplicates}. Duplicates detected per-line (CRLF normalized, line-by-line Unmarshal, sorted keys) → warnings "duplicate .env key K in PATH; last parsed value wins".
- loadDotEnvFileAs(path, source): for each key: skip when already in process env unless source.Kind == CredentialSourceCredentials (recordExistingCredentialSource); Setenv + recordCredentialSource.
- legacyCredentialsPaths: legacy OSSupportDir/credentials, userSupportDir/credentials + userSupportDir/.env, Dir(legacyXDGConfigPaths)/credentials — all Clean-deduped, never the current UserCredentialsPath.
- envFileValue(path, key): readDotEnvFile → Values[key].

### 10.31 Credential store (credentials.go, 844 lines)
- Store modes: CredentialsStoreAuto = "auto", CredentialsStoreKeyring = "keyring", CredentialsStoreFile = "file"; credentialsKeyringService = "reasonix"; cleared tombstone line prefix = "# reasonix-cleared ". credentialsStoreMode(): REASONIX_CREDENTIALS_STORE env → user config credentials_store TOML key (partial decode) → normalize (keyring|file else auto).
- CredentialSource kinds: "environment", "project_env", "credentials", "home_env", "legacy_credentials" (+ Path, Label). CredentialResolution{Name, Set, Value (json:"-"), Source, Shadowed []CredentialSource}. In-process credentialSourceTracker records which source set each key (value-matched); labels via credentialSourceLabel ("project .env", "Reasonix credentials", "home .env", "legacy Reasonix credentials", "environment variable").
- CredentialResolver (per view build): caches ResolveGlobalFirst per key so multiple provider entries sharing api_key_env stay consistent and lookups stay bounded. ResolveGlobalFirst = storedCredentialValue(UserCredentialsPath) ONLY — Reasonix's global .env first, bypassing inherited process env. resolveProviderCredentialsForRoot applies it to every provider: empty key or empty value → resolvedAPIKey = "" + empty source.
- ResolveCredentialForRoot(root, key): process env (os.Getenv) first, then trackedCredential → inferCredentialSource (candidates: root/.env project_env, UserCredentialsPath credentials, ~/.env home_env when not pinned; value-match) → environment fallback. Shadowed = other candidates holding a DIFFERENT value.
- Config.CredentialEnvNames(): providers' APIKeyEnv + bot passthrough names + remote hosts' PassphraseEnv/PasswordEnv + every isCredentialKey key present in the credential file (stale entries must stay out of child envs too). isCredentialKey: non-empty; letters/underscore anywhere, digits only after position 0.
- Writes: LockUserCredentialEdits() = in-process mutex + advisory file lock (configEditLockTimeout); lock order when both needed: LockUserConfigEdits first, then this. StoreCredentialLines(lines) → parseCredentialLines (godotenv.Unmarshal per line; CR/LF lines dropped; newline values dropped) → storeCredentialsInFile:

  read existing lines, drop cleared tombstones for keys being (re)written, replace key lines in place preserving order, append new keys sorted → writeCredentialFileLines (temp "credentials.*.tmp", MkdirAll 0700, Chmod 0600, fileutil.ReplaceFile) → pinCredentialAssignments (os.Setenv + record source). SetCredential validates key (ErrInvalidCredentialKey) and rejects newline values ("credential value for %s contains a newline").

  SetCredentialIfRevision(key, value, expectedRevision): compare-and-apply under the lock; CredentialStoreRevision() = "sha256:" + hex of file bytes ("missing"/"unreadable"/"unavailable" sentinel strings).
- formatCredentialLine:

  candidate encodings tried in order — bare "K=V" when isBareDotEnvValue (empty or none of space,tab,CR,LF,#,',"',backslash,dollar); single-quoted K='V' with single quotes REMOVED (literal && contains quote/dollar/backslash); godotenv.Marshal; single-quoted when literal; bare last. Each candidate verified by godotenv.Unmarshal round-trip == original value; none passes → ErrCredentialValueUnstorable ("credential value cannot be stored in the dotenv credential file"); nothing written.
- RemoveCredential(key): removeCredentialFromFile (drops matching key AND tombstone lines, appends "# reasonix-cleared KEY") + os.Unsetenv. credentialLineKey: strips "export ", skips #, Cut on "="; tombstone parse via prefix. envFileHasValue / envFileHasClearedKey read the store.
- Legacy keyring: legacyKeyringLookupTimeout = 1s shared budget per scan; four-state probe outcome (found / absent / error / timeout) — absent-only writes marker (see §10.27).

## 10.32. API key env naming (apikeyenv.go, 102 lines)

- APIKeyEnvFor(name) — names the credential slot a provider's key lives in, derived from the provider name: ToUpper + TrimSpace, then map each rune: [A-Z0-9] kept, everything else → '_'; Trim '_' from both ends. Empty stem → "CUSTOM_" + fnv1a32Hex(name) + "_API_KEY" (name nothing sanitized maps to [A-Z0-9]). Leading digit → "CUSTOM_" prefix ("an environment variable may not open with a digit, and a name that does is ordinary for a self-hosted relay").

  Otherwise stem + "_API_KEY". (apikeyenv.go:17-36)
- fnv1a32Hex(s): FNV-1a 32-bit (offset 0x811c9dc5, prime 0x01000193) over the UTF-16 code units of TrimSpace(s), formatted "%08x" lowercase. (apikeyenv.go:90-97)
- FreeAPIKeyEnvFor(name, providers) — slot for a NEW provider among providers: "free" = no existing provider entry has TrimSpace(APIKeyEnv) == slot AND !CredentialStored(slot) (a removed provider leaves its credential stored, so the name's own slot is used only while no entry holds it and nothing is stored there). Own APIKeyEnvFor(name) if free; else loop: 16 crypto-random bytes → "REASONIX_CONNECTION_%X_KEY" (uppercase hex, 32 hex chars) until free.

  Error: "allocate credential slot: %w". (apikeyenv.go:42-63)
- IsPrivateCredentialSlot(key): exactly "REASONIX_CONNECTION_" + 32 chars of [0-9A-F] + "_KEY". (apikeyenv.go:73-88)
- ErrInvalidCredentialKey = "credential slot name is not a usable environment variable" — callers distinguish it to name the FIELD to change (the provider name a slot is derived from, not the pasted key). (apikeyenv.go:99-102)
- Custom-provider naming rules from docs/CONFIG_PATHS.md: custom api_key_env for custom providers, ASCII/CUSTOM_<hash>_API_KEY/CUSTOM_ leading-digit forms.

## 11. Paths and storage roots (storage_roots.go 332 lines; paths.go 692 lines; docs/CONFIG_PATHS.md 372 lines)

### 12.1 Storage root table (storage_roots.go:64-78)
Closed set of 5 roots; every directory the runtime writes belongs to exactly one (usage accounting/storage panel/relocation enumerate it):
| Root | id | env pin | relocatable | owns[] | fallback |
|---|---|---|---|---|---|
| RootHome | "home" | REASONIX_HOME | false | — | defaultHomeDir |
| RootState | "state" | REASONIX_STATE_HOME | true | StateRootEntries | defaultStateDir |
| RootCache | "cache" | REASONIX_CACHE_HOME | true | — | defaultCacheDir |
| RootWorktrees | "worktrees" | "" | true | — | defaultWorktreeDir |
| RootLocks | "locks" | "" | false | workspace-leases, repair-mutation-locks, memory-store-locks | defaultLocksDir |

### 12.2 Roots binding and precedence (storage_roots.go:85-148)
- Roots{home string}: zero value = what the environment says; RootsForHome(home) states a home (expandDirValue). A stated home outranks REASONIX_HOME: same process may serve a second session with a different home.
- Roots.Dir(id) chain: pinnedRootDir (stated home for RootHome; else root's env var via cleanEnvDir) → configuredRootDir(id) → root.fallback(r). processRoots() = Roots{} (binding of every package-level path fn). Config.Roots() returns the roots the config was loaded against.
- pinnedHomeDir(): stated home, else REASONIX_HOME env — "deliberate" only; isolated-runtime checks read this. pinnedStateDir(): REASONIX_STATE_HOME, else pinnedHomeDir.

### 12.3 Default dirs (storage_roots.go:252-332)
- defaultHomeDir: Windows os.UserConfigDir()/reasonix (i.e. %AppData%\reasonix) else %USERPROFILE%/AppData/Roaming/reasonix; Unix ~/.reasonix else os.UserConfigDir()/reasonix.
- defaultCacheDir: pinnedHomeDir set → <home>/cache; else osCacheBase() = os.UserCacheDir()/reasonix (Windows %LOCALAPPDATA%\reasonix\cache, macOS ~/Library/Caches/reasonix, Linux $XDG_CACHE_HOME/reasonix|~/.cache/reasonix), Windows fallback ~/AppData/Local/reasonix.
- defaultStateDir = Dir(RootHome) (state lives beside config unless relocated). defaultLocksDir = osCacheBase() IGNORING the binding — locks converge on the OS user cache across isolated instances. defaultWorktreeDir: pinnedStateDir set → <state>/worktrees; Windows → osCacheBase()/worktrees (keep large trees out of roaming); else <state root>/worktrees.
- joinRoot guards filepath.Join("",x)="x": empty base → try fallbacks → "" (never a relative path).

### 12.4 StateRootEntries (storage_roots.go:174-189)
Everything at top of state root (guard test enforces): sessions, archive, stats, projects, appearance, themes, repair, serve-workspaces.json, memory, schedules, peers, trusted, machine-id.key, mcp-global-migration-v1, commands, rules, agent-presets, sandbox, workspaces, REASONIX.md, AGENTS.md, CLAUDE.md, REASONIX.local.md, AGENTS.local.md, CLAUDE.local.md. First-move subset {sessions, archive, stats, projects}; StateRootEntriesEarlyMovesLeft = the rest (recovery + panel notice read it).

### 12.5 Path functions (paths.go)
- UserConfigPath = <home>/config.toml (Roots.UserConfigPath; "" unresolvable). UserConfigLoadPath: primary if exists → legacy OS-support path → legacy XDG paths (paths.go:54-76). Legacy fallbacks (non-Windows, not pinned): $XDG_CONFIG_HOME/reasonix/config.toml, ~/.config/reasonix/config.toml; legacy OS support dir = os.UserConfigDir()/reasonix. legacyUserConfigPaths() dedupes vs primary via samePath.
- expandDirValue (shared by env + config layer): trim → ExpandVars → ~ / ~/ / ~\ → home; rel → filepath.Abs; Clean. samePath: Abs+Clean comparison.
- ReasonixManagedConfigPaths: config.toml + legacy TOMLs + legacy v0.x ~/.reasonix/config.json — files only, never directories (credentials/hooks/skills/stores never ride a config repair).
- Dir accessors: RemoteStateDir <home>/remote (serve SSH launch token; sandboxes deny read); RemoteKnownHostsPath <home>/remote/known_hosts (TOFU; user's ~/.ssh/known_hosts read-only); ScheduleDir <state>/schedules; SandboxDir <state>/sandbox; PeersDir <state>/peers (machine-wide; sandbox deny read); ArchiveDir <state>/archive; SessionDir <state>/sessions; StatsDir <state>/stats (one .jsonl per day); ProjectSessionDir(ws) = <MemoryUserDir>/projects/<slug>/sessions;

  MemoryUserDir = state root; AutoWorkspaceDir <state>/workspaces/auto; CacheDir = cache root; UserCredentialsPath <home>/.env; WorkspaceLeaseDir <locks>/workspace-leases; RepairMutationLockDir <locks>/repair-mutation-locks; MemoryLockDir <locks>/memory-store-locks; DeliveryWorktreeDir = worktrees root.
- WorkspaceSlug(absPath): Windows lowercases; then replace path separators (both / and \\) and ":" with "-", boundFilenameComponent 255 bytes: over-budget → prefix + "-" + 16-hex FNV-1a of full input (rune-boundary backoff). Existing components always resolve (≤budget byte-identical). ProjectSessionDir requires filepath.IsLocal(slug).
- ConventionDirs = [".reasonix", ".agents", ".agent", ".claude"] (skills+commands; hooks NOT scanned across — .claude hook schema incompatible, hooks stay in .reasonix/settings.json). conventionSubdirsAsc builds ascending priority so .reasonix is highest (later wins on clash).
- CommandRootsForRoot(root) order: enabled plugin packages (package-qualified names) → legacy OS support commands → legacy XDG commands → ~/convention commands (ascending) → user config dir commands → user support dir commands → project convention commands (ascending). CommandDir{Path, Plugin}.
- Project config: projectConfigFile = "reasonix.toml"; ProjectConfigPaths(root) = [root/reasonix.toml, root/.reasonix/reasonix.toml]; ProjectConfigPath: os.OpenRoot(root)-confined Lstat probes — only NOT-EXIST permits fallback (broken symlink/access error stays on higher-priority path). SourcePathForRoot: project TOML if exists → userConfigLoadPath if exists → "".

### 12.6 docs/CONFIG_PATHS.md user-facing contract
- Reasonix home: macOS/Linux ~/.reasonix; Windows %APPDATA%\reasonix. REASONIX_HOME override → fully self-contained (legacy migration, OS-home convention scanning, fallbacks all skipped). REASONIX_STATE_HOME moves state only (not global config/credentials).
- Config priority text: flags > project ./reasonix.toml (else .reasonix/reasonix.toml) > <home>/config.toml > compatible legacy global > defaults. Root project file wins when both exist (NOT merged); only absence (not malformed/inaccessible/broken-symlink) permits fallback. Both project paths under same scope restrictions.
- Global .env rules: one KEY=value per line; blank/# ignored; export + quotes accepted on read; multiline rejected on write; "# reasonix-cleared KEY" tombstones; restricted perms. Provider requests resolve ONLY this file; project/home .env, shell env, old credentials file, OS keyring are never runtime fallbacks (old file/keyring = non-destructive migration sources only when a key is missing).

  Project .env still read as workspace-scoped ${VAR} expansion source for MCP/plugin env/headers/URLs/commands/args (not provider keys, not process env; REASONIX_* and XDG_* ignored there).
- Custom provider api_key_env generation: ASCII-normalizable names → UPPER_SNAKE; all-non-ASCII → CUSTOM_<hash>_API_KEY; leading digit → CUSTOM_ prefix. Stable; existing configs never rewritten.
- request_url stores exact desktop "API address" (no path rewrite); legacy chat_url keeps OpenAI-only behavior; models_url separate or probe from base_url; extra_body merged into OpenAI chat body without allowing model/messages/tools/stream override.
- agent.web_search_model: ""|"auto" = provider built-in; explicit "provider/model" = separate context-free search; unavailable → web_search_model_<reason> notice (bad_ref|not_added|removed|unsupported|no_credentials), never falls to another account.
- Caches: OS cache dir; REASONIX_CACHE_HOME overrides; pinned home → <home>/cache unless REASONIX_CACHE_HOME also set. Session catalogs live under <cache root>: session-catalog/v3.sqlite, history-search/v1.sqlite, usage-catalog/v1.sqlite, task-catalog/v1.sqlite.
- Legacy migration: v1.8.1+ automatic at startup, synchronous one-time non-destructive. Sources: ~/Library/Application Support/reasonix/config.toml, ~/.config/reasonix/config.toml, ~/.reasonix/reasonix.toml, ~/.reasonix/config.json. v1.9.1 MCP backfill (global [[plugins]] win by name; one-time marker). /migrate + /migrate --from <path> manual rescue (sessions only for --from; markers respected; never overwrites existing config.toml).
- Studio logs live next to window profile (NOT Reasonix home): ~/Library/Application Support/Reasonix Studio/io.reasonix.studio.<instance>/logs (macOS), %APPDATA%\Reasonix Studio\... (Windows), ~/.config/Reasonix Studio/... (Linux): shell.log, host.log, crash/host-<time>-<version>-<pid>.log (newest 5, last 256 KiB each); rotate 1 MiB ×3.

## 12. Line-level TOML document index (tomldoc.go, 479 lines)
Purpose: a save rewrites only the keys it changed and leaves every other byte alone (comment/whitespace preservation contract).
- tomlPath = []tomlPathSeg{key, elem}; array-of-tables elements addressed by identity "name=<name>" or "#<ordinal>" (elementIdentity from element's name key, else ordinal). String() uses 0x1f/0x1e separators. under() prefix containment; sameArray() element-of-one-array test.
- parseTOMLDoc(text): crlf detection (\r\n anywhere); lines keep terminators; blocks = root(-1) + one per [table]/[[array]] header; per-block keys with first/last line indexes. Dotted keys in headers/assignments NOT modeled (splitTOMLKey via BurntSushi probe decode) → ok=false → caller writes whole document. Multi-line values followed via tomlValueEnd (bracket/brace depth + multi-line string lexing via tomlLexState/tomlLineSpans/scanTOMLLine).
- tomlKeySegment: bare only if [_-a-zA-Z0-9]+; else strconv.Quote. tomlAssignmentIndex: '=' outside quoted keys; '#' before '=' → -1.
- Operations: setKey(p, key, rendered) — replace key lines in place (keeping the document's own trailing comment when both fit one line: rendered = value + "   " + comment), else insert after table header or after last key of table (root: end of file); missing table → insertRegion adds "[path]" header. removeKey drops key and the table when left empty and no sub-table.

  removeTables(match) — all spans computed against one index before deletion (element-header removal can't strand sub-tables). insertRegion: after the array's other elements, else inside nearest array element, else document end.
- splice(at, drop, text): line-splice + newline() conversion (CRLF doc: bare \n → \r\n except inside multi-line strings) + reparse; unparseable result → keep lines, set broken=true (caller falls back to whole-file write).
- region(match)/blockText: text of matching blocks, each cut after its last key so a trailing comment meant for the next table stays behind.

## 13. Effort and reasoning protocol (effort.go, 729 lines)
- ReasoningProtocol constants: auto, anthropic, deepseek, glm, kimi-k3, openai, none. StoredReasoningProtocol: ""|auto → store ""; recognized set passes through; UNRECOGNIZED REFUSED (typo must not silently mean auto). normalizeReasoningProtocol: unknown → "" (read-side).
- EffortCapability{Supported, Levels, Default}. EffortCapabilityForEntry(e) precedence: explicit protocol none → unsupported; kimi-k3 → {auto,low,high,max}/max; MiniMaxFlash → auto + MiniMaxFlashEfforts/max; explicit supported_efforts → auto + list (default = default_effort if in list else first);

  protocol ladders (deepSeek → auto,disabled,high,max with max only when servedByVendor, default high; glm → zhipu contract or binary; kimi-k3; anthropic → binary/auto; openai → mimo {auto,none,low,medium,high}/auto when api.xiaomimimo.com, else {auto,low,medium,high}/auto); model-declared ladder (resolvedModelEffortLadder);

  fallbacks by endpoint: MiniMax {auto,adaptive,disabled}(default adaptive, anthropic kind → disabled), Zhipu, LongCat binary/enabled, OllamaCloud {auto,none,low,medium,high,max}/auto, kind=anthropic binary/auto.
- NormalizeEffort(e, raw) → stored value; "" = auto; errors.Is(ErrEffortUnsupported "effort level not supported by the model"). Chain: empty → "usage: /effort auto|<level>"; auto → ""; protocol none → effortNotConfigurableError; kimi-k3 → normalizeKimiK3ReasoningEffort; MiniMaxFlash; explicit supported_efforts (list IS the vocabulary, no aliases, error "usage: /effort auto|<levels>"); model ladder levels/aliases (when explicit protocol empty or matches);

  per-protocol normalizers (DeepSeek: normalizeDeepSeekReasoningEffort keeps legacy off/medium/xhigh, max→high remap; OpenAI: normalizeOpenAIReasoningEffort; KimiK3; GLM: normalizeZhipuEffort — contract spellings, enabled→contract.Default, disabled|off→contract.DisabledTo, else "usage: /effort <levels>"; Anthropic: normalizeAnthropicEffort);

  endpoint fallbacks (MiniMax binary; Zhipu; LongCat binary: depths→enabled, off→disabled; OllamaCloud none|disabled|off→none, low/medium/high/max pass, xhigh→max, else usage error; kind=anthropic binary); else effortNotConfigurableError.
- EffortDisplay: stored effort ("" → "auto"); zhipu legacy translation; level outside resolved menu → "auto" (dormant, not error). EffectiveEffort: explicit effort if in contract; kimi-k3 → ""; supported list default (default_effort else first); else "". NormalizeInheritedEffort: entry's own contract only, no cross-provider mappings; auto → "" ok; aliases only from model-declared capability (not relay ladders); DeepSeek legacy spellings kept but max→high refused ("", false).
- EffortUndeclared: no supported_efforts, no known ladder, protocol not switched off. effortNotConfigurableError: "effort is not configurable for <name>" (+ "; no levels are declared; list the provider's levels as supported_efforts on its [[providers]] entry" when undeclared; name empty → "this model").
- EffortForcesThinking: GLM-5.3/GLM-5.3-Flash (cannot disable thinking; disabled choice → cheapest level). zhipuLegacyStoredEffort: enabled→contract.Default, disabled→contract.DisabledTo.
- Endpoint detectors (config layer; host matching in internal/contract/provider):

  isDeepSeekEntry (kind=openai + IsDeepSeekEndpoint), isMiniMaxEntry (openai|anthropic + IsMiniMaxEndpoint), isZhipuEntry (openai + IsZhipuEndpoint), isTokenRhythmGLMEntry (openai + IsTokenRhythmEndpoint + model glm-5|glm-5.1|glm-5.2), isLongCatEntry, isOllamaCloudEntry (hosted only, not local), isMimoEntry (host == api.xiaomimimo.com or *.xiaomimimo.com, any kind, exact/suffix host match so attacker URLs can't enable it).
- normalizeProviderEffortFields (per provider on load): Headers trimmed non-empty pairs, Effort = normalizeStoredEffort (auto/off → ""), ReasoningProtocol normalized, DefaultEffort lower/trim, SupportedEfforts = normalizedEffortLevels (trim/lower, drop empty/auto, dedupe), ModelOverrides normalized (model trimmed; protocol/efforts/default normalized; negative context_window → 0; default_effort dropped unless in supported; empty overrides dropped).

## 14. TOML rendering and scope-aware saves (render.go, 1051 lines)
- RenderScope = full | user | project. RenderTOMLForScope(c, scope): nil config → Default(); unknown scope → full; project scope first passes projectScopedConfigForRender (strips providers whose providerSource == providerSourceUser, strips providers unchanged from projectProviderEditBaseline unless explicitly named, appends shadowedProjectProviders). Output is the annotated template (comments + commented-out examples).
- Header block (verbatim structure): "# Reasonix configuration." / "# Resolution order: flag > project config > <userConfigDisplayPath> > built-in defaults." / "# Project config: ./reasonix.toml, otherwise .reasonix/reasonix.toml." / "# Fields marked user/global only are not overridden by project config." / "# Secrets are named via api_key_env and stored in Reasonix's global .env; never put keys here."
- Section order: config_version ("# schema marker for diagnostics; old versions may ignore it"), default_model, language (or commented), then scope!=project: auto_submit (only when true), credentials_store + emptyProvidersLine. Then [ui] (project scope: only when != defaults), scope!=project: CLI + [desktop] (project scope: [desktop] renders provider_access ONLY — the one mergeable desktop field), scope!=project:

  [telemetry] cli_metrics (only when configured), progress_watch, auto_archive, serve+peers, observability, notifications; [network] (project: only if != defaults; proxy_mode/proxy_url/no_proxy/resolvers/type default socks5/server/port/username/password with ${VAR} note); [environment] (project: only if != defaults);
  [agent] ALWAYS renders these keys:
  - system_prompt (multiline basic string), system_prompt_file, temperature,
    recovery_model, reasoning_language, turn_narration.
  - compact_ratio ("# fold at this share of the model window (default 0.90)"),
    checkpoint_ceiling_ratio.
  - plan_mode_read_only_commands ("legacy compatibility only; Plan bash uses
    Permissions").
  - embedded_diff, unattended, delegation, subagent_effort(s), concurrency,
    subagent_claims, write_lease, write_lease_max_wait_minutes, plan_approval,
    default_mode, output_style.
  - persona only scope!=project ("the user's own identity, so it never goes into a
    project file").

  [[providers]] annotated (project: only when projectProvidersDifferFromDefaults —
  compares against normalizeConfigForEdit(Default()) so pricing backfills don't create
  phantom overrides).

  [tools] ALWAYS: lists + bash_timeout_seconds ("set 0 for no tool-local cap") +
  mcp_startup_timeout_seconds + mcp_call_timeout_seconds + protect_changed_files +
  browser_tools + mcp_resources + mcp_load.

  [tools.background_jobs] stalled_warning_seconds; [tools.shell]; [lsp]; [browser];
  [skills]; [memory].

  [permissions] ALWAYS: mode (default ask) + flags + deny/allow/ask rule lists (empty
  list → commented example line via renderRuleList).

  [sandbox] ALWAYS: workspace_root / allow_write / forbid_read / bash+network
  (renderBashAndNetwork) / host_authorities / allow_devices / allowed_domains /
  domain lists.

  scope!=project: [statusline] ("user/global only, ./reasonix.toml cannot set it"),
  [bot] passthrough table, [storage], [attachments], [secrets], [remote]; then plugins
  header comment + [[plugins]].
- tomlPluginsForScope: merged runtime entries stay in their owning source — MCPSourceUserConfig entries render in user scope only, MCPSourceProjectConfig in project scope only, MCPSourceUnknown retained for directly-constructed configs.
- RenderTOMLProjectDelta(c): clean uncommented TOML of only sections/fields differing from Default(), for surgical merge via replaceTOMLSection. [tools.shell] delta carries prefer/path only (env is user-global; whole-struct compare would write an empty header on every save). [sandbox] delta writes bash only when effective value differs from the platform default (on Windows even explicit "enforce" resolves "off"). [[plugins]] delta: always include when set; replaces all existing entries.
- Primitives: renderStringArray; renderStringMap (sorted keys); renderIntMap (positive values only); renderAnyMap/renderAnyValue (recursive; nil values dropped); renderTOMLKeyPart (bare [_-a-zA-Z0-9]+ else strconv.Quote); formatFloat (always with decimal point so TOML types it float); renderPricingInline "{ cache_hit = %v, input = %v, output = %v, currency = %q, source_url, checked }";

  renderModelOverrides/renderModelOverride (ProviderModelOverride inline: reasoning_protocol/supported_efforts/default_effort/vision/context_window/max_output_tokens; empty override dropped).
- Exact per-section template text lives in helper files NOT yet read (render_ui.go, render_cli.go, render_agent.go, render_desktop.go, render_delegation.go, render_devices.go, render_memory.go, render_notifications.go, render_permission_flags.go, render_perseveration.go, render_plugin.go, render_providers.go, render_remote.go, render_setting.go, render_shell.go, render_skills_project.go, render_tools_switches.go, network_dns_render.go):

  consult them when implementing the renderer slice; the scope matrix above is the frozen contract.

## 15. Programmatic edit surface (edit.go 2007 lines; preserve.go 489; mutate.go 408; desktop_posture_upgrade.go 57; 16 small mutator files)

Every mutator works on the in-memory *Config; nothing writes until SaveTo/Save (edit.go:28-35). Mutations round-trip through RenderTOML → Load (the setup wizard relies on the same guarantee).

### 15.1 Mutator semantics and error texts (edit.go)
- ModelRefSelectable(ref, catalog []provider.Descriptor): TrimSpace; ResolveModel ok OR catalog ref match. SetDefaultModel: "set default: empty name" / "set default: no such model %q (configured: %s)".
- SetAutoPlan RETIRED: "off" idempotent (AutoPlan="off", AutoPlanClassifier=""); enabling → "automatic plan mode has been retired; use Plan Mode explicitly".
- SetDesktopDefaultToolApprovalMode: ask|auto|yolo (full/full-access/bypass→yolo) else "default_tool_approval_mode %q: must be ask|auto|yolo".
- SetUIShortcutLayout: ""/classic/default/legacy/off→classic; desktop/dual/dual-axis/dual_axis→desktop.
- SetLanguage auto|en|zh + ApplyOfficialDefaultPricing; SetReasoningLanguage (auto aliases: follow/conversation/detect/default/model/model-default/model_default/provider; zh/cn/chinese/中文→zh; en/english→en); SetDesktopLanguage auto|en|zh (Desktop.Language independent of Language) + ApplyOfficialDefaultPricing.
- Desktop UI mutators: SetDesktopAppearance (auto|light|dark, ""→dark; style normalizeThemeStyle graphite|aurora|slate|carbon|nocturne|amber); SetDesktopTerminalTheme auto|dark|light; SetDesktopExternalOpener regex ^[a-z0-9][a-z0-9._-]{0,63}$; SetDesktopCloseBehavior quit|exit→quit, ""/background/hide→background; SetDesktopDisplayMode compact|minimal→compact, ""/standard→standard; SetDesktopStatusBarStyle icon(s)→icon, text/label(s)→text;

  SetDesktopStatusBarItems (validate knownDesktopStatusBarItems, trim, dedupe, empty→DefaultDesktopStatusBarItems()); SetDesktopCheckUpdates/Telemetry/Metrics (*bool); SetDesktopConversationWidth standard|full|full-all|custom; SetUICloseBehavior delegates SetDesktopCloseBehavior.
- SetCLIUpdateChannel: ""/stable/preview/canary/beta/next ALL migrate to "" (official channel; omitted on save). SetCLITelemetryMode auto|on|off. SetShowReasoning(bool).
- SetNetwork(n): normalize (NormalizeMode, trims, lower proxy type) then netclient.Validate(c.NetworkProxySpec()).
- SetPermissionMode: ask|allow|deny (lowercased/trimmed) else "permission mode %q: must be ask|allow|deny". AddPermissionRule/RemovePermissionRule: permrule.Parse; duplicate no-op; "invalid permission rule %q (want \"ToolName\" or \"ToolName(glob)\")"; ruleList: "unknown permission list %q (want allow|ask|deny)".
- Skills: Add/Remove/Restore/Exclude/SetSkillPathEnabled compare via CanonicalSkillPath (ExpandVars→~→Abs→EvalSymlinks(existing)→Clean; Windows ToLower; caller's original spelling kept in file); SetSkillEnabled (SkillNameKey validation "skill name %q: use Unicode letters or numbers and '_', '-', '.', 1-64 characters, starting alphanumeric"; NFC normalize); SetSkillImplicitInvocation → DisableImplicitInvocation = !enabled.
- Providers: UpsertProvider (normalizeProviderEffortFields + validateProvider; replace-by-name preserving position); UpsertProviderPreservingRuntime (persistedOfficialCurrency always; resolvedAPIKey/resolvedSource/visionOverride only when TrimSpace(APIKeyEnv) unchanged); ProviderEntryConfigSnapshot strips process-only state; ProviderEntriesConfigEqual (optimistic conflict detection via reflect.DeepEqual of snapshots);

  SetProviderEffort ("set provider effort: no provider %q"); SetProviderDisplayName (MaxProviderDisplayNameRunes 64, ErrProviderDisplayNameTooLong "provider display name is too long", ErrProviderDisplayNameInvalid "provider display name contains a control character"; all-or-none over names; Label() = DisplayName else Name).
- Plugins: UpsertPlugin (NormalizePluginCommandLine + validatePlugin); validatePlugin errors verbatim: "plugin: name is required"; "plugin %q: startup_timeout_seconds must be >= 0"; "plugin %q: call_timeout_seconds must be >= 0"; "plugin %q: tool_timeout_seconds contains an empty tool name"; "plugin %q: tool_timeout_seconds[%q] must be >= 0"; stdio (Type "" or "stdio") → "plugin %q: command is required for a stdio server";

  http/sse/streamable-http → "plugin %q: url is required for a %s server"; else "plugin %q: unknown type %q (want stdio|http|sse)"; then validateDisabledTools. RemovePlugin(name) bool. ClearPluginAuthentication (mcpdiag.ClearAuthConfig on headers/env/url only).
- MCP source routing: MCPConfigPathForEntry by entry.Source — ProjectConfig→project TOML; ProjectMCPJSON→.mcp.json; UserConfig→first user candidate holding name (LoadForEditWithoutCredentials scan) else UserConfigPath(); LegacyUser→legacyConfigPath(); PluginPackage→""; unknown→pluginTOMLSourcePathForRoot→.mcp.json lookup→UserConfigPath().

  UpsertPluginInSourceForRoot: per-source lock + write; PluginPackage → "MCP server %q is managed by an installed plugin package"; default→UserConfigPath with Source=MCPSourceUserConfig. InstallUserPluginForRoot: locks ALL mcpConfigSourcePathsForRoot (user candidates + ProjectConfigPaths + project .mcp.json + legacy); conflict: "MCP server %q is already configured by %s; edit or remove that declaration before installing a global server with the same name";

  SaveTo then DefaultActivationStore SetServerEnabled/ClearServer (ActivationGlobal); activation failure → restore previous entry (or remove) + errors.Join. removePluginFromSourceForRootLocked: per-source; LegacyUser→planLegacyMCPDisable (v0.x config.json mcp/mcpServers/mcpDisabled JSON editing, anonymousMCPName, mcpDisabled append; configSourceEdit staged write with byte-snapshot rollback "roll back MCP config removal").

### 15.2 Mutator files
- default_mode.go: DefaultPlanMode = EqualFold(TrimSpace(Agent.DefaultMode), "plan"); SetDefaultMode normal|plan else "default_mode %q: want normal or plan".
- desktop_pin.go: DesktopPinnedVersion (trim); SetDesktopPinnedVersion("" releases pin).
- desktop_update_mode.go: UpdateModeManual="manual" UpdateModeNotify="notify" UpdateModeDownload="download"; DesktopUpdateMode: chosen known value else notify; SetDesktopUpdateMode unknown → ErrUpdateModeInvalid "config: unknown update mode".
- edit_compaction.go: CompactRatioMin 0.0 CompactRatioMax 1.0; ValidateCompactRatio OPEN interval; ErrCompactRatioRange "compact ratio outside the open window fraction range: %v must be above %g and below %g"; presets 0.70/0.80/0.90.
- edit_memory.go: SetMemoryProactive ask|""/auto|off else "memory.proactive %q: must be ask|auto|off".
- edit_shell.go: SetShell(prefer, path, args...): auto|bash|powershell|pwsh else "shell prefer %q: must be auto|bash|powershell|pwsh".
- mcp_load.go: MCPLoadDeferred/MCPLoadAlways; DeclaredMCPLoad: project-scoped declarations ALWAYS deferred (only the user decides what enters the provider schema); MCPAlwaysLoad = user [tools.mcp_load] override first, else declared; SetMCPLoad ("" clears override; "mcp load: server name is required"; "mcp load %q: want %q or %q"); SetUserMCPLoad via EditConfigFile(UserConfigPath()).
- plan_approval.go: PlanApprovalAuto = EqualFold "auto"; SetPlanApproval(bool) → auto|ask.
- reasoning_display.go: DesktopReasoningDisplayMode hidden|summary|auto (unknown→auto); SetDesktopReasoningDisplayMode (hidden/summary→ExpandThinking=false; auto→true) else "reasoning display mode %q: must be hidden|summary|auto"; SetExpandThinking legacy (on→auto, off→summary); render line: "expand_thinking = %v   # desktop: legacy reasoning display alias; use reasoning_display_mode".
- serve_share_port.go: MinSharePort 1024 MaxSharePort 65535; ValidateSharePort (0 or unprivileged) else "share port out of range: use 0 or a port between %d and %d"; SharePort() → 0 when invalid; SetRememberPairedDevices; renderServeSection ALWAYS writes [serve] header (hand-written token/hash lines survive because the table is never removed).
- session_ref_tokens.go: DefaultSessionRefTokens 8000, Min 500, Max 200000 (clamped); SetSessionRefTokens (0 clears) else "session reference limit out of range: tokens must be 0 (default) or between %d and %d, not %d".
- storage_config.go: [storage] map rootid→dir; configuredRootDir answers only relocatable roots, cached per-home (storageDirCache keyed by home dir because isolated instances move home); readStorageDirs: malformed/unreadable → empty set (paths must still resolve so tooling can repair); InvalidateStorageDirs after writes (relocation takes effect next launch);

  SetStorageDir: "set storage: no root named %q" / "set storage: %s cannot be moved" / "set storage: %s is held by %s; unset it to choose a location here" (env pin); "" clears.
- subagent_claims.go: SubagentClaimsOptimistic = EqualFold "optimistic"; SetSubagentClaims → optimistic|strict.
- tools_disabled.go: DisabledTools (trim, dedupe, sort); SetToolDisabled; renderToolLists full-file spells "enabled = []   # empty = all built-in tools".
- web_search_model.go: ErrWebSearchModelUnavailable "web search model unavailable"; WebSearchReason bad_ref|not_added|model_removed|unsupported|no_credentials; WebSearchUnavailableError "web search model unavailable: <reason>" (Is matches ErrWebSearchModelUnavailable); IsOfficialDeepSeekSearchEndpoint (no request/chat overrides; official endpoint OR openai-kind with /v1-strip heuristic); EffectiveIndependentWebSearch;

  ProviderAdded (nil Desktop.ProviderAccess = all added); ResolveWebSearchModel chain: ref "name/model" → bad_ref; !ProviderAdded → not_added; provider/model missing → model_removed; !EffectiveIndependentWebSearch → unsupported; !Configured → no_credentials; SetWebSearchModel (""/auto clears; else Name+"/"+Model);

  searchRoute for official DeepSeek: kind=anthropic, base_url=https://api.deepseek.com/anthropic, ReasoningProtocolDeepSeek, WebSearch=true, ResponsesStateful=false, ResponsesMode="stateless"; ResolveWebSearch only for explicit selection (auto leaves search to conversation provider; offline or web_search not in Enabled → {}); WebSearchOutcome (explicit ref or auto→default model when EffectiveWebSearch).

### 15.3 Save paths (edit.go)
- SaveTo(path): "save config: nil config"; editLoadErr → "save config loaded from %q: %w"; scope=renderScopeForPath(path) (isUserConfigPath → User else Project); User scope → currentUserConfigEditLockError check; resolveConfigAccessPath; Project → saveProjectIncrementalResolved; User → writeUserConfig; Full → whole-file RenderTOMLForScope.
- saveProjectIncrementalResolved: existing file → RenderTOMLProjectDelta; keep config_version when body has one but delta doesn't; removePlugins when project-scope plugins empty AND body has [plugins]; removeSandboxBash (runtimeGOOS=="windows" && BashMode()=="off" && body sandbox.bash literal "enforce"); removeSkills (projectSkillsKeysToRemove); removeRetiredAutoGuard (desktop.default_auto_recovery_checkpoint, agent.auto_recovery_checkpoint);

  writeProviderAccess upsert ("provider_access = " + renderStringArray); nothing to do → return nil (no write). New file → full RenderTOMLForScope(project).
- mergeTOMLDelta: delta split into top-level lines + named sections (consecutive [[same-name]] merged into one block); mergeTOMLTopLevelFields (replaceTOMLTopLevelField per key); replaceTOMLSection per section.
- SaveMinimalProjectReasoningLanguage / SaveMinimalProjectCompactRatio: template verbatim "# Reasonix project configuration.\n# Project-local overrides are merged over the user config.\n\n[agent]\n<key> = <value>".
- WritePermissionsAllow(path, allow): surgical update of permissions.allow ONLY (empty file → "[permissions]\nallow = ..."; else upsertTOMLSectionKey preserving comments); verification decode round-trip + slices.Equal ("write permissions: validate updated config/allow"); caller must lock.
- Write plumbing: writeConfigFile/writeConfigFileResolved → fileutil.AtomicWriteFile; configFilePerm: user config 0600 else 0644; atomicWriteToConfigFile resolves symlink target once ("write symlink target %q: %w") — valid links preserved, broken user links and escaping project links fail closed.
- Save(): SourcePath() else ProjectConfigPath("."). SaveForRoot(root): project TOML exists → LoadForEditWithoutCredentials(projectTOML).SaveTo (edited from its own TOML, never a runtime user+project merge); else user config path (MkdirAll 0755); else project TOML.

### 15.4 TOML text-surgery primitives (edit.go:1443-1946)
- Line-span lexer: tomlLexState + tomlStringKind none|basic|literal|multilineBasic|multilineLiteral; scanTOMLLine (backslash escapes; quote runs: 1→basic/literal, 3..5→multiline; '#' ends line outside strings); tomlQuoteRun; tomlStructuralLineMask (lines outside multiline strings are structural); tomlValueEndSpan (multi-line array values via bracket depth outside strings); tomlInlineComment/tomlCommentsInSpans (leading comments preserved when a key line is replaced).
- replaceTOMLSection: [[array]] → replace span first-[[name]] through next non-same-name section (sub-sections name. prefixed kept in span); [section] → single span; absent → append with blank line. upsertTOMLSectionKey: replace key in place (preserve preceding comment lines + trailing inline comment), else insert before section end, else create section. removeTOMLSection / removeTOMLSectionKey (drop the section when the removed key was its last content).

  replaceTOMLTopLevelField / tomlTopLevelKey / tomlKeyValue (rejects dotted keys) / tomlSectionKeyValue / tomlBodyHasTopLevelKey / tomlBodyHasSection / tomlStringLiteralEquals / tomlEditSectionHeader (trailing comments stripped).
- renderScopeForPath / IsUserConfigPath (exported): user candidates → RenderScopeUser else RenderScopeProject.

### 15.5 User config save-by-patch (preserve.go)
- userConfigBody: full := RenderTOMLForScope(c, user); unreadable/empty file → full render (newFile = os.ErrNotExist); else base := loadUserConfigBytes(text); patched, ok, lossy := patchUserConfig(text, base, c, full); retiredUserConfigKeys stripped from patched; accept only when patched loads AND (sameUserRender(loaded, fullLoaded) OR fullErr==nil && RenderTOMLForScope(loaded) == full); lossy → keepPriorUserConfig backup first;

  any failure → renderLoadError "config %s: rendered settings do not load, file left unchanged: %w" or full rewrite WITH backup.
- keepPriorUserConfig: backup = resolved + ".rewrite-" + time.Now().Format("20060102-150405") (configFilePerm); slog.Warn with path+backup.
- writeUserConfig: write(body); newFile → markDesktopPostureReleased (failure only warned).
- retiredUserConfigKeys: stripLegacyAgentStepLimitLines, stripLegacyRedactToolOutputLines, stripLegacyMemoryCompilerLines, stripLegacyMultiThresholdCompactionLines, stripLegacyTaskBudgetLines, strip agent.auto_plan/auto_plan_classifier.
- loadUserConfigBytes: Default() + mergeFileSnapshotWithRead + normalizeConfigForEdit.
- patchUserConfig machinery: parseTOMLDoc both sides (text + nextRender); decodeRenderTree (up to 8 rounds: skip the line the decoder refuses, e.g. NaN; both sides must skip the SAME lines); encodeConfigTree (toml.NewEncoder round-trip) for raw sides; configPatch.table (sortedUnion of rendered keys: gone → remove; renderedAsLine → setFromRender when value/raw changed; else nested); nested (carry inline-unknown values, removeKey, then insertFromRender or recurse);

  array (elementsByIdentity by element name; whole-array rewrite when unnamed/duplicate names/doc holds changed outside doc/keepsOrder violated; else per-element: gone → removeTables, new/changed → table patch, insertion before next held block so header comments stay); dropUnrendered (key changed but never rendered → remove); sameValue = reflect.DeepEqual over decoded TOML except NaN==NaN.
- sameUserRender: decodeTOMLTree of both user renders + sameValue.

### 15.6 Edit locking and transactions (mutate.go)
- userEditMu (process-wide) + path-derived advisory file locks so CLI/Desktop/other processes cannot save stale snapshots over one another; userConfigEditLockTimeout 5s, configEditLockTimeout 5s.
- LockUserConfigEdits(): userEditMu + file lock on UserConfigPath() target; file-lock failure stored in userEditFileLockFailure (atomic) and surfaced later by SaveTo via currentUserConfigEditLockError.
- LockConfigFileEdits(path)/LockConfigFilesEdits(paths...): in-process mutex + one lock per DISTINCT file, acquired in sorted lock-path order (stable order prevents cross-process deadlock on overlapping source sets); aliases resolving to the same file share a lock; logical→resolved pins active until unlock.
- EditConfigFile(path, edit): LockConfigFileEdits → loadForEditStrict (malformed input returned to caller, never replaced with defaults) → edit(cfg) → cfg.SaveTo(path).
- Lock registry: lockPath = <registry>/sha256(lockKey).lock where lockKey = Clean(resolved) lowercased-and-slashed on windows/darwin; registry = configEditLockRegistryDirFor(resolved): isolated home holding the file → <home>/locks/config-edits-<sha256(identity)[:8]>; else OS-user registry <home>/.reasonix/locks/config-edits-<sha256(uid else username else home)[:8]> (unix /tmp fallback "reasonix-config-locks-<hex>" when no home; testscope.Home override).

  Lock dir MkdirAll 0700 + Lstat checks: symlink/not-dir → "lock config edits: unsafe lock directory"; foreign owner → ErrLockDirWrongOwner "lock directory is owned by another user"; Chmod 0700.
- configEditPathKey: TrimSpace + Clean + Abs; windows lowercased slashes.

### 15.7 Desktop posture release (desktop_posture_upgrade.go)
- desktopPostureReleasedFile = "desktop-posture-released.json" beside the user config (deliberately NOT config_version: 7–12 belong to the 1.x line's own upgrades).
- releaseShippedDesktopPosture(path): once per config; a WRITTEN DefaultToolApprovalMode "auto" (which every old save wrote, so it cannot show a real choice) → "" + SaveTo; ask/yolo/unknown values stay as written.
- markDesktopPostureReleased: MkdirAll 0700; JSON {"released_at": <UTC>} + "\n"; AtomicWriteFile 0600.
- Referenced entry points defined in load.go (covered §9): LoadForEdit load.go:601, LoadForEditReadOnlyStrict load.go:608, LoadForEditWithoutCredentials load.go:655, LoadForRootReadOnly load.go:65.

## 16. Proposed ledger rows

Each row names one verifiable behavior for docs/parity/LEDGER.md (statuses are set in the ledger itself):

| Row | Behavior (section) |
|---|---|
| CONFIG-001 | Layered resolution: flag > project reasonix.toml > user config.toml > defaults (§0) |
| CONFIG-002 | Top-level TOML key inventory and unknown-field passthrough (§1) |
| CONFIG-003 | Built-in defaults Default(), incl. DefaultSystemPrompt and agent defaults (§2) |
| CONFIG-004 | Normalization matrices: theme, language, currency, modes, telemetry (§3) |
| CONFIG-005 | ResolveModel 3 forms, Validate error texts, atomic WriteFile (§5) |
| CONFIG-006 | Load pipeline: 18-step loadForRoot, LKG recovery, bad TOML never fails load (§9) |
| CONFIG-007 | Provider/plugin merge by name + BurntSushi positional decode isolation (§9) |
| CONFIG-008 | Project config only narrows; userGlobals never set by a workspace (§10) |
| CONFIG-009 | Project programs: project-programs.json approval gates + digest matching (§10.17) |
| CONFIG-010 | Workspace grants and workspace trust states (§10.18–§10.19) |
| CONFIG-011 | Claude ~/.claude.json import incl. CLAUDE_CONFIG_DIR (§10.20) |
| CONFIG-012 | .mcp.json load/merge/upsert/remove preserving unknown fields (§10.21) |
| CONFIG-013 | Plugin command-line normalization (runner list, path preservation) (§10.22) |
| CONFIG-014 | Unparsed-file identity + parse-error repair (256-round escape doubling) (§10.25) |
| CONFIG-015 | Retired-key stripping: 5 key sets, boot-time, locked (§10.26) |
| CONFIG-016 | Legacy v0.x JSON and v1-era TOML import + support-data moves (§10.27) |
| CONFIG-017 | Config version upgrades 3..6, freshConfigVersion 12, startup upgrades (§10.28) |
| CONFIG-018 | ExpandVars: process env only, workspace-root overrides (§10.29) |
| CONFIG-019 | dotenv: project .env never enters process env, control-key filter (§10.30) |
| CONFIG-020 | Credential store: env/dotenv/keyring resolution, tombstones, revision (§10.31) |
| CONFIG-021 | API key env naming: custom provider slots, free slots (§10.32) |
| CONFIG-022 | Paths + storage roots: home/state/cache/locks, env pins, relocatability (§11) |
| CONFIG-023 | Line-level TOML document index semantics (§12) |
| CONFIG-024 | Effort/reasoning-protocol ladders and NormalizeEffort errors (§13) |
| CONFIG-025 | RenderTOMLForScope scope matrix + RenderTOMLProjectDelta (§14) |
| CONFIG-026 | Mutator surface: Set*/Upsert*/Remove* with exact error texts (§15.1–§15.2) |
| CONFIG-027 | MCP source routing and install/remove across sources (§15.1) |
| CONFIG-028 | TOML text-surgery primitives: section replace/upsert/remove (§15.4) |
| CONFIG-029 | Save paths: SaveTo/SaveForRoot, scope resolution, symlink policy (§15.3) |
| CONFIG-030 | User config save-by-patch: patch-then-verify, backups, NaN skip (§15.5) |
| CONFIG-031 | Edit locking: per-file advisory locks, registry, owner checks (§15.6) |
| CONFIG-032 | Desktop posture release marker (§15.7) |
| CONFIG-033 | Sub-struct schemas §8.1–§8.24 (UI, CLI, Desktop, Billing, Persona, Memory, LSP, Browser, Attachments, Environment, Peers, Remote, Observability, Mods, ProgressWatch, AutoArchive, Plugin, Shell, SystemOne, BackgroundJobs, WebAccess, NetworkDNS, AskTimeout) (§8) |
| CONFIG-034 | Example TOML documented schema parity (§6) |
| CONFIG-035 | Open divergences to verify at implementation slices: compact_ratio default 0.90 vs example 0.85; serve auth_mode comment vs token default (§7) |
