use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::extract::State;
use serde::Serialize;

use crate::state::metrics::RoomMetricsSnapshot;
use crate::state::ratelimit::CooldownView;
use crate::state::{ActiveRoomSnapshot, ActivityEntry, AppState};

/// Complete real-time telemetry payload served to the English web analytics dashboard.
#[derive(Serialize)]
pub struct DashboardStats {
    pub bot_name: String,
    pub bot_online: bool,
    pub spam_policy: String,
    pub uptime_secs: u64,
    pub guild_count: usize,
    pub active_room_count: usize,
    pub active_voice_users: usize,
    pub peak_concurrent_rooms: usize,
    pub total_rooms_created: u64,
    pub total_voice_seconds: u64,
    pub memory_mb: f64,
    pub cpu_percent: f32,
    pub room_metrics: RoomMetricsSnapshot,
    pub active_rooms: Vec<ActiveRoomSnapshot>,
    pub active_cooldowns: Vec<CooldownView>,
    pub recent_activities: Vec<ActivityEntry>,
}

/// Lightweight health status payload for uptime monitors and reverse proxies.
#[derive(Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub uptime_secs: u64,
}

/// Handles `GET /api/stats` by assembling current process metrics, active rooms, and lifecycle counters.
pub async fn get_stats(State(state): State<Arc<AppState>>) -> Json<DashboardStats> {
    let bot_name = state
        .bot_name
        .read()
        .map(|n| n.clone())
        .unwrap_or_else(|_| "VoiceRoom".to_string());

    let (mem_bytes, cpu_percent) = state.process_resources();
    let memory_mb = (mem_bytes as f64) / (1024.0 * 1024.0);

    let (active_rooms, active_voice_users, total_voice_seconds) = state.snapshot_active_rooms();
    let active_room_count = active_rooms.len();
    let room_metrics = state.snapshot_room_metrics();

    Json(DashboardStats {
        bot_name,
        bot_online: state.bot_online.load(Ordering::Relaxed),
        spam_policy: state.config.spam_policy.clone(),
        uptime_secs: state.started_at.elapsed().as_secs(),
        guild_count: state.guild_count.load(Ordering::Relaxed),
        active_room_count,
        active_voice_users,
        peak_concurrent_rooms: state.peak_concurrent_rooms.load(Ordering::Relaxed),
        total_rooms_created: room_metrics.total_created(),
        total_voice_seconds,
        memory_mb: (memory_mb * 100.0).round() / 100.0,
        cpu_percent: (cpu_percent * 10.0).round() / 10.0,
        room_metrics,
        active_rooms,
        active_cooldowns: state.active_cooldowns(),
        recent_activities: state.recent_activities(),
    })
}

/// Handles `GET /api/health` for fast process liveness checks.
pub async fn get_health(State(state): State<Arc<AppState>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        uptime_secs: state.started_at.elapsed().as_secs(),
    })
}
