//! Session-store level paths and naming.
//!
//! Parity target: `reference/.../internal/state/sessionstore`
//! (docs/contracts/session-format.md 2).

pub mod auto_archive;
pub mod branch;
pub mod branch_save;
pub mod cleanup_pending;
pub mod compaction_state;
pub mod composition_archive;
pub mod copy;
pub mod dag;
pub mod display_index;
pub mod display_read_model;
pub mod eventlog;
pub mod final_answer;
pub mod legacy_listings;
pub mod legacy_migration;
pub mod listing;
pub mod normalize;
pub mod path;
pub mod preview;
pub mod recovery_archive;
pub mod recovery_gc;
pub mod recovery_lineage;
pub mod recovery_trash;
pub mod save_conflict;
pub mod session;
pub mod session_grants;
pub mod session_lease;
pub mod session_lock;
pub mod session_move;
pub mod session_order;
pub mod session_range;
pub mod session_removal;
pub mod session_tail;
pub mod session_unread;
pub mod sessionpreview;
pub mod sessionv4;
pub mod subagent_records;
pub mod turn;
pub mod v4_import;
pub mod versions;

pub use copy::{CopySessionError, copy_session_for_writing};
pub use final_answer::turn_work_ms;
pub use path::{new_session_path, new_session_path_at};
pub use session::{
    PersistedState, Session, SessionPersistEvent, SessionPersistObserver, canonical_session_path,
    digest_and_size_session_messages, digest_session_messages,
};
