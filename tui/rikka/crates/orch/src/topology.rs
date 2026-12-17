//! 宿主内存里的父子拓扑：父节点是派遣者，不重挂、不提升

use std::collections::BTreeMap;

use tui_model::SessionId;

#[derive(Debug, Default)]
pub(crate) struct Topology {
    parent: BTreeMap<SessionId, SessionId>,
    children: BTreeMap<SessionId, Vec<SessionId>>,
}

impl Topology {
    /// 每个会话只记一个父；重复登记按第一次为准
    pub fn add(&mut self, parent: &SessionId, child: &SessionId) {
        if self.parent.contains_key(child) {
            return;
        }
        self.parent.insert(child.clone(), parent.clone());
        self.children
            .entry(parent.clone())
            .or_default()
            .push(child.clone());
    }

    pub fn parent_of(&self, session: &SessionId) -> Option<&SessionId> {
        self.parent.get(session)
    }

    pub fn children_of(&self, parent: &SessionId) -> &[SessionId] {
        self.children.get(parent).map_or(&[], Vec::as_slice)
    }

    /// 会话消失：从父节点的子列表里摘掉；它自己的子会话按根处理
    pub fn remove(&mut self, session: &SessionId) {
        if let Some(parent) = self.parent.remove(session)
            && let Some(children) = self.children.get_mut(&parent)
        {
            children.retain(|child| child != session);
            if children.is_empty() {
                self.children.remove(&parent);
            }
        }
        if let Some(children) = self.children.remove(session) {
            for child in children {
                self.parent.remove(&child);
            }
        }
    }
}
