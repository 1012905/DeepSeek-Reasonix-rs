//! 阻塞的 ACP 控制调用放到工作线程
//!
//! 提示可能跑几十分钟，由每次回合自己的线程持有；历史回放也要跑满 load 预算，
//! 启动探测可能卡在慢 agent 上，都不能挡住控制调用

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use agent_client_protocol_schema::v1::{
    ContentBlock, ImageContent, LoadSessionResponse, McpServer, NewSessionResponse, PromptResponse,
    ResumeSessionResponse, SessionConfigOption, SessionId, SessionInfo, SessionModeState,
};

use crate::acp::{Connection, Error, session};
use crate::bridge::catalog::{self, Category, Hints, Target};

use super::Msg;

/// 改名是装饰性同步，不能长时间占住控制面线程
const TITLE_TIMEOUT: Duration = Duration::from_secs(3);

/// 建会话后应用会话级选择至少要留出的余量；不够就不再尝试
const MIN_OVERRIDE: Duration = Duration::from_millis(200);

/// agent 给的游标翻页上限；防止异常 agent 让控制面线程打转
const LIST_MAX_PAGES: usize = 5;
/// 一次列表最多带多少条；超过就不再翻页
const LIST_MAX_SESSIONS: usize = 500;

/// 建会话时要应用的选择项；集中传，省得 `create` 的参数排成长队
#[derive(Debug, Clone, Default)]
pub(crate) struct Overrides {
    pub(crate) model: Option<String>,
    pub(crate) agent: Option<String>,
    pub(crate) effort: Option<String>,
}

pub(crate) enum Job {
    NewSession {
        cwd: PathBuf,
        overrides: Overrides,
        timeout: Duration,
        /// 会话级 MCP 集合；`session/new` 一次带下去，建完不能再改
        mcp: Vec<McpServer>,
    },
    /// 启动探测：用临时会话读取会话级目录
    ProbeCatalog {
        cwd: PathBuf,
        timeout: Duration,
    },
    /// 探测会话直接当首个真实会话：在它上面应用 launchpad 选好的项
    AdoptProbe {
        response: NewSessionResponse,
        overrides: Overrides,
        timeout: Duration,
    },
    /// 取 agent 的持久会话列表；翻页共用前端列表的 deadline
    /// `cwd` 为 `None` 表示不下发过滤条件（有 agent 的游标不能与 cwd 同时出现）
    ListSessions {
        cwd: Option<PathBuf>,
        deadline: Instant,
    },
    /// 恢复已经存在的会话上下文，不回放历史
    Resume {
        acp_session: String,
        cwd: PathBuf,
        /// 前端的会话级 MCP 集合；恢复后仍要连同一批
        mcp: Vec<McpServer>,
        deadline: Instant,
    },
    /// 恢复会话并回放全部历史；回放走入站通知
    Load {
        acp_session: String,
        cwd: PathBuf,
        /// 前端的会话级 MCP 集合；恢复后仍要连同一批
        mcp: Vec<McpServer>,
        deadline: Instant,
    },
    Close {
        acp_session: String,
    },
    Delete {
        acp_session: String,
    },
    SetMode {
        acp_session: String,
        mode: String,
    },
    SetConfig {
        acp_session: String,
        option: String,
        value: String,
    },
    SetTitle {
        acp_session: String,
        title: String,
    },
}

/// 历史回放的成品：load 响应里的会话状态，加上入站标记
pub(crate) struct Restored {
    pub(crate) modes: Option<SessionModeState>,
    /// 响应没带配置项时保持 `None`：回放里已经学到的目录不能被空表盖掉
    pub(crate) options: Option<Vec<SessionConfigOption>>,
    pub(crate) marker: u64,
}

/// 建会话的成品：原始响应，加上确实生效的覆盖项
pub(crate) struct Created {
    pub(crate) response: NewSessionResponse,
    pub(crate) applied: Vec<(Target, String)>,
}

pub(crate) enum JobResult {
    NewSession(Result<Created, Error>),
    /// 启动探测会话的 `session/new` 响应
    Probe(Result<NewSessionResponse, Error>),
    /// agent 的持久会话；顺序由 agent 给
    List(Result<Vec<SessionInfo>, Error>),
    /// 会话已恢复到可继续提示的状态，带回模式与配置项
    Resume(Result<ResumeSessionResponse, Error>),
    /// 历史已回放；带上标记与 load 响应里的目录
    Load(Result<Restored, Error>),
    /// 提示响应与它的入站标记；错误没有标记
    Prompt(Result<PromptResponse, Error>, u64),
    Done(Result<(), Error>),
    /// agent 规范化后的标题
    Title(Result<String, Error>),
}

pub(crate) fn spawn(
    conn: Connection,
    jobs: Receiver<(u64, Job)>,
    tx: Sender<Msg>,
    hints: Hints,
) -> JoinHandle<()> {
    thread::spawn(move || {
        for (id, job) in jobs {
            // 回放可能占满 load 预算、探测可能卡在慢 agent 上：丢进独立线程，别让建会话、切换与列表排在他们后面
            if matches!(&job, Job::Load { .. } | Job::ProbeCatalog { .. }) {
                let conn = conn.clone();
                let tx = tx.clone();
                let hints = hints.clone();
                thread::spawn(move || {
                    let result = run(&conn, job, &hints);
                    let _ = tx.send(Msg::JobDone(id, result));
                });
                continue;
            }
            let result = run(&conn, job, &hints);
            if tx.send(Msg::JobDone(id, result)).is_err() {
                break;
            }
        }
    })
}

/// 一个提示调用；由回合线程直接调用，结束后把结果送回主循环
pub(crate) fn run_prompt(
    conn: &Connection,
    acp_session: &str,
    text: String,
    images: Vec<ImageContent>,
) -> JobResult {
    let mut blocks = Vec::with_capacity(images.len() + 1);
    blocks.push(session::text_prompt(&text));
    blocks.extend(images.into_iter().map(ContentBlock::Image));
    match session::prompt_marked(
        conn,
        &SessionId::new(acp_session),
        blocks,
        session::PROMPT_TIMEOUT,
    ) {
        Ok((response, token)) => JobResult::Prompt(Ok(response), token),
        Err(error) => JobResult::Prompt(Err(error), 0),
    }
}

fn run(conn: &Connection, job: Job, hints: &Hints) -> JobResult {
    match job {
        Job::NewSession {
            cwd,
            overrides,
            timeout,
            mcp,
        } => JobResult::NewSession(create(conn, &cwd, overrides, timeout, mcp, hints)),
        Job::ProbeCatalog { cwd, timeout } => JobResult::Probe(session::new_session_with_timeout(
            conn,
            &cwd,
            Vec::new(),
            timeout,
        )),
        Job::AdoptProbe {
            response,
            overrides,
            timeout,
        } => JobResult::NewSession(Ok(apply_overrides(
            conn,
            response,
            overrides,
            Instant::now() + timeout,
            hints,
        ))),
        Job::ListSessions { cwd, deadline } => {
            JobResult::List(list(conn, cwd.as_deref(), deadline))
        }
        Job::Resume {
            acp_session,
            cwd,
            mcp,
            deadline,
        } => JobResult::Resume(resume(conn, &acp_session, &cwd, mcp, deadline)),
        Job::Load {
            acp_session,
            cwd,
            mcp,
            deadline,
        } => JobResult::Load(load(conn, &acp_session, &cwd, mcp, deadline)),
        Job::Close { acp_session } => {
            JobResult::Done(session::close_session(conn, &SessionId::new(acp_session)))
        }
        Job::Delete { acp_session } => {
            JobResult::Done(session::delete_session(conn, &SessionId::new(acp_session)))
        }
        Job::SetMode { acp_session, mode } => JobResult::Done(session::set_mode(
            conn,
            &SessionId::new(acp_session),
            &mode,
            session::CALL_TIMEOUT,
        )),
        Job::SetConfig {
            acp_session,
            option,
            value,
        } => JobResult::Done(session::set_config_option(
            conn,
            &SessionId::new(acp_session),
            &option,
            &value,
            session::CALL_TIMEOUT,
        )),
        Job::SetTitle { acp_session, title } => JobResult::Title(session::set_title(
            conn,
            &SessionId::new(acp_session),
            &title,
            TITLE_TIMEOUT,
        )),
    }
}

/// agent 的持久会话；上游分页就跟着游标翻完，但共用调用方的 deadline
fn list(
    conn: &Connection,
    cwd: Option<&Path>,
    deadline: Instant,
) -> Result<Vec<SessionInfo>, Error> {
    let mut sessions = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..LIST_MAX_PAGES {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Error::Timeout("session/list".to_owned()));
        }
        let page = session::list_sessions_with_timeout(conn, cwd, cursor.as_deref(), remaining)?;
        sessions.extend(page.sessions);
        let Some(next) = page.next_cursor else {
            return Ok(sessions);
        };
        if sessions.len() >= LIST_MAX_SESSIONS {
            break;
        }
        cursor = Some(next);
    }
    eprintln!(
        "[acp] session list stopped early at {} entries; the agent had more pages",
        sessions.len()
    );
    Ok(sessions)
}

/// 回放全部历史；响应里的 modes/configOptions 是 agent 恢复后的当前值
fn load(
    conn: &Connection,
    acp_session: &str,
    cwd: &Path,
    mcp: Vec<McpServer>,
    deadline: Instant,
) -> Result<Restored, Error> {
    let left = deadline.saturating_duration_since(Instant::now());
    let (value, marker) =
        session::load_session(conn, &SessionId::new(acp_session), cwd, mcp, left)?;
    // 响应形状不对不该让整次回放失败：目录只用于展示与校验
    let response: LoadSessionResponse = serde_json::from_value(value).unwrap_or_default();
    Ok(Restored {
        modes: response.modes,
        options: response.config_options,
        marker,
    })
}

/// 恢复会话上下文；用剩余预算，别把控制面线程拖过 deadline
fn resume(
    conn: &Connection,
    acp_session: &str,
    cwd: &Path,
    mcp: Vec<McpServer>,
    deadline: Instant,
) -> Result<ResumeSessionResponse, Error> {
    let left = deadline.saturating_duration_since(Instant::now());
    session::resume_session(conn, &SessionId::new(acp_session), cwd, mcp, left)
}

/// 建会话并在同一个预算内应用 launchpad 选好的模型/agent/等级
fn create(
    conn: &Connection,
    cwd: &Path,
    overrides: Overrides,
    timeout: Duration,
    mcp: Vec<McpServer>,
    hints: &Hints,
) -> Result<Created, Error> {
    let deadline = Instant::now() + timeout;
    let response = session::new_session_with_timeout(conn, cwd, mcp, timeout)?;
    Ok(apply_overrides(conn, response, overrides, deadline, hints))
}

/// 建会话与探测会话接手共用：在 `session/new` 应答上应用模型/agent/等级
fn apply_overrides(
    conn: &Connection,
    response: NewSessionResponse,
    overrides: Overrides,
    deadline: Instant,
    hints: &Hints,
) -> Created {
    let Overrides {
        model,
        agent,
        effort,
    } = overrides;
    let sid = response.session_id.clone();
    let mut modes = response.modes.clone();
    let mut options = response.config_options.clone().unwrap_or_default();
    catalog::normalize(&mut options, hints);
    let mut applied = Vec::new();

    let mut apply = |target: Target, value: String| {
        let left = deadline.saturating_duration_since(Instant::now());
        if left < MIN_OVERRIDE {
            eprintln!("[acp] skipping {target:?} override: create budget exhausted");
            return;
        }
        let result = match target {
            Target::Agent if modes.is_some() => session::set_mode(conn, &sid, &value, left),
            Target::Agent | Target::Model | Target::Effort => {
                let category = match target {
                    Target::Agent => Category::Mode,
                    Target::Model => Category::Model,
                    Target::Effort => Category::ThoughtLevel,
                };
                let Some(option) = catalog::find(&options, category) else {
                    eprintln!("[acp] skipping {target:?} override: agent has no such option");
                    return;
                };
                if !catalog::accepts(option, &value) {
                    eprintln!("[acp] skipping {target:?} override: `{value}` not offered");
                    return;
                }
                session::set_config_option(conn, &sid, &option.id.to_string(), &value, left)
            }
        };
        match result {
            Ok(()) => {
                catalog::apply_current(&mut modes, &mut options, target, &value);
                applied.push((target, value));
            }
            Err(error) => eprintln!("[acp] {target:?} override failed: {error}"),
        }
    };

    if let Some(value) = model {
        apply(Target::Model, value);
    }
    if let Some(value) = agent {
        apply(Target::Agent, value);
    }
    if let Some(value) = effort {
        apply(Target::Effort, value);
    }

    Created { response, applied }
}
