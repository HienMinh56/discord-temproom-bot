pub mod metrics;
pub mod ratelimit;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dashmap::DashMap;
use serde::Serialize;
use serenity::model::id::{ChannelId, GuildId};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::config::AppConfig;
use crate::state::metrics::{RoomMetrics, RoomMetricsSnapshot};
use crate::state::ratelimit::{CooldownView, RateLimitOutcome, SpamGuard};

const MAX_ACTIVITY_LOGS: usize = 40;

/// Metadata for a currently active temporary voice room managed in memory.
#[derive(Clone, Debug)]
pub struct ActiveRoom {
    pub channel_id: ChannelId,
    pub guild_id: GuildId,
    pub guild_name: String,
    pub trigger_channel_id: ChannelId,
    pub owner_name: String,
    pub room_name: String,
    pub topic_tag: String,
    pub is_support: bool,
    pub created_at_secs: u64,
    pub member_count: usize,
}

/// String-ID safe view of an active temporary room for browser JavaScript consumption.
#[derive(Clone, Debug, Serialize)]
pub struct ActiveRoomSnapshot {
    pub channel_id: String,
    pub guild_name: String,
    pub owner_name: String,
    pub room_name: String,
    pub topic_tag: String,
    pub is_support: bool,
    pub created_at_secs: u64,
    pub member_count: usize,
}

impl From<&ActiveRoom> for ActiveRoomSnapshot {
    /// Converts an internal `ActiveRoom` into a JSON-safe snapshot with stringified Snowflake IDs.
    fn from(room: &ActiveRoom) -> Self {
        Self {
            channel_id: room.channel_id.get().to_string(),
            guild_name: room.guild_name.clone(),
            owner_name: room.owner_name.clone(),
            room_name: room.room_name.clone(),
            topic_tag: room.topic_tag.clone(),
            is_support: room.is_support,
            created_at_secs: room.created_at_secs,
            member_count: room.member_count,
        }
    }
}

/// Single bounded activity event displayed on the live web dashboard.
#[derive(Clone, Debug, Serialize)]
pub struct ActivityEntry {
    pub timestamp_secs: u64,
    pub guild: String,
    pub action: String,
    pub detail: String,
}

/// Throttled process resource reader that inspects only the current PID to avoid OS scan overhead.
struct ProcessMonitor {
    system: System,
    pid: Option<Pid>,
    last_refresh: Instant,
    cached_memory_bytes: u64,
    cached_cpu_percent: f32,
}

impl ProcessMonitor {
    /// Initializes a lightweight process monitor bound strictly to the current process ID.
    fn new() -> Self {
        Self {
            system: System::new(),
            pid: sysinfo::get_current_pid().ok(),
            last_refresh: Instant::now()
                .checked_sub(Duration::from_secs(10))
                .unwrap_or_else(Instant::now),
            cached_memory_bytes: 0,
            cached_cpu_percent: 0.0,
        }
    }

    /// Refreshes memory and CPU metrics for the current process at most once every 2 seconds.
    fn sample(&mut self) -> (u64, f32) {
        if self.last_refresh.elapsed() >= Duration::from_secs(2) {
            if let Some(pid) = self.pid {
                let kind = ProcessRefreshKind::nothing().with_memory().with_cpu();
                self.system
                    .refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, kind);
                if let Some(proc_info) = self.system.process(pid) {
                    self.cached_memory_bytes = proc_info.memory();
                    self.cached_cpu_percent = proc_info.cpu_usage();
                }
            }
            self.last_refresh = Instant::now();
        }
        (self.cached_memory_bytes, self.cached_cpu_percent)
    }
}

/// Shared, thread-safe, memory-bounded application state used by Discord and Web modules.
pub struct AppState {
    pub config: AppConfig,
    pub started_at: Instant,
    pub bot_online: AtomicBool,
    pub bot_name: RwLock<String>,
    pub guild_count: AtomicUsize,
    pub peak_concurrent_rooms: AtomicUsize,
    pub total_voice_seconds: AtomicU64,
    pub room_metrics: RoomMetrics,
    pub active_rooms: DashMap<ChannelId, ActiveRoom>,
    spam_guard: Mutex<SpamGuard>,
    activity_log: Mutex<VecDeque<ActivityEntry>>,
    process_monitor: Mutex<ProcessMonitor>,
}

impl AppState {
    /// Constructs a new pure in-memory `AppState` with bounded ring buffers and atomic counters.
    pub fn new(config: AppConfig) -> Arc<Self> {
        let spam_guard = SpamGuard::new(
            config.spam_max_creations,
            config.spam_window_secs,
            config.spam_cooldown_secs,
        );

        let state = Arc::new(Self {
            config,
            started_at: Instant::now(),
            bot_online: AtomicBool::new(false),
            bot_name: RwLock::new("Offline (Web Preview Mode)".to_string()),
            guild_count: AtomicUsize::new(0),
            peak_concurrent_rooms: AtomicUsize::new(0),
            total_voice_seconds: AtomicU64::new(0),
            room_metrics: RoomMetrics::default(),
            active_rooms: DashMap::new(),
            spam_guard: Mutex::new(spam_guard),
            activity_log: Mutex::new(VecDeque::with_capacity(MAX_ACTIVITY_LOGS)),
            process_monitor: Mutex::new(ProcessMonitor::new()),
        });

        state.push_activity(
            "System",
            "Startup",
            "Analytics engine and temporary voice manager initialized",
        );
        state
    }

    /// Returns the current Unix epoch timestamp in seconds.
    pub fn unix_now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|dur| dur.as_secs())
            .unwrap_or(0)
    }

    /// Acquires an in-flight creation guard for `user_id` to prevent concurrent duplicate triggers.
    pub fn try_acquire_inflight(&self, user_id: u64) -> bool {
        self.spam_guard
            .lock()
            .map(|mut guard| guard.try_acquire_inflight(user_id))
            .unwrap_or(false)
    }

    /// Releases the in-flight creation guard for `user_id`.
    pub fn release_inflight(&self, user_id: u64) {
        if let Ok(mut guard) = self.spam_guard.lock() {
            guard.release_inflight(user_id);
        }
    }

    /// Evaluates anti-spam limits for `user_id` and records a room creation attempt.
    pub fn check_rate_limit(&self, user_id: u64, username: &str) -> RateLimitOutcome {
        self.spam_guard
            .lock()
            .map(|mut guard| guard.check_and_record(user_id, username))
            .unwrap_or(RateLimitOutcome::Allowed)
    }

    /// Registers a newly created temporary voice room and increments lock-free atomic counters.
    pub fn register_room(&self, room: ActiveRoom) {
        let counter = if room.is_support {
            &self.room_metrics.support_created
        } else {
            &self.room_metrics.standard_created
        };
        counter.fetch_add(1, Ordering::Relaxed);

        let detail = if room.is_support {
            format!("{} created private support room '{}'", room.owner_name, room.room_name)
        } else {
            format!("{} created '{}'", room.owner_name, room.room_name)
        };
        self.push_activity(room.guild_name.clone(), "Room Created", detail);

        self.active_rooms.insert(room.channel_id, room);
        self.peak_concurrent_rooms
            .fetch_max(self.active_rooms.len(), Ordering::Relaxed);
    }

    /// Atomically removes a tracked temporary room, recording its elapsed lifetime in telemetry.
    pub fn remove_room(&self, channel_id: ChannelId) -> Option<ActiveRoom> {
        let (_, removed) = self.active_rooms.remove(&channel_id)?;
        let elapsed = Self::unix_now().saturating_sub(removed.created_at_secs);

        self.room_metrics
            .auto_cleaned
            .fetch_add(1, Ordering::Relaxed);
        self.total_voice_seconds
            .fetch_add(elapsed, Ordering::Relaxed);

        self.push_activity(
            removed.guild_name.clone(),
            "Room Cleaned",
            format!("Auto-deleted '{}' after {}s", removed.room_name, elapsed),
        );
        Some(removed)
    }

    /// Completely purges all tracked room entries belonging to a guild when the bot leaves that server.
    pub fn clear_guild_rooms(&self, guild_id: GuildId) {
        self.active_rooms.retain(|_, room| room.guild_id != guild_id);
    }

    /// Checks whether a Discord channel ID corresponds to an active bot-managed temporary room.
    pub fn is_tracked_room(&self, channel_id: ChannelId) -> bool {
        self.active_rooms.contains_key(&channel_id)
    }

    /// Checks in O(1) time without heap allocation whether `channel_id` was spawned from `trigger_id`.
    pub fn belongs_to_trigger(&self, channel_id: ChannelId, trigger_id: ChannelId) -> bool {
        self.active_rooms
            .get(&channel_id)
            .is_some_and(|room| room.trigger_channel_id == trigger_id)
    }

    /// Updates the live voice participant count for an active temporary room.
    pub fn update_room_members(&self, channel_id: ChannelId, member_count: usize) {
        if let Some(mut room) = self.active_rooms.get_mut(&channel_id) {
            room.member_count = member_count;
        }
    }

    /// Returns all active temporary room channel IDs spawned from a specific trigger channel.
    pub fn trigger_group_channel_ids(&self, trigger_id: ChannelId) -> Vec<ChannelId> {
        self.active_rooms
            .iter()
            .filter(|entry| entry.value().trigger_channel_id == trigger_id)
            .map(|entry| *entry.key())
            .collect()
    }

    /// Returns a cloned snapshot of all currently active temporary rooms for background reconciliation.
    pub fn tracked_rooms(&self) -> Vec<ActiveRoom> {
        self.active_rooms
            .iter()
            .map(|entry| entry.value().clone())
            .collect()
    }

    /// Collects sorted active room snapshots, live user count, and cumulative voice seconds in one single pass.
    pub fn snapshot_active_rooms(&self) -> (Vec<ActiveRoomSnapshot>, usize, u64) {
        let now = Self::unix_now();
        let mut active_users = 0usize;
        let mut open_secs = 0u64;
        let mut list = Vec::with_capacity(self.active_rooms.len());

        for entry in self.active_rooms.iter() {
            let room = entry.value();
            active_users += room.member_count;
            open_secs = open_secs.saturating_add(now.saturating_sub(room.created_at_secs));
            list.push(ActiveRoomSnapshot::from(room));
        }

        list.sort_by_key(|room| std::cmp::Reverse(room.created_at_secs));
        let cumulative_secs = self
            .total_voice_seconds
            .load(Ordering::Relaxed)
            .saturating_add(open_secs);

        (list, active_users, cumulative_secs)
    }

    /// Records a blocked spam attempt and optional 30-minute cooldown trigger.
    pub fn record_spam_block(&self, guild_name: &str, actor_name: &str, newly_penalized: bool) {
        self.room_metrics
            .spam_blocked
            .fetch_add(1, Ordering::Relaxed);
        if newly_penalized {
            self.room_metrics
                .cooldowns_triggered
                .fetch_add(1, Ordering::Relaxed);
            self.push_activity(
                guild_name,
                "Spam Cooldown",
                format!(
                    "{actor_name} placed on {}m cooldown (>{} rooms / {}s)",
                    self.config.spam_cooldown_secs / 60,
                    self.config.spam_max_creations,
                    self.config.spam_window_secs
                ),
            );
        }
    }

    /// Returns a point-in-time snapshot of all room lifecycle counters.
    pub fn snapshot_room_metrics(&self) -> RoomMetricsSnapshot {
        self.room_metrics.snapshot()
    }

    /// Returns a list of users currently serving an anti-spam cooldown penalty.
    pub fn active_cooldowns(&self) -> Vec<CooldownView> {
        self.spam_guard
            .lock()
            .map(|guard| guard.active_cooldowns())
            .unwrap_or_default()
    }

    /// Purges expired anti-spam records and compacts idle map allocations to keep heap usage minimal.
    pub fn run_maintenance(&self) {
        if let Ok(mut guard) = self.spam_guard.lock() {
            guard.prune_expired();
        }
        if self.active_rooms.is_empty() && self.active_rooms.capacity() > 64 {
            self.active_rooms.shrink_to_fit();
        }
    }

    /// Appends an event to the fixed-capacity activity ring buffer, evicting the oldest entry if full.
    pub fn push_activity(
        &self,
        guild: impl Into<String>,
        action: impl Into<String>,
        detail: impl Into<String>,
    ) {
        let timestamp_secs = Self::unix_now();

        if let Ok(mut log) = self.activity_log.lock() {
            if log.len() >= MAX_ACTIVITY_LOGS {
                log.pop_front();
            }
            log.push_back(ActivityEntry {
                timestamp_secs,
                guild: guild.into(),
                action: action.into(),
                detail: detail.into(),
            });
        }
    }

    /// Returns recent activity entries ordered from newest to oldest.
    pub fn recent_activities(&self) -> Vec<ActivityEntry> {
        self.activity_log
            .lock()
            .map(|log| log.iter().rev().cloned().collect())
            .unwrap_or_default()
    }

    /// Samples current process resident memory (bytes) and CPU usage percentage.
    pub fn process_resources(&self) -> (u64, f32) {
        self.process_monitor
            .lock()
            .map(|mut monitor| monitor.sample())
            .unwrap_or((0, 0.0))
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    use serenity::model::id::{ChannelId, GuildId};

    use super::{ActiveRoom, AppState, MAX_ACTIVITY_LOGS};
    use crate::config::AppConfig;

    /// Builds an isolated `AppState` instance for deterministic unit testing.
    fn sample_state() -> std::sync::Arc<AppState> {
        let cfg = AppConfig {
            discord_token: None,
            web_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 3001),
            spam_max_creations: 5,
            spam_window_secs: 180,
            spam_cooldown_secs: 1800,
            spam_policy: "5 / 3m → 30m".to_string(),
        };
        AppState::new(cfg)
    }

    /// Ensures the activity ring buffer never exceeds `MAX_ACTIVITY_LOGS` entries.
    #[test]
    fn caps_activity_ring_buffer_size() {
        let state = sample_state();
        for idx in 0..75 {
            state.push_activity("Guild", "Room Created", format!("Room #{idx}"));
        }
        let items = state.recent_activities();
        assert_eq!(items.len(), MAX_ACTIVITY_LOGS);
        assert_eq!(items[0].detail, "Room #74");
    }

    /// Verifies atomic room counters, O(1) trigger lookup, single-pass snapshots, and removal cleanup.
    #[test]
    fn tracks_room_lifecycle_and_metrics() {
        let state = sample_state();
        let ch_id = ChannelId::new(2001);
        let trigger_id = ChannelId::new(100);
        let guild_id = GuildId::new(1001);

        state.register_room(ActiveRoom {
            channel_id: ch_id,
            guild_id,
            guild_name: "Test Server".to_string(),
            trigger_channel_id: trigger_id,
            owner_name: "Minh".to_string(),
            room_name: "[Support] Minh's room".to_string(),
            topic_tag: "Support".to_string(),
            is_support: true,
            created_at_secs: AppState::unix_now(),
            member_count: 2,
        });

        assert!(state.is_tracked_room(ch_id));
        assert!(state.belongs_to_trigger(ch_id, trigger_id));

        let (rooms, users, _) = state.snapshot_active_rooms();
        assert_eq!(rooms.len(), 1);
        assert_eq!(users, 2);

        assert!(state.remove_room(ch_id).is_some());
        assert!(!state.is_tracked_room(ch_id));

        let snap = state.snapshot_room_metrics();
        assert_eq!(snap.support_created, 1);
        assert_eq!(snap.auto_cleaned, 1);
        assert_eq!(snap.total_created(), 1);
    }
}
