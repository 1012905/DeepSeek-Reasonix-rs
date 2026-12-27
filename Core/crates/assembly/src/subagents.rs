//! The launch's live sub-agent runs, published onto every runtime the host builds.
//!
//! Go builds its store inside one controller (`boot.newSubagentStore`, called from
//! `build`), so a rebuilt runtime reports a child its predecessor started as
//! interrupted. That is wrong here for one reason the port cannot drop: a child runs
//! on its own thread with its own conversation, so it outlives the runtime that
//! started it and settles its own record afterwards. The table therefore spans the
//! launch, and the composition root owns its lifetime — taken once in `prepare` and
//! cloned forward, never rebuilt per spec.
//!
//! Session owns the type because the run machine that fills it is the hub's
//! delegation seam; this crate only decides how long it lives.

use std::sync::Arc;

use reasonix_session::delegation::SubagentRunTable;
use reasonix_session::hub::RuntimeSpec;

/// Publishes the launch's table onto one construction spec, so every runtime opened
/// from it answers "which runs are live" with the same set, before and after a
/// provider switch or a workspace rebind.
pub fn publish_subagent_runs(spec: &mut RuntimeSpec, table: &Arc<SubagentRunTable>) {
    spec.subagent_runs = Arc::clone(table);
}
