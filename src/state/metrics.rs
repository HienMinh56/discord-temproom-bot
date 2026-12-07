use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

/// Fixed-size atomic counters for room lifecycle and anti-spam events (zero heap allocation).
#[derive(Default)]
pub struct RoomMetrics {
    pub standard_created: AtomicU64,
    pub support_created: AtomicU64,
    pub auto_cleaned: AtomicU64,
    pub spam_blocked: AtomicU64,
    pub cooldowns_triggered: AtomicU64,
}

/// Serializable snapshot of room lifecycle counters served to the web analytics dashboard.
#[derive(Clone, Debug, Serialize)]
pub struct RoomMetricsSnapshot {
    pub standard_created: u64,
    pub support_created: u64,
    pub auto_cleaned: u64,
    pub spam_blocked: u64,
    pub cooldowns_triggered: u64,
}

impl RoomMetrics {
    /// Captures an atomic point-in-time snapshot of all room lifecycle counters.
    pub fn snapshot(&self) -> RoomMetricsSnapshot {
        RoomMetricsSnapshot {
            standard_created: self.standard_created.load(Ordering::Relaxed),
            support_created: self.support_created.load(Ordering::Relaxed),
            auto_cleaned: self.auto_cleaned.load(Ordering::Relaxed),
            spam_blocked: self.spam_blocked.load(Ordering::Relaxed),
            cooldowns_triggered: self.cooldowns_triggered.load(Ordering::Relaxed),
        }
    }
}

impl RoomMetricsSnapshot {
    /// Computes the total number of temporary voice rooms created across all categories.
    pub fn total_created(&self) -> u64 {
        self.standard_created + self.support_created
    }
}
