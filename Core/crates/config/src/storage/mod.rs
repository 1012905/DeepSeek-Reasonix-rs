//! The storage kernel: what the runtime keeps on disk, what the volume under
//! each declared root has left, and how one root is relocated.
//!
//! This is both halves. The read side is [`survey`] and [`marker`]; the write
//! side is [`preflight`] (what has to be true before a move) and [`r#move`]
//! (copy, verify, commit, reclaim). The root table they walk belongs to
//! [`crate::roots`], which is also where a relocation is committed.

pub mod marker;
pub mod r#move;
pub mod move_journal;
pub mod preflight;
pub mod survey;

#[cfg(test)]
mod marker_tests;
#[cfg(test)]
mod move_tests;
#[cfg(test)]
mod preflight_tests;
#[cfg(test)]
mod survey_tests;
