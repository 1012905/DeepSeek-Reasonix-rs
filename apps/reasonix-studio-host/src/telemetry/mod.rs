//! HOST-028: the telemetry reporter. It sends the anonymous launch ping the
//! host contract allows, keeps failed sends in a bounded durable queue, and
//! asks the user config again at every send so a workspace file can never opt
//! the person in.

pub mod event;
pub mod queue;
pub mod reporter;
pub mod sink;

pub use reporter::{Options, start};
