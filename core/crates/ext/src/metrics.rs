//! Lifecycle metrics (contract §18.21): process-wide anonymous tallies and
//! cumulative timing accumulators for the publish, drain and rebuild
//! lifecycle. Counters are deliberately anonymous: this layer does not name
//! components, backends or epochs, and the snapshot is a plain camelCase
//! document with averaged timings.

use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Process-wide lifecycle counters and timing accumulators.
#[derive(Debug, Default)]
pub struct LifecycleMetrics {
    publishes: AtomicU64,
    drains: AtomicU64,
    stale_drops: AtomicU64,
    admission_rejected: AtomicU64,
    no_op_rebuilds: AtomicU64,
    full_rebuilds: AtomicU64,
    subgraph_rebuilds: AtomicU64,
    sidecar_adopts: AtomicU64,
    sidecar_starts: AtomicU64,
    activate_nanos: AtomicU64,
    activate_count: AtomicU64,
    drain_nanos: AtomicU64,
    drain_count: AtomicU64,
    graph_build_nanos: AtomicU64,
    graph_build_count: AtomicU64,
    plan_diff_nanos: AtomicU64,
    plan_diff_count: AtomicU64,
}

impl LifecycleMetrics {
    /// A zeroed metrics instance, usable as the process-wide default.
    pub const fn new() -> Self {
        Self {
            publishes: AtomicU64::new(0),
            drains: AtomicU64::new(0),
            stale_drops: AtomicU64::new(0),
            admission_rejected: AtomicU64::new(0),
            no_op_rebuilds: AtomicU64::new(0),
            full_rebuilds: AtomicU64::new(0),
            subgraph_rebuilds: AtomicU64::new(0),
            sidecar_adopts: AtomicU64::new(0),
            sidecar_starts: AtomicU64::new(0),
            activate_nanos: AtomicU64::new(0),
            activate_count: AtomicU64::new(0),
            drain_nanos: AtomicU64::new(0),
            drain_count: AtomicU64::new(0),
            graph_build_nanos: AtomicU64::new(0),
            graph_build_count: AtomicU64::new(0),
            plan_diff_nanos: AtomicU64::new(0),
            plan_diff_count: AtomicU64::new(0),
        }
    }

    /// Records one accepted publication.
    pub fn inc_publish(&self) {
        self.publishes.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one generation drain completed.
    pub fn inc_drain(&self) {
        self.drains.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one message dropped as stale against the published generation.
    pub fn inc_stale_drop(&self) {
        self.stale_drops.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one request rejected at the admission gate.
    pub fn inc_admission_rejected(&self) {
        self.admission_rejected.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one rebuild that resolved to a no-op plan.
    pub fn inc_no_op_rebuild(&self) {
        self.no_op_rebuilds.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one full rebuild.
    pub fn inc_full_rebuild(&self) {
        self.full_rebuilds.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one subgraph rebuild.
    pub fn inc_subgraph_rebuild(&self) {
        self.subgraph_rebuilds.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one sidecar adopted into the managed runtime.
    pub fn inc_sidecar_adopt(&self) {
        self.sidecar_adopts.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one sidecar process started.
    pub fn inc_sidecar_start(&self) {
        self.sidecar_starts.fetch_add(1, Ordering::Relaxed);
    }

    /// Accumulates one activation duration into the rolling average.
    pub fn observe_activate(&self, duration: Duration) {
        self.observe(&self.activate_nanos, &self.activate_count, duration);
    }

    /// Accumulates one drain duration into the rolling average.
    pub fn observe_drain(&self, duration: Duration) {
        self.observe(&self.drain_nanos, &self.drain_count, duration);
    }

    /// Accumulates one graph build duration into the rolling average.
    pub fn observe_graph_build(&self, duration: Duration) {
        self.observe(&self.graph_build_nanos, &self.graph_build_count, duration);
    }

    /// Accumulates one plan diff duration into the rolling average.
    pub fn observe_plan_diff(&self, duration: Duration) {
        self.observe(&self.plan_diff_nanos, &self.plan_diff_count, duration);
    }

    fn observe(&self, total: &AtomicU64, count: &AtomicU64, duration: Duration) {
        let nanos = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        total.fetch_add(nanos, Ordering::Relaxed);
        count.fetch_add(1, Ordering::Relaxed);
    }

    /// A camelCase snapshot copy with the four averaged timings; averages are
    /// zero until at least one observation has been recorded.
    pub fn snapshot(&self) -> LifecycleMetricsSnapshot {
        let read = |atomic: &AtomicU64| atomic.load(Ordering::Relaxed);
        LifecycleMetricsSnapshot {
            publishes: read(&self.publishes),
            drains: read(&self.drains),
            stale_drops: read(&self.stale_drops),
            admission_rejected: read(&self.admission_rejected),
            no_op_rebuilds: read(&self.no_op_rebuilds),
            full_rebuilds: read(&self.full_rebuilds),
            subgraph_rebuilds: read(&self.subgraph_rebuilds),
            sidecar_adopts: read(&self.sidecar_adopts),
            sidecar_starts: read(&self.sidecar_starts),
            activate_avg_nanos: average(read(&self.activate_nanos), read(&self.activate_count)),
            drain_avg_nanos: average(read(&self.drain_nanos), read(&self.drain_count)),
            graph_build_avg_nanos: average(
                read(&self.graph_build_nanos),
                read(&self.graph_build_count),
            ),
            plan_diff_avg_nanos: average(read(&self.plan_diff_nanos), read(&self.plan_diff_count)),
        }
    }
}

fn average(total: u64, count: u64) -> u64 {
    total.checked_div(count).unwrap_or(0)
}

/// The JSON-facing copy of the lifecycle counters and averaged timings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleMetricsSnapshot {
    pub publishes: u64,
    pub drains: u64,
    pub stale_drops: u64,
    pub admission_rejected: u64,
    pub no_op_rebuilds: u64,
    pub full_rebuilds: u64,
    pub subgraph_rebuilds: u64,
    pub sidecar_adopts: u64,
    pub sidecar_starts: u64,
    pub activate_avg_nanos: u64,
    pub drain_avg_nanos: u64,
    pub graph_build_avg_nanos: u64,
    pub plan_diff_avg_nanos: u64,
}

/// The process-wide default metrics instance.
pub static DEFAULT_LIFECYCLE_METRICS: LifecycleMetrics = LifecycleMetrics::new();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_instance_renders_the_contract_zero_values() {
        let metrics = LifecycleMetrics::new();
        let snapshot = metrics.snapshot();
        assert_eq!(
            serde_json::to_string(&snapshot).unwrap(),
            "{\"publishes\":0,\"drains\":0,\"staleDrops\":0,\"admissionRejected\":0,\"noOpRebuilds\":0,\"fullRebuilds\":0,\"subgraphRebuilds\":0,\"sidecarAdopts\":0,\"sidecarStarts\":0,\"activateAvgNanos\":0,\"drainAvgNanos\":0,\"graphBuildAvgNanos\":0,\"planDiffAvgNanos\":0}"
        );
    }

    #[test]
    fn tallies_and_cumulative_averages_follow_the_observed_events() {
        let metrics = LifecycleMetrics::new();
        metrics.inc_publish();
        metrics.inc_drain();
        metrics.inc_stale_drop();
        metrics.inc_admission_rejected();
        metrics.inc_no_op_rebuild();
        metrics.inc_full_rebuild();
        metrics.inc_subgraph_rebuild();
        metrics.inc_sidecar_adopt();
        metrics.inc_sidecar_start();

        metrics.observe_activate(Duration::from_nanos(1_000));
        metrics.observe_activate(Duration::from_nanos(3_000));
        metrics.observe_drain(Duration::from_nanos(4_000));
        metrics.observe_plan_diff(Duration::from_nanos(2_000));

        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.publishes, 1);
        assert_eq!(snapshot.drains, 1);
        assert_eq!(snapshot.stale_drops, 1);
        assert_eq!(snapshot.admission_rejected, 1);
        assert_eq!(snapshot.no_op_rebuilds, 1);
        assert_eq!(snapshot.full_rebuilds, 1);
        assert_eq!(snapshot.subgraph_rebuilds, 1);
        assert_eq!(snapshot.sidecar_adopts, 1);
        assert_eq!(snapshot.sidecar_starts, 1);
        assert_eq!(snapshot.activate_avg_nanos, 2_000);
        assert_eq!(snapshot.drain_avg_nanos, 4_000);
        assert_eq!(snapshot.graph_build_avg_nanos, 0);
        assert_eq!(snapshot.plan_diff_avg_nanos, 2_000);
    }

    #[test]
    fn the_shared_default_exposes_the_zero_shape_without_delta_assertions() {
        let snapshot = DEFAULT_LIFECYCLE_METRICS.snapshot();
        let json = serde_json::to_string(&snapshot).unwrap();
        for key in [
            "publishes",
            "drains",
            "staleDrops",
            "admissionRejected",
            "noOpRebuilds",
            "fullRebuilds",
            "subgraphRebuilds",
            "sidecarAdopts",
            "sidecarStarts",
            "activateAvgNanos",
            "drainAvgNanos",
            "graphBuildAvgNanos",
            "planDiffAvgNanos",
        ] {
            assert!(json.contains(key), "missing {key} in {json}");
        }
        assert_eq!(snapshot.activate_avg_nanos, 0);
        assert_eq!(snapshot.drain_avg_nanos, 0);
        assert_eq!(snapshot.graph_build_avg_nanos, 0);
        assert_eq!(snapshot.plan_diff_avg_nanos, 0);
    }
}
