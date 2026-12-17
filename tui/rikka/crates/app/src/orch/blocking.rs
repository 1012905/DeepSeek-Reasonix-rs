//! 阻塞窗口：阻塞返回的工具结果未定时，扣住发起会话的注入，结果齐了一次交付
//!
//! 窗口按发起会话开：本批的派遣受理打开窗口，期间到达的事件与后续结果都
//! 进队列；最后一条派遣结果到达时窗口关闭，结果与队列一起交给投递端
//!
//! 窗口之外还有一种扣留：会话正跑着一回合时到达的注入也先攒着（`held`），
//! 等本回合收尾随回灌一起交付。回合中间插进去的提示词会排在回灌前面，模型
//! 看不到自己刚发起的那批调用的结果

use std::collections::{BTreeMap, BTreeSet};

use tui_model::SessionId;
use tui_orch::SpawnId;
use tui_shell::{HostCallResult, Shell};

use crate::orch::host::{OrchHost, OrchNotice};

/// 关闭的窗口：结果与期间扣住的注入，由投递端合成一条提示词
pub(crate) struct Closed {
    pub results: Vec<HostCallResult>,
    pub events: Vec<OrchNotice>,
}

/// 发起会话 → 窗口
#[derive(Default)]
pub(crate) struct Blocking {
    windows: BTreeMap<SessionId, Window>,
    /// 回合在跑时到达的注入，等本回合回灌一起交付
    held: BTreeMap<SessionId, Vec<OrchNotice>>,
}

#[derive(Default)]
struct Window {
    /// 未完成的派遣；全部到达才关闭窗口
    open: BTreeSet<SpawnId>,
    /// 已就绪、等一起交付的结果
    results: Vec<HostCallResult>,
    /// 被扣住的注入，保持到达顺序
    events: Vec<OrchNotice>,
}

impl Blocking {
    /// 本批有阻塞调用：未完成的派遣与立即就绪的结果一起进窗口
    pub fn open(
        &mut self,
        session: &SessionId,
        spawns: Vec<SpawnId>,
        results: Vec<HostCallResult>,
    ) {
        let window = self.windows.entry(session.clone()).or_default();
        window.open.extend(spawns);
        window.results.extend(results);
    }

    pub fn is_open(&self, session: &SessionId) -> bool {
        self.windows.contains_key(session)
    }

    /// 窗口开着：结果不进回灌，先攒着
    pub fn push_results(&mut self, session: &SessionId, results: Vec<HostCallResult>) {
        if let Some(window) = self.windows.get_mut(session) {
            window.results.extend(results);
        }
    }

    /// 窗口开着：注入先扣住
    pub fn enqueue(&mut self, session: &SessionId, notice: OrchNotice) {
        if let Some(window) = self.windows.get_mut(session) {
            window.events.push(notice);
        }
    }

    /// 回合在跑：注入先扣住，等本回合的回灌一起交付
    pub fn hold(&mut self, session: &SessionId, notice: OrchNotice) {
        self.held.entry(session.clone()).or_default().push(notice);
    }

    /// 取走扣住的注入；没有就返回空
    pub fn take_held(&mut self, session: &SessionId) -> Vec<OrchNotice> {
        self.held.remove(session).unwrap_or_default()
    }

    /// 还扣着注入的会话；投递端据此判断能不能放行
    pub fn held_sessions(&self) -> Vec<SessionId> {
        self.held.keys().cloned().collect()
    }

    /// 这条派遣是否属于当前窗口；打断或过期派遣的迟到结果不算
    pub fn owns(&self, session: &SessionId, spawn: SpawnId) -> bool {
        self.windows
            .get(session)
            .is_some_and(|window| window.open.contains(&spawn))
    }

    /// 一条派遣结果到达；最后一条到达时吐出整个窗口。不属于当前窗口的
    /// 迟到结果直接丢弃，既不污染窗口也不关窗
    pub fn complete(
        &mut self,
        session: &SessionId,
        spawn: SpawnId,
        result: HostCallResult,
    ) -> Option<Closed> {
        let window = self.windows.get_mut(session)?;
        if !window.open.remove(&spawn) {
            return None;
        }
        window.results.push(result);
        if !window.open.is_empty() {
            return None;
        }
        let window = self.windows.remove(session)?;
        Some(Closed {
            results: window.results,
            events: window.events,
        })
    }

    pub fn forget(&mut self, session: &SessionId) {
        self.windows.remove(session);
        self.held.remove(session);
    }

    /// 用户开口打断：窗口关闭，未定的结果作废；扣住的注入交还调用方放行
    pub fn interrupt(&mut self, session: &SessionId) -> Option<Vec<OrchNotice>> {
        self.windows.remove(session).map(|window| window.events)
    }
}

/// 用户发消息打断阻塞等待：工具结果作废、卡片标未送达，扣住的注入交还调用方，
/// 待消息发出后再放行
pub(crate) fn interrupt(
    shell: &mut Shell,
    orch: &mut OrchHost,
    session: &SessionId,
) -> Option<Vec<OrchNotice>> {
    let mut held = orch.blocking_interrupt(session).unwrap_or_default();
    // 回合扣住的注入也一起放行：用户开口就是新的回合边界
    held.extend(orch.take_held_notices(session));
    shell.cancel_pending_host_calls(session);
    (!held.is_empty()).then_some(held)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_orch::OrchEvent;
    use tui_rcip::{CallResult, Status};

    fn report(id: &str) -> HostCallResult {
        HostCallResult {
            id: id.to_owned(),
            result: CallResult {
                tool: "agent_spawn".to_owned(),
                status: Status::Ok,
                text: "{}".to_owned(),
            },
        }
    }

    fn event(session: &SessionId) -> OrchNotice {
        OrchNotice::Event {
            recipient: session.clone(),
            event: OrchEvent::SessionRemoved {
                session: SessionId::new("s-9"),
            },
        }
    }

    #[test]
    fn a_window_holds_events_until_every_spawn_result_arrives() {
        let session = SessionId::new("parent");
        let mut blocking = Blocking::default();
        blocking.open(
            &session,
            vec![SpawnId::new(0), SpawnId::new(1)],
            vec![report("t-1:0")],
        );
        assert!(blocking.is_open(&session));
        blocking.enqueue(&session, event(&session));
        blocking.push_results(&session, vec![report("t-1:1")]);

        // 还有一条派遣没回来：窗口不关，结果与事件继续攒着
        assert!(
            blocking
                .complete(&session, SpawnId::new(0), report("t-1:2"))
                .is_none()
        );
        assert!(blocking.is_open(&session));

        let closed = blocking
            .complete(&session, SpawnId::new(1), report("t-1:3"))
            .expect("最后一条派遣结果关闭窗口");
        assert!(!blocking.is_open(&session));
        assert_eq!(
            closed
                .results
                .iter()
                .map(|report| report.id.as_str())
                .collect::<Vec<_>>(),
            ["t-1:0", "t-1:1", "t-1:2", "t-1:3"]
        );
        assert_eq!(closed.events.len(), 1);
    }

    #[test]
    fn a_running_turn_holds_notices_until_they_are_taken() {
        let session = SessionId::new("parent");
        let mut blocking = Blocking::default();
        blocking.hold(&session, event(&session));
        blocking.hold(&session, event(&session));
        assert_eq!(blocking.held_sessions(), vec![session.clone()]);

        // 取走时保持到达顺序，取完就不再算扣着
        assert_eq!(blocking.take_held(&session).len(), 2);
        assert!(blocking.held_sessions().is_empty());
        assert!(blocking.take_held(&session).is_empty());
    }

    #[test]
    fn forgetting_a_session_drops_its_held_notices() {
        let session = SessionId::new("parent");
        let mut blocking = Blocking::default();
        blocking.hold(&session, event(&session));
        blocking.forget(&session);
        assert!(blocking.held_sessions().is_empty());
    }

    #[test]
    fn forgetting_a_session_drops_its_window() {
        let session = SessionId::new("parent");
        let mut blocking = Blocking::default();
        blocking.open(&session, vec![SpawnId::new(0)], Vec::new());
        blocking.forget(&session);
        assert!(!blocking.is_open(&session));
        assert!(
            blocking
                .complete(&session, SpawnId::new(0), report("t-1:0"))
                .is_none()
        );
    }

    #[test]
    fn an_interrupt_closes_the_window_and_hands_back_held_events() {
        let session = SessionId::new("parent");
        let mut blocking = Blocking::default();
        blocking.open(&session, vec![SpawnId::new(0)], Vec::new());
        blocking.enqueue(&session, event(&session));
        let held = blocking.interrupt(&session).expect("窗口开着");
        assert_eq!(held.len(), 1);
        assert!(!blocking.is_open(&session));
        // 迟到的派遣结果没有落点：窗口已经没了
        assert!(
            blocking
                .complete(&session, SpawnId::new(0), report("t-1:0"))
                .is_none()
        );
        assert!(blocking.interrupt(&session).is_none());
    }

    #[test]
    fn a_stale_spawn_result_never_joins_a_newer_window() {
        let session = SessionId::new("parent");
        let mut blocking = Blocking::default();
        blocking.open(&session, vec![SpawnId::new(0)], Vec::new());
        blocking.interrupt(&session);
        // 用户消息触发的新一批派遣开了新窗口
        blocking.open(&session, vec![SpawnId::new(1)], Vec::new());

        // 旧派遣的结果迟到：窗口不认，也不污染结果
        assert!(!blocking.owns(&session, SpawnId::new(0)));
        assert!(
            blocking
                .complete(&session, SpawnId::new(0), report("t-1:0"))
                .is_none()
        );
        assert!(blocking.is_open(&session));

        // 新窗口只收自己的结果
        assert!(blocking.owns(&session, SpawnId::new(1)));
        let closed = blocking
            .complete(&session, SpawnId::new(1), report("t-2:0"))
            .expect("最后一条派遣关闭窗口");
        assert_eq!(
            closed
                .results
                .iter()
                .map(|report| report.id.as_str())
                .collect::<Vec<_>>(),
            ["t-2:0"]
        );
    }
}
