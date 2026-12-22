//! The storage survey: what the runtime keeps on disk, and what the volume
//! under each declared root has left.
//!
//! This is the read half. The root table it walks belongs to
//! [`crate::roots`], which is also where a relocation is committed; what a move
//! plans before it commits lands beside these modules later.

pub mod marker;
pub mod survey;

#[cfg(test)]
mod marker_tests;
#[cfg(test)]
mod survey_tests;
