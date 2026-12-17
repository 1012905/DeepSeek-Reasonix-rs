//! 草稿附件：读图触发、双触发去重、chip 与字节表
//!
//! 一次物理粘贴可能从两条通道进来（键位与空粘贴），按时间窗口只读一次；读到的
//! 字节落成 chip，正文照旧是普通文本。字节表跟着原子引用走：草稿或撤销/重做/历史
//! 暂存里的 chip 还指向它，字节就留着，撤销能把 chip 连同字节拿回来

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rikka_tui::editor::AtomTone;
use tui_model::{ResolvedCapabilities, caps};

use crate::attachment::{
    AttachReject, Attachment, AttachmentId, MAX_ATTACHMENT_BYTES, MAX_ATTACHMENT_TOTAL_BYTES,
    MAX_ATTACHMENTS,
};
use crate::screens::chat::ChatView;
use crate::{Outcome, UiAction, t, tf};

/// 同一次物理粘贴的两条触发间隔在毫秒级；超过这个窗口才算另一次
const TRIGGER_WINDOW: Duration = Duration::from_millis(500);

impl ChatView {
    /// 键位与空粘贴的公共入口：能力与去重都在这儿判
    pub(crate) fn request_image(
        &mut self,
        capabilities: &ResolvedCapabilities,
        outcome: &mut Outcome,
    ) {
        if !capabilities.has(caps::PROMPT_ATTACHMENTS) {
            outcome.info(t("input.image_unsupported"));
            return;
        }
        let now = Instant::now();
        if self
            .last_image_request
            .is_some_and(|last| now.duration_since(last) < TRIGGER_WINDOW)
        {
            return;
        }
        self.last_image_request = Some(now);
        outcome.actions.push(UiAction::PasteImage {
            session: self.session.clone(),
        });
    }

    /// 读图结果落地：插入 chip 并记住字节。超限只提示，草稿不动
    pub(crate) fn attach(
        &mut self,
        bytes: Vec<u8>,
        mime: &'static str,
    ) -> Result<(), AttachReject> {
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err(AttachReject::TooLarge);
        }
        // 撤销栈已经不引用的旧字节先释放，限额按草稿里还活着的 chip 算
        self.prune_attachments();
        let live = self.live_attachments();
        if live.len() >= MAX_ATTACHMENTS {
            return Err(AttachReject::TooMany);
        }
        let total = live.iter().map(Attachment::size).sum::<usize>();
        if total + bytes.len() > MAX_ATTACHMENT_TOTAL_BYTES {
            return Err(AttachReject::TooHeavy);
        }
        if self.attachments.is_empty() {
            // 草稿、撤销栈与历史暂存都没有 chip 了，编号才从 1 重来
            self.next_attachment = 1;
        }

        let id = AttachmentId::new(self.next_attachment);
        let label = tf("input.image_chip", &[("n", &id.get().to_string())]);
        let payload: Arc<dyn std::any::Any + Send + Sync> = Arc::new(id);
        if self
            .draft
            .insert_atom(&label, AtomTone::Accent, payload)
            .is_none()
        {
            return Err(AttachReject::NoRoom);
        }
        self.next_attachment = id.get() + 1;
        self.attachments.push(Attachment::new(id, mime, bytes));
        Ok(())
    }

    /// 按草稿里还活着的 chip 取附件，顺序跟正文一致
    pub(crate) fn live_attachments(&self) -> Vec<Attachment> {
        let mut live = Vec::new();
        for atom in self.draft.atoms() {
            let Some(id) = atom.payload().downcast_ref::<AttachmentId>() else {
                continue;
            };
            if let Some(attachment) = self.attachments.iter().find(|item| item.id() == *id) {
                live.push(attachment.clone());
            }
        }
        live
    }

    /// 只留草稿与撤销/重做/历史暂存里还有原子引用的字节
    pub(crate) fn prune_attachments(&mut self) {
        let mut retained = HashSet::new();
        for atom in self.draft.retained_atoms() {
            if let Some(id) = atom.payload().downcast_ref::<AttachmentId>() {
                retained.insert(*id);
            }
        }
        self.attachments
            .retain(|attachment| retained.contains(&attachment.id()));
    }

    /// 取走草稿：撤销栈一起交还，没有引用的字节随之释放
    pub(crate) fn take_draft(&mut self) -> String {
        let text = self.draft.take();
        self.prune_attachments();
        text
    }
}
