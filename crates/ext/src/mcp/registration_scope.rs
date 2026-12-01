//! Build-scoped registration ownership (MCP-025).
//!
//! Oracle: `internal/ext/plugin/registration_scope.go`. A controller build
//! owns the connections it opened. A build that never published is rolled
//! back, and a connection that lands after the rollback is rejected rather
//! than left behind.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// One live client instance on a host.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HostClientRef {
    pub name: String,
    pub id: u64,
}

/// The identity of a registration that arrived after its scope was aborted.
pub const CODE_REGISTRATION_SCOPE_ABORTED: &str = "mcp.registration_scope_aborted";

/// Why a registration was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("plugin: registration scope aborted")]
pub struct RegistrationScopeAborted;

impl RegistrationScopeAborted {
    pub const CODE: &'static str = CODE_REGISTRATION_SCOPE_ABORTED;
}

/// What a scope records about one registration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordState {
    /// The scope owns the registration until it publishes.
    Active,
    /// The registration is already owned by the host.
    Committed,
    /// The scope was aborted; the registration is refused.
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScopeState {
    Active,
    Committed,
    Aborted,
}

#[derive(Debug)]
struct ScopeInner {
    state: ScopeState,
    refs: Vec<HostClientRef>,
}

/// A per-build ownership token for host client registrations.
///
/// Only connections that carry this scope are attributed to the build; sibling
/// hot-adds omit it. The scope does not serialize host mutations.
#[derive(Clone, Debug)]
pub struct RegistrationScope {
    id: u64,
    inner: Arc<Mutex<ScopeInner>>,
}

impl RegistrationScope {
    /// Creates an independent ownership token for one controller build.
    pub fn new(id: u64) -> Self {
        Self {
            id,
            inner: Arc::new(Mutex::new(ScopeInner {
                state: ScopeState::Active,
                refs: Vec::new(),
            })),
        }
    }

    /// The host-local scope identifier.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Whether the scope was rolled back.
    pub fn aborted(&self) -> bool {
        self.inner.lock().expect("scope mutex").state == ScopeState::Aborted
    }

    /// Whether the owning build was published.
    pub fn committed(&self) -> bool {
        self.inner.lock().expect("scope mutex").state == ScopeState::Committed
    }

    /// The client instances attributed to this scope.
    pub fn snapshot(&self) -> Vec<HostClientRef> {
        self.inner.lock().expect("scope mutex").refs.clone()
    }

    /// Records an active claim.
    ///
    /// A published scope commits the instance immediately; an aborted scope
    /// rejects the registration.
    pub fn record(&self, reference: HostClientRef) -> RecordState {
        let mut inner = self.inner.lock().expect("scope mutex");
        match inner.state {
            ScopeState::Aborted => return RecordState::Rejected,
            ScopeState::Committed => return RecordState::Committed,
            ScopeState::Active => {}
        }
        if inner
            .refs
            .iter()
            .any(|existing| existing.id == reference.id)
        {
            return RecordState::Active;
        }
        inner.refs.push(reference);
        RecordState::Active
    }

    /// Publishes every instance this build used into host ownership.
    ///
    /// Commit is idempotent, and a late registration on a committed scope is
    /// committed as it arrives.
    pub fn commit(&self) -> bool {
        let mut inner = self.inner.lock().expect("scope mutex");
        match inner.state {
            ScopeState::Aborted => return false,
            ScopeState::Committed => return true,
            ScopeState::Active => {}
        }
        inner.state = ScopeState::Committed;
        inner.refs.clear();
        true
    }

    /// Marks the scope aborted and forgets the instances it recorded.
    pub fn abort(&self) -> Vec<HostClientRef> {
        let mut inner = self.inner.lock().expect("scope mutex");
        if inner.state != ScopeState::Active {
            return Vec::new();
        }
        inner.state = ScopeState::Aborted;
        std::mem::take(&mut inner.refs)
    }
}

/// The host's registry of live client instances.
#[derive(Clone, Debug, Default)]
pub struct ClientRegistry {
    clients: Arc<Mutex<BTreeMap<String, u64>>>,
    next_id: Arc<AtomicU64>,
}

impl ClientRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Assigns an instance id and records the client.
    pub fn register(&self, name: &str) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.clients
            .lock()
            .expect("clients mutex")
            .insert(name.to_owned(), id);
        id
    }

    /// The instance id of a live client.
    pub fn instance_id(&self, name: &str) -> Option<u64> {
        self.clients
            .lock()
            .expect("clients mutex")
            .get(name)
            .copied()
    }

    /// Disconnects the client only when the live instance id still matches.
    pub fn remove_if_instance(&self, name: &str, instance_id: u64) -> bool {
        if instance_id == 0 {
            return false;
        }
        let mut clients = self.clients.lock().expect("clients mutex");
        match clients.get(name) {
            Some(live) if *live == instance_id => {
                clients.remove(name);
                true
            }
            _ => false,
        }
    }

    /// Removes every journaled client instance.
    pub fn rollback(&self, refs: &[HostClientRef]) {
        for reference in refs {
            self.remove_if_instance(&reference.name, reference.id);
        }
    }

    /// Registers a client under a scope, and drops it when the scope refuses.
    ///
    /// The client is recorded before the scope is asked, so a scope that
    /// rejects the registration leaves no client behind.
    pub fn register_in_scope(
        &self,
        name: &str,
        scope: &RegistrationScope,
    ) -> Result<u64, RegistrationScopeAborted> {
        let id = self.register(name);
        match scope.record(HostClientRef {
            name: name.to_owned(),
            id,
        }) {
            RecordState::Rejected => {
                self.remove_if_instance(name, id);
                Err(RegistrationScopeAborted)
            }
            _ => Ok(id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scope_records_the_instances_it_opened() {
        let scope = RegistrationScope::new(1);
        let reference = HostClientRef {
            name: "m".to_owned(),
            id: 7,
        };
        assert_eq!(scope.record(reference.clone()), RecordState::Active);
        assert_eq!(scope.record(reference.clone()), RecordState::Active);
        assert_eq!(scope.snapshot(), vec![reference]);
    }

    #[test]
    fn a_committed_scope_commits_a_late_registration() {
        let scope = RegistrationScope::new(1);
        assert!(scope.commit());
        assert!(scope.committed());
        assert_eq!(
            scope.record(HostClientRef {
                name: "m".to_owned(),
                id: 2,
            }),
            RecordState::Committed
        );
        assert!(scope.commit());
    }

    #[test]
    fn an_aborted_scope_rejects_a_late_registration() {
        let scope = RegistrationScope::new(1);
        scope.abort();
        assert!(scope.aborted());
        assert_eq!(
            scope.record(HostClientRef {
                name: "m".to_owned(),
                id: 2,
            }),
            RecordState::Rejected
        );
        assert!(!scope.commit());
    }

    #[test]
    fn only_the_matching_instance_is_removed() {
        let registry = ClientRegistry::new();
        let id = registry.register("m");
        assert!(!registry.remove_if_instance("m", id + 1));
        assert!(registry.remove_if_instance("m", id));
        assert_eq!(registry.instance_id("m"), None);
    }

    #[test]
    fn a_rollback_removes_the_journaled_instances() {
        let registry = ClientRegistry::new();
        let scope = RegistrationScope::new(1);
        let id = registry.register("m");
        scope.record(HostClientRef {
            name: "m".to_owned(),
            id,
        });
        let refs = scope.abort();
        registry.rollback(&refs);
        assert_eq!(registry.instance_id("m"), None);
    }

    #[test]
    fn a_sibling_registration_outside_a_scope_is_host_owned() {
        let registry = ClientRegistry::new();
        let id = registry.register("m");
        assert!(registry.remove_if_instance("m", id));
    }

    #[test]
    fn a_refused_registration_leaves_no_client_behind() {
        let registry = ClientRegistry::new();
        let scope = RegistrationScope::new(1);
        scope.abort();
        assert_eq!(
            registry.register_in_scope("m", &scope),
            Err(RegistrationScopeAborted)
        );
        assert_eq!(registry.instance_id("m"), None);
    }

    #[test]
    fn a_registration_under_an_active_scope_is_journaled() {
        let registry = ClientRegistry::new();
        let scope = RegistrationScope::new(1);
        let id = registry.register_in_scope("m", &scope).expect("registered");
        assert_eq!(
            scope.snapshot(),
            vec![HostClientRef {
                name: "m".to_owned(),
                id,
            }]
        );
    }
}
