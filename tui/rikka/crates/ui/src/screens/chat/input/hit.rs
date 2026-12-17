//! 命中区：点击落在哪一行、哪个按钮上

use std::sync::Arc;

use tui_render::{TextCache, VirtualPosition};
use tui_shell::SessionEntry;

use crate::popups;
use crate::screens::chat::{self, ChatView, transcript};
#[cfg(feature = "media")]
use crate::t;
use crate::view::Cx;
#[cfg(feature = "media")]
use crate::view::ViewTask;
use crate::window::{CloseScope, Op};
use crate::{Outcome, Screen, UiAction};

impl ChatView {
    pub(crate) fn handle_hit(
        &mut self,
        cx: &Cx<'_>,
        entry: &SessionEntry,
        id: &str,
        action: Option<&tui_shell::Action>,
        outcome: &mut Outcome,
        cache: &mut TextCache,
    ) {
        // 命中 id 带会话前缀：分派按剥掉前缀的 id，行内查找仍用整帧 id
        let namespace = self.namespace.as_str();
        let rest = id.strip_prefix(namespace).unwrap_or(id);
        // 单击消息把竖条焦点落到这一条；同一行再点不取消
        if let Some(key) = rest.strip_prefix("message:") {
            if self.message_focus.as_deref() != Some(key) {
                self.message_focus = Some(key.to_owned());
            }
            return;
        }
        // 展开键与命中 id 的关系：工具/思考的命中 id 在键前多一段家族前缀，
        // 键是剥掉前缀后的部分；宿主调用与注记（`note:`）的命中 id 本身就是键
        let key = if rest.starts_with("host:") || rest.starts_with("note:") {
            Some(rest.to_owned())
        } else {
            rest.strip_prefix("tool:")
                .or_else(|| rest.strip_prefix("thinking:"))
                .map(str::to_owned)
        };
        // 点工具卡、思考块或宿主卡既展开，也算聚焦卡片所属的那次请求：竖线落到同一段
        // 正文上。压缩提示不属于任何请求，其余命中区仍按点了别处处理
        let rail = if key.is_some() {
            self.rows.bar_of_hit(id)
        } else {
            None
        }
        .map(|bar| bar.key.clone());
        match rail {
            Some(rail) => {
                if self.message_focus.as_deref() != Some(rail.as_str()) {
                    self.message_focus = Some(rail);
                }
            }
            None => {
                self.message_focus.take();
            }
        }
        // 回底 pill 按 id 定语义，不靠命中区携带的动作载荷
        if rest == "chat-back-to-bottom" {
            self.scroll_to(VirtualPosition::Bottom);
            return;
        }
        // 输入卡左沿的图标：与 `Ctrl+S` 同一条路，进会话列表
        if rest == chat::DRAFT_SESSIONS {
            outcome.open(Screen::Sessions);
            return;
        }
        // 目标芯片：弹详情窗；没有快照就什么也不做，芯片本身也不会画
        if rest == chat::GOAL_HIT {
            if let Some(goal) = entry.goal.as_ref() {
                outcome.overlay(
                    Some(self.session.clone()),
                    Box::new(popups::GoalOverlay::new(goal.clone())),
                );
            }
            return;
        }
        if let Some(key) = key {
            let collapsing = self.expanded.contains(&key);
            // 展开/收起只让内容在下方增减，视口顶端保持不动
            let rows = Arc::clone(&self.rows);
            self.virtual_state.borrow_mut().anchor_top(
                rows.as_ref(),
                self.last_transcript_width,
                self.last_viewport,
                cache,
            );
            // 折叠时首行已滚出视口：把它拉回视口顶端；下方不足一屏会由贴底吸附收回
            let position = self.virtual_state.borrow().position;
            if collapsing
                && let Some(card_row) = rows.first_row_of_hit(id)
                && let VirtualPosition::Row { index, cut } = position
                && (card_row < index || (card_row == index && cut > 0))
            {
                self.virtual_state.borrow_mut().anchor_row(card_row);
            }
            if !self.expanded.insert(key.clone()) {
                self.expanded.remove(&key);
            }
            self.expanded_rev = self.expanded_rev.wrapping_add(1);
            return;
        }
        #[cfg(feature = "media")]
        if let Some(media) = rest.strip_prefix("media:")
            && let Some((kind, base)) = media.split_once(':')
            && let Ok(base) = base.parse::<u64>()
        {
            let raster_first = kind == "math";
            let graphics = cx.protocol.is_graphics();
            if !graphics {
                outcome.tasks.push(ViewTask::Reject(
                    t("chat.media_path_unavailable").to_owned(),
                ));
                return;
            }
            let alt = self.rows.media_alt_path(id);
            if let Some((alt, alt_raster)) = alt
                && cx.media.is_unavailable(alt, alt_raster)
            {
                outcome.tasks.push(ViewTask::Reject(
                    t("chat.media_path_switch_unavailable").to_owned(),
                ));
                return;
            }
            let default = cx.media_mode.resolve(raster_first, graphics);
            let current = self.media_overrides.get(&base).copied().unwrap_or(default);
            self.media_overrides.insert(base, !current);
            self.media_dirty_turns = (0..self.rows.turn_count()).collect();
            self.media_rev = self.media_rev.wrapping_add(1);
            return;
        }
        #[cfg(feature = "media")]
        if let Some(image_id) = rest.strip_prefix("image:") {
            let blob = entry.projection.as_ref().and_then(|projection| {
                projection
                    .turns
                    .iter()
                    .flat_map(|turn| &turn.items)
                    .find_map(|item| item.image(image_id).cloned())
            });
            match blob {
                Some(blob) => outcome.overlay(
                    Some(self.session.clone()),
                    Box::new(popups::open_image(blob)),
                ),
                None => outcome
                    .tasks
                    .push(ViewTask::Reject(t("chat.image_missing").to_owned())),
            }
            return;
        }
        // 落款按钮：`copy:<组首>` 复制整条消息的回复，`fork:<组首>` 分叉到组首用户回合，
        // `rewind:<组首>` 打开回退列表并预选该回合
        if let Some((button, turn)) = rest.split_once(':') {
            let target = entry.projection.as_ref().and_then(|projection| {
                projection
                    .turns
                    .iter()
                    .find(|entry| entry.turn.as_str() == turn)
            });
            match (button, target) {
                ("copy", Some(target)) => {
                    if let Some(projection) = entry.projection.as_ref() {
                        let text = transcript::message_text(&projection.turns, target);
                        if !text.is_empty() {
                            outcome.actions.push(UiAction::Copy(text));
                        }
                    }
                    return;
                }
                ("fork", Some(target)) => {
                    if transcript::has_user_message(target) {
                        outcome.actions.push(UiAction::Fork {
                            session: self.session.clone(),
                            at: target.turn.clone(),
                        });
                    }
                    return;
                }
                ("rewind", Some(target)) => {
                    if transcript::has_user_message(target) {
                        outcome.actions.push(UiAction::OpenRewind {
                            session: self.session.clone(),
                            at: Some(target.turn.clone()),
                        });
                    }
                    return;
                }
                _ => {}
            }
        }
        if let Some(request) = rest.strip_prefix("request:")
            && let Some(pending) = entry
                .pending_requests
                .get(&tui_model::RequestId::new(request))
        {
            if self
                .panel
                .as_ref()
                .is_some_and(|panel| panel.id == pending.request.id)
            {
                return;
            }
            let namespace = self.namespace.clone();
            self.panel = Some(crate::screens::chat::request::RequestPanel::new(
                &pending.request,
                &namespace,
            ));
            return;
        }
        if let Some(action) = action {
            self.handle_action(cx, entry, action, outcome, cache);
        }
    }

    pub(crate) fn open_completion(
        &mut self,
        cx: &Cx<'_>,
        entry: &SessionEntry,
        outcome: &mut Outcome,
    ) {
        if cx.overlay.is_some() {
            return;
        }
        let Some(completion) =
            popups::open_commands(&self.draft, &cx.app.resolved, Some(entry), &[], cx.kernels)
        else {
            return;
        };
        outcome.overlay(Some(self.session.clone()), Box::new(completion));
    }

    pub(crate) fn toggle_full_draft(&mut self, cx: &Cx<'_>, outcome: &mut Outcome) {
        if cx
            .overlay
            .is_some_and(|overlay| overlay.kind() == popups::OverlayId::FULL_DRAFT)
        {
            outcome.ops.push(Op::Close(CloseScope::Overlay {
                host: Some(self.session.clone()),
                kind: popups::OverlayId::FULL_DRAFT,
            }));
        } else {
            outcome.overlay(
                Some(self.session.clone()),
                Box::new(popups::FullDraftState::default()),
            );
        }
    }
}
