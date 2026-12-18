//! acp2rsjp：ACP 到 agent-tui 适配器协议的桥
//!
//! `--serve` 作为适配器服务端运行；其余参数是协议探针

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::Duration;

use acp2rsjp::acp::{self, Connection, Incoming, SpawnSpec, init, session, update};
use acp2rsjp::adapter::{self, Config};
use acp2rsjp::bridge::catalog::Hints;
use acp2rsjp::profile::{Profile, SessionListSource, SessionRestore};
use clap::Parser;
use serde_json::Value;

const CREATE_TIMEOUT_MS: u64 = 9_000;
const SET_TIMEOUT_MS: u64 = 9_000;
const CANCEL_GRACE_MS: u64 = 5_000;
const PERMISSION_TIMEOUT_MS: u64 = 300_000;
const SHUTDOWN_GRACE_MS: u64 = 2_000;
const AUTH_TIMEOUT_MS: u64 = 120_000;
const LOAD_TIMEOUT_MS: u64 = 20_000;
const DEFAULT_MAX_CONCURRENT_TURNS: u32 = 100;
const REPLAY_MAX_EVENTS: usize = 20_000;
const REPLAY_MAX_BYTES: usize = 32 * 1024 * 1024;
const BLOB_MAX_BYTES: u64 = 16 * 1024 * 1024;
const BLOB_CACHE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Parser)]
#[command(name = "acp2rsjp", version, about = "ACP to agent-tui adapter bridge")]
struct Args {
    /// 启动画像（TOML）；命令行给出的值优先
    #[arg(long)]
    profile: Option<PathBuf>,
    /// ACP agent 可执行文件
    #[arg(long)]
    agent: Option<String>,
    /// agent 的启动参数，放在 `--` 之后
    #[arg(last = true)]
    agent_args: Vec<String>,
    /// 会话工作目录，缺省为当前目录
    #[arg(long)]
    cwd: Option<PathBuf>,
    /// 作为 agent-tui 适配器服务端运行
    #[arg(long, conflicts_with_all = ["prompt", "probe"])]
    serve: bool,
    /// 建会话的 ACP 超时；前端的命令预算是 10s
    #[arg(long)]
    create_timeout_ms: Option<u64>,
    /// 会话级切换（模型/agent/等级）的 ACP 超时
    #[arg(long)]
    set_timeout_ms: Option<u64>,
    /// 取消后等 agent 收尾的时间，超时本地收尾
    #[arg(long)]
    cancel_grace_ms: Option<u64>,
    /// 权限请求的默认超时
    #[arg(long)]
    permission_timeout_ms: Option<u64>,
    /// 关 agent stdin 后等退出的时间，超时 kill
    #[arg(long)]
    shutdown_grace_ms: Option<u64>,
    /// 交互式认证的超时
    #[arg(long)]
    auth_timeout_ms: Option<u64>,
    /// 恢复历史（`session/load` 回放）的超时
    #[arg(long)]
    load_timeout_ms: Option<u64>,
    /// 同时进行的 ACP 提示数；0 表示不设闸门
    #[arg(long)]
    max_concurrent_turns: Option<u32>,
    /// 每会话回放条数上限
    #[arg(long)]
    replay_max_events: Option<usize>,
    /// 每会话回放字节上限
    #[arg(long)]
    replay_max_bytes: Option<usize>,
    /// 单张图片上限
    #[arg(long)]
    blob_max_bytes: Option<u64>,
    /// 每会话图片缓存上限
    #[arg(long)]
    blob_cache_bytes: Option<usize>,
    /// 不声明某个能力位，可重复
    #[arg(long = "disable-capability")]
    disable_capability: Vec<String>,
    /// 会话列表的数据源：acp 问 agent 的 `session/list`，local 只列桥自己的会话
    #[arg(long, value_name = "acp|local")]
    session_list: Option<SessionListSource>,
    /// 从 agent 列表恢复会话：auto 按能力接入，off 只列本进程建过的会话
    #[arg(long, value_name = "auto|off")]
    session_restore: Option<SessionRestore>,
    /// 会话列表是否下发 cwd 作过滤条件；有 agent 的游标不能和 cwd 同时出现
    #[arg(long, value_name = "true|false")]
    session_list_cwd: Option<bool>,
    /// 探针/登出时使用的 ACP 认证方法 id；serve 不读它
    #[arg(long)]
    auth_method: Option<String>,
    /// 不建启动探测会话，目录等首个会话再提取
    #[arg(long)]
    no_catalog_probe: bool,
    /// 只执行 ACP 登出后退出
    #[arg(long, conflicts_with_all = ["prompt", "probe", "serve"])]
    logout: bool,
    /// 建会话后发一轮文本提示
    #[arg(long)]
    prompt: Option<String>,
    /// 只握手并打印能力，不建会话
    #[arg(long, conflicts_with = "prompt")]
    probe: bool,
}

struct Launch {
    command: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    cwd: PathBuf,
    settings: Settings,
}

struct Settings {
    create_timeout: Duration,
    set_timeout: Duration,
    cancel_grace: Duration,
    permission_timeout: Duration,
    shutdown_grace: Duration,
    auth_timeout: Duration,
    load_timeout: Duration,
    auth_method: Option<String>,
    max_concurrent_turns: usize,
    replay_max_events: usize,
    replay_max_bytes: usize,
    blob_max_bytes: u64,
    blob_cache_bytes: usize,
    disabled: BTreeSet<String>,
    hints: Hints,
    session_list: SessionListSource,
    session_restore: SessionRestore,
    session_list_cwd: bool,
    title_sync: bool,
    catalog_probe: bool,
}

impl Settings {
    /// 与画像、CLI 覆盖项合并后的生效值；上限为 0 会让回放恒空、图片被静默丢弃
    fn check_limits(&self) -> Result<(), String> {
        if self.replay_max_events == 0 {
            return Err("replay_max_events must be greater than zero".to_owned());
        }
        if self.replay_max_bytes == 0 {
            return Err("replay_max_bytes must be greater than zero".to_owned());
        }
        if self.blob_max_bytes == 0 {
            return Err("blob_max_bytes must be greater than zero".to_owned());
        }
        if self.blob_cache_bytes == 0 {
            return Err("blob_cache_bytes must be greater than zero".to_owned());
        }
        Ok(())
    }
}

fn main() {
    let args = Args::parse();
    if let Err(error) = dispatch(args) {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn dispatch(args: Args) -> Result<(), String> {
    let launch = resolve_launch(&args)?;
    if args.logout {
        return run_logout(&launch);
    }
    if args.serve {
        return run_serve(launch);
    }
    run_probe(&args, launch)
}

fn resolve_launch(args: &Args) -> Result<Launch, String> {
    let (profile, base) = match &args.profile {
        Some(path) => (
            Profile::load(path)?,
            path.parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf(),
        ),
        None => (Profile::default(), PathBuf::from(".")),
    };
    let mut command = args
        .agent
        .clone()
        .or_else(|| profile.agent.command.clone())
        .ok_or_else(|| {
            "missing agent command: pass `--agent <command>` or set `[agent] command`".to_owned()
        })?;
    // 画像里的相对脚本路径以画像目录为基准；裸命令仍走 PATH。
    // 必须绝对化：子进程的 cwd 不是解析基准
    if command.contains('/') || command.contains('\\') {
        let path = PathBuf::from(&command);
        if path.is_relative() {
            let joined = std::path::absolute(base.join(path))
                .map_err(|error| format!("invalid agent command {command}: {error}"))?;
            command = joined.to_string_lossy().into_owned();
        }
    }
    let agent_args = if args.agent_args.is_empty() {
        profile.agent.args.clone()
    } else {
        args.agent_args.clone()
    };
    let cwd = match (&args.cwd, &profile.agent.cwd) {
        (Some(cwd), _) => resolve_cwd(&PathBuf::from("."), cwd.clone()),
        (None, Some(cwd)) => resolve_cwd(&base, cwd.clone()),
        (None, None) => resolve_cwd(&PathBuf::from("."), PathBuf::from(".")),
    }?;
    let env = profile
        .agent
        .env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let settings = resolve_settings(args, &profile)?;
    Ok(Launch {
        command,
        args: agent_args,
        env,
        cwd,
        settings,
    })
}

fn resolve_settings(args: &Args, profile: &Profile) -> Result<Settings, String> {
    let timeouts = &profile.timeouts;
    let limits = &profile.limits;
    let mut disabled: BTreeSet<String> = profile.capabilities.disable.iter().cloned().collect();
    disabled.extend(args.disable_capability.iter().cloned());
    let settings = Settings {
        create_timeout: duration_ms(pick(
            args.create_timeout_ms,
            timeouts.create_ms,
            CREATE_TIMEOUT_MS,
        )),
        set_timeout: duration_ms(pick(args.set_timeout_ms, timeouts.set_ms, SET_TIMEOUT_MS)),
        cancel_grace: duration_ms(pick(
            args.cancel_grace_ms,
            timeouts.cancel_grace_ms,
            CANCEL_GRACE_MS,
        )),
        permission_timeout: duration_ms(pick(
            args.permission_timeout_ms,
            timeouts.permission_ms,
            PERMISSION_TIMEOUT_MS,
        )),
        shutdown_grace: duration_ms(pick(
            args.shutdown_grace_ms,
            timeouts.shutdown_grace_ms,
            SHUTDOWN_GRACE_MS,
        )),
        auth_timeout: duration_ms(pick(
            args.auth_timeout_ms,
            timeouts.auth_ms,
            AUTH_TIMEOUT_MS,
        )),
        load_timeout: duration_ms(pick(
            args.load_timeout_ms,
            timeouts.load_ms,
            LOAD_TIMEOUT_MS,
        )),
        auth_method: args
            .auth_method
            .clone()
            .or_else(|| profile.auth.method.clone()),
        max_concurrent_turns: pick(
            args.max_concurrent_turns,
            limits.max_concurrent_turns,
            DEFAULT_MAX_CONCURRENT_TURNS,
        ) as usize,
        replay_max_events: pick(
            args.replay_max_events,
            limits.replay_max_events,
            REPLAY_MAX_EVENTS,
        ),
        replay_max_bytes: pick(
            args.replay_max_bytes,
            limits.replay_max_bytes,
            REPLAY_MAX_BYTES,
        ),
        blob_max_bytes: pick(args.blob_max_bytes, limits.blob_max_bytes, BLOB_MAX_BYTES),
        blob_cache_bytes: pick(
            args.blob_cache_bytes,
            limits.blob_cache_bytes.map(|value| value as usize),
            BLOB_CACHE_BYTES,
        ),
        disabled,
        hints: Hints {
            model: profile.catalog.model_option.clone(),
            mode: profile.catalog.mode_option.clone(),
            effort: profile.catalog.effort_option.clone(),
        },
        session_list: pick(
            args.session_list,
            profile.session.list,
            SessionListSource::Acp,
        ),
        session_restore: pick(
            args.session_restore,
            profile.session.restore,
            SessionRestore::Auto,
        ),
        session_list_cwd: pick(args.session_list_cwd, profile.session.list_cwd, true),
        title_sync: profile.title.sync.unwrap_or(true),
        catalog_probe: !args.no_catalog_probe && profile.catalog.probe.unwrap_or(true),
    };
    settings.check_limits()?;
    Ok(settings)
}

fn pick<T: Copy>(cli: Option<T>, profile: Option<T>, default: T) -> T {
    cli.or(profile).unwrap_or(default)
}

fn duration_ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn run_serve(launch: Launch) -> Result<(), String> {
    let settings = launch.settings;
    if let Some(method) = &settings.auth_method {
        eprintln!(
            "[acp] ignoring --auth-method `{method}` in serve mode; run once with --probe to log in"
        );
    }
    let cwd = launch.cwd.clone();
    let spec = SpawnSpec {
        command: launch.command,
        args: launch.args,
        cwd: Some(cwd.clone()),
        env: launch.env,
    };
    adapter::serve(Config {
        spec,
        cwd,
        create_timeout: settings.create_timeout,
        set_timeout: settings.set_timeout,
        cancel_grace: settings.cancel_grace,
        permission_timeout: settings.permission_timeout,
        shutdown_grace: settings.shutdown_grace,
        load_timeout: settings.load_timeout,
        max_concurrent_turns: settings.max_concurrent_turns,
        replay_max_events: settings.replay_max_events,
        replay_max_bytes: settings.replay_max_bytes,
        blob_max_bytes: settings.blob_max_bytes,
        blob_cache_bytes: settings.blob_cache_bytes,
        disabled_capabilities: settings.disabled,
        catalog_hints: settings.hints,
        session_list: settings.session_list,
        session_restore: settings.session_restore,
        session_list_cwd: settings.session_list_cwd,
        title_sync: settings.title_sync,
        catalog_probe: settings.catalog_probe,
    })
    .map_err(|error| error.to_string())
}

fn run_logout(launch: &Launch) -> Result<(), String> {
    let (conn, _incoming) = connect(launch)?;
    init::initialize(&conn, "acp2rsjp", env!("CARGO_PKG_VERSION"))
        .map_err(|error| format!("handshake failed: {error}"))?;
    session::logout(&conn, launch.settings.auth_timeout)
        .map_err(|error| format!("logout failed: {error}"))?;
    println!("logged out");
    conn.kill();
    Ok(())
}

fn run_probe(args: &Args, launch: Launch) -> Result<(), String> {
    let (conn, incoming) = connect(&launch)?;
    let (response, raw) = init::initialize_raw(&conn, "acp2rsjp", env!("CARGO_PKG_VERSION"))
        .map_err(|error| format!("handshake failed: {error}"))?;
    if let Some(method) = &launch.settings.auth_method {
        session::authenticate(&conn, method, launch.settings.auth_timeout)
            .map_err(|error| format!("authentication failed: {error}"))?;
        println!("authenticated: {method}");
    }

    println!("protocol: {}", response.protocol_version);
    if let Some(info) = &response.agent_info {
        println!("agent: {} {}", info.name, info.version);
    }
    if response.auth_methods.is_empty() {
        println!("auth methods: none");
    } else {
        println!("auth methods: {}", response.auth_methods.len());
        for method in &response.auth_methods {
            println!("  {}", method_id(method));
        }
    }
    let capabilities = raw.get("agentCapabilities").cloned().unwrap_or(Value::Null);
    println!(
        "capabilities: {}",
        serde_json::to_string_pretty(&capabilities)
            .unwrap_or_else(|_| "<unserializable>".to_owned())
    );

    if args.probe {
        conn.kill();
        return Ok(());
    }

    let created = session::new_session(&conn, &launch.cwd, Vec::new())
        .map_err(|error| format!("session/new failed: {error}"))?;
    println!("session: {}", created.session_id);
    if let Some(modes) = &created.modes {
        println!("modes: current={}", modes.current_mode_id);
        for mode in &modes.available_modes {
            println!("  {} ({})", mode.name, mode.id);
        }
    }
    if let Some(options) = &created.config_options {
        println!("config options: {}", options.len());
        for option in options {
            println!("  {} ({})", option.name, option.id);
        }
    }

    let Some(prompt) = args.prompt.clone() else {
        conn.kill();
        return Ok(());
    };

    let blocks = vec![session::text_prompt(&prompt)];
    let prompt_session = created.session_id.clone();
    let prompt_conn = conn.clone();
    let (done_tx, done_rx) = channel();
    thread::spawn(move || {
        let outcome = session::prompt(
            &prompt_conn,
            &prompt_session,
            blocks,
            session::PROMPT_TIMEOUT,
        );
        let _ = done_tx.send(outcome);
    });

    let mut outcome = None;
    loop {
        match incoming.recv_timeout(Duration::from_millis(50)) {
            Ok(message) => apply(&conn, message),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if outcome.is_none()
            && let Ok(result) = done_rx.try_recv()
        {
            outcome = Some(result);
        }
        if outcome.is_some() {
            // 响应可能先于最后几条通知到达：先排空再收尾
            while let Ok(message) = incoming.try_recv() {
                apply(&conn, message);
            }
            break;
        }
    }

    match outcome {
        Some(Ok(response)) => {
            println!(
                "stop reason: {}",
                serde_json::to_value(response.stop_reason)
                    .map(|value| value.to_string())
                    .unwrap_or_else(|_| "<unknown>".to_owned())
            );
            println!("done");
        }
        Some(Err(error)) => return Err(format!("session/prompt failed: {error}")),
        None => return Err("agent connection closed before the turn finished".to_owned()),
    }

    conn.kill();
    Ok(())
}

fn method_id(method: &agent_client_protocol_schema::v1::AuthMethod) -> String {
    match method {
        agent_client_protocol_schema::v1::AuthMethod::Agent(method) => {
            format!("{} ({})", method.id, method.name)
        }
        _ => "<terminal>".to_owned(),
    }
}

fn connect(launch: &Launch) -> Result<(Connection, Receiver<Incoming>), String> {
    let spec = SpawnSpec {
        command: launch.command.clone(),
        args: launch.args.clone(),
        cwd: Some(launch.cwd.clone()),
        env: launch.env.clone(),
    };
    Connection::connect(&spec).map_err(|error| error.to_string())
}

fn resolve_cwd(base: &Path, cwd: PathBuf) -> Result<PathBuf, String> {
    let path = if cwd.is_absolute() {
        cwd
    } else {
        base.join(cwd)
    };
    let path = std::path::absolute(&path)
        .map_err(|error| format!("invalid cwd {}: {error}", path.display()))?;
    if !path.is_dir() {
        return Err(format!("invalid cwd {}: not a directory", path.display()));
    }
    Ok(path)
}

fn apply(conn: &Connection, message: Incoming) {
    match message {
        Incoming::Notification { method, params } => handle_notification(&method, &params),
        Incoming::Request { id, method, params } => handle_request(conn, &id, &method, &params),
        Incoming::Malformed(message) => eprintln!("[frame] {message}"),
        Incoming::Marker(_) => {}
    }
}

fn handle_notification(method: &str, params: &Value) {
    if method != "session/update" {
        println!("[notification] {method} {params}");
        return;
    }
    match update::parse(params) {
        Ok(notification) => println!(
            "[{}] {}",
            kind_label(notification.kind),
            summarize(&notification.update)
        ),
        Err(error) => eprintln!("[update] invalid params: {error}"),
    }
}

fn handle_request(
    conn: &Connection,
    id: &agent_client_protocol_schema::v1::RequestId,
    method: &str,
    params: &Value,
) {
    match method {
        "session/request_permission" => {
            let title = params
                .get("toolCall")
                .and_then(|value| value.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("permission");
            let options = params
                .get("options")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            println!("[permission] {title} ({} options)", options.len());

            let allow = options
                .iter()
                .find(|option| permission_kind(option) == Some("allow_once"))
                .or_else(|| {
                    options.iter().find(|option| {
                        permission_kind(option).is_some_and(|kind| kind.starts_with("allow"))
                    })
                });
            let selected = allow.and_then(|option| {
                let option_id = option.get("optionId").and_then(Value::as_str)?;
                let kind = permission_kind(option).unwrap_or("allow");
                println!("[permission] auto-select {option_id} ({kind})");
                Some(option_id)
            });
            let result = match selected {
                Some(option_id) => acp::answer::permission_selected(conn, id, option_id),
                None => acp::answer::permission_cancelled(conn, id),
            };
            if let Err(error) = result {
                eprintln!("[permission] respond failed: {error}");
            }
        }
        "elicitation/create" => {
            println!("[elicitation] decline");
            if let Err(error) = acp::answer::elicitation_decline(conn, id) {
                eprintln!("[elicitation] respond failed: {error}");
            }
        }
        other => {
            println!("[request] {other} (rejected)");
            let _ = acp::answer::method_not_found(conn, id, other);
        }
    }
}

fn permission_kind(option: &Value) -> Option<&str> {
    option.get("kind").and_then(Value::as_str)
}

fn kind_label(kind: update::UpdateKind) -> &'static str {
    match kind {
        update::UpdateKind::UserMessage => "user_message",
        update::UpdateKind::AgentMessage => "message",
        update::UpdateKind::AgentThought => "thought",
        update::UpdateKind::ToolCall => "tool_call",
        update::UpdateKind::ToolCallUpdate => "tool_update",
        update::UpdateKind::Plan => "plan",
        update::UpdateKind::PlanUpdate => "plan_update",
        update::UpdateKind::PlanRemoved => "plan_removed",
        update::UpdateKind::AvailableCommands => "commands",
        update::UpdateKind::CurrentMode => "mode",
        update::UpdateKind::ConfigOption => "config",
        update::UpdateKind::SessionInfo => "session_info",
        update::UpdateKind::Usage => "usage",
        update::UpdateKind::Notice => "notice",
        update::UpdateKind::Compaction => "compaction",
        update::UpdateKind::CompactionSummary => "compaction_summary",
        update::UpdateKind::Subagent => "subagent",
        update::UpdateKind::SessionMessage => "session_message",
        update::UpdateKind::SessionMessageChunk => "session_message_chunk",
        update::UpdateKind::Other => "other",
    }
}

fn summarize(update: &agent_client_protocol_schema::v1::SessionUpdate) -> String {
    match update {
        agent_client_protocol_schema::v1::SessionUpdate::AgentMessageChunk(chunk) => {
            content_text(&chunk.content)
        }
        agent_client_protocol_schema::v1::SessionUpdate::AgentThoughtChunk(chunk) => {
            content_text(&chunk.content)
        }
        agent_client_protocol_schema::v1::SessionUpdate::ToolCall(call) => {
            format!("{} [{:?}]", call.title, call.status)
        }
        agent_client_protocol_schema::v1::SessionUpdate::ToolCallUpdate(call) => {
            format!("{}", call.tool_call_id)
        }
        other => serde_json::to_value(other)
            .map(|value| value.to_string())
            .unwrap_or_else(|_| "<unserializable>".to_owned()),
    }
}

fn content_text(content: &agent_client_protocol_schema::v1::ContentBlock) -> String {
    match content {
        agent_client_protocol_schema::v1::ContentBlock::Text(text) => text.text.clone(),
        other => serde_json::to_value(other)
            .map(|value| value.to_string())
            .unwrap_or_else(|_| "<content>".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_limit_is_rejected() {
        let args = Args::parse_from(["acp2rsjp", "--blob-max-bytes", "0"]);
        let Err(error) = resolve_settings(&args, &Profile::default()) else {
            panic!("CLI zero cap accepted");
        };
        assert!(error.contains("blob_max_bytes"), "{error}");

        let mut profile = Profile::default();
        profile.limits.replay_max_events = Some(0);
        let Err(error) = resolve_settings(&Args::parse_from(["acp2rsjp"]), &profile) else {
            panic!("profile zero cap accepted");
        };
        assert!(error.contains("replay_max_events"), "{error}");
    }
}
