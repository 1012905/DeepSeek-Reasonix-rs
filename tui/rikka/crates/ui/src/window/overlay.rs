//! 浮层栈的转发：浮层的读写只从窗口管理器这一道门走，宿主持有栈本身

use tui_model::SessionId;

use super::WindowManager;
use crate::popups;

impl WindowManager {
    pub(crate) fn overlays(&self) -> &[popups::Entry] {
        self.overlays.entries()
    }

    pub(crate) fn overlays_mut(&mut self) -> &mut [popups::Entry] {
        self.overlays.entries_mut()
    }

    pub(crate) fn overlay_focus(&self, attached: Option<&SessionId>) -> Option<usize> {
        self.overlays.focus(attached)
    }

    pub(crate) fn overlay_remove(&mut self, index: usize) {
        self.overlays.remove(index);
    }

    pub(crate) fn overlays_is_empty(&self) -> bool {
        self.overlays.is_empty()
    }

    pub(crate) fn session(&self, id: &SessionId) -> Option<&dyn popups::Overlay> {
        self.overlays.session(id)
    }

    pub(crate) fn session_mut<'a>(
        &'a mut self,
        id: &SessionId,
    ) -> Option<&'a mut (dyn popups::Overlay + 'static)> {
        self.overlays.session_mut(id)
    }

    pub(crate) fn set_session(&mut self, id: &SessionId, overlay: Box<dyn popups::Overlay>) {
        self.overlays.set_session(id, overlay);
    }

    pub(crate) fn clear_session(&mut self, id: &SessionId) {
        self.overlays.clear_session(id);
    }

    pub(crate) fn set_global(&mut self, overlay: Box<dyn popups::Overlay>) {
        self.overlays.set_global(overlay);
    }

    pub(crate) fn global_mut<'a>(
        &'a mut self,
        kind: popups::OverlayId,
    ) -> Option<&'a mut (dyn popups::Overlay + 'static)> {
        self.overlays.global_mut(kind)
    }

    pub(crate) fn clear_global(&mut self, kind: popups::OverlayId) {
        self.overlays.clear_global(kind);
    }
}
