//! 启动目录探测：ACP 只有会话级目录，借一个临时会话提前给落地页提供模型与 agent
//!
//! 探测在收到前端的 `initialize` 后异步开跑，不阻塞握手和首个 `session.create`。
//! 有 `session/delete` 能力的 agent 看完目录就删掉探测会话；没有的留着，等首个
//! 条件一致的 `session.create` 直接接手，避免每启动一次就在 agent 侧留一个空会话

use std::time::{Duration, Instant};

use agent_client_protocol_schema::v1::{NewSessionResponse, SessionUpdate};

use crate::acp::Error as AcpError;
use crate::bridge::catalog;
use crate::protocol::{caps, is_disabled};

use super::Server;
use super::jobs::Job;
use super::state::Probe;

/// 初始应答没报模型时，等 agent 通过 `config_option_update` 补报的宽限
const PROBE_GRACE: Duration = Duration::from_secs(5);

impl Server {
    /// 建一个临时 ACP 会话读会话级目录
    pub(super) fn start_catalog_probe(&mut self) {
        if is_disabled(&self.disabled, caps::MODELS_LIST)
            && is_disabled(&self.disabled, caps::AGENTS_LIST)
        {
            return;
        }
        self.next_job += 1;
        let job = self.next_job;
        let timeout = self.create_timeout;
        if self
            .control
            .send((
                job,
                Job::ProbeCatalog {
                    cwd: self.cwd.clone(),
                    timeout,
                },
            ))
            .is_err()
        {
            eprintln!("[acp] catalog probe skipped: ACP control worker is not running");
        }
    }

    pub(super) fn on_probe_done(&mut self, result: Result<NewSessionResponse, AcpError>) {
        let mut response = match result {
            Ok(response) => response,
            Err(error) => {
                eprintln!("[acp] catalog probe skipped: {error}");
                return;
            }
        };
        if let Some(options) = response.config_options.as_mut() {
            catalog::normalize(options, &self.catalog_hints);
        }
        let acp = response.session_id.to_string();
        let directory = catalog::build(
            response.modes.as_ref(),
            response.config_options.as_deref().unwrap_or_default(),
        );
        let deadline = directory
            .models
            .is_empty()
            .then(|| Instant::now() + PROBE_GRACE);
        self.state.probe = Some(Probe {
            acp: acp.clone(),
            cwd: self.cwd.clone(),
            response,
            deadline,
        });
        self.seed_probe_catalog();
        if deadline.is_none() {
            self.finish_probe(&acp);
        }
    }

    /// 探测会话的入站更新：有的 agent 建完会话才通过 `config_option_update` 补报模型
    pub(super) fn on_probe_update(&mut self, acp_session: &str, update: SessionUpdate) {
        let SessionUpdate::ConfigOptionUpdate(update) = update else {
            return;
        };
        let Some(probe) = self.state.probe.as_mut() else {
            return;
        };
        if probe.acp != acp_session {
            return;
        }
        let mut options = update.config_options;
        catalog::normalize(&mut options, &self.catalog_hints);
        probe.response.config_options = Some(options);
        let directory = catalog::build(
            probe.response.modes.as_ref(),
            probe.response.config_options.as_deref().unwrap_or_default(),
        );
        let has_models = !directory.models.is_empty();
        if has_models {
            probe.deadline = None;
        }
        let acp = acp_session.to_owned();
        self.seed_probe_catalog();
        if has_models {
            self.finish_probe(&acp);
        }
    }

    /// 宽限到点：按现有目录收尾，不再等补报
    pub(super) fn expire_probe(&mut self) {
        let Some(probe) = self.state.probe.as_ref() else {
            return;
        };
        let Some(deadline) = probe.deadline else {
            return;
        };
        if deadline > Instant::now() {
            return;
        }
        let acp = probe.acp.clone();
        self.seed_probe_catalog();
        self.finish_probe(&acp);
    }

    /// 把探测会话当前的 modes/configOptions 落成全局目录；真实会话已当来源时不抢
    fn seed_probe_catalog(&mut self) {
        if self.state.catalog_session.is_some() {
            return;
        }
        let Some(probe) = self.state.probe.as_ref() else {
            return;
        };
        let directory = catalog::build(
            probe.response.modes.as_ref(),
            probe.response.config_options.as_deref().unwrap_or_default(),
        );
        if directory.has_options() && self.state.catalog.as_ref() != Some(&directory) {
            self.state.catalog = Some(directory);
            self.upgrade_catalog_capabilities();
        }
    }

    /// 探测结束：有 delete 能力就删掉临时会话；没有的留着给首个真实会话接手
    fn finish_probe(&mut self, acp: &str) {
        let matches = self
            .state
            .probe
            .as_mut()
            .is_some_and(|probe| probe.acp == acp);
        if !matches {
            return;
        }
        if let Some(probe) = self.state.probe.as_mut() {
            probe.deadline = None;
        }
        if self.acp_caps.delete {
            self.state.probe = None;
            self.request_delete(acp);
        }
    }
}
