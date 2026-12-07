use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use serde::Serialize;

const DM_NOTIFY_INTERVAL: Duration = Duration::from_secs(60);
const INFLIGHT_TTL: Duration = Duration::from_secs(10);

/// Represents the decision returned when a user attempts to create a temporary room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateLimitOutcome {
    Allowed,
    Blocked {
        remaining_secs: u64,
        should_dm: bool,
        newly_penalized: bool,
    },
}

/// Public read-only view of an active user cooldown for the web dashboard.
#[derive(Debug, Clone, Serialize)]
pub struct CooldownView {
    pub user_id: String,
    pub username: String,
    pub remaining_secs: u64,
}

#[derive(Debug)]
struct UserSpamEntry {
    username: String,
    recent_creations: VecDeque<Instant>,
    cooldown_until: Option<Instant>,
    last_dm_sent: Option<Instant>,
}

/// Tracks per-user room creation frequency and enforces temporary spam cooldowns.
pub struct SpamGuard {
    entries: HashMap<u64, UserSpamEntry>,
    in_flight: HashMap<u64, Instant>,
    max_creations: usize,
    window: Duration,
    cooldown: Duration,
}

impl SpamGuard {
    /// Creates a new bounded anti-spam guard with the specified sliding window and penalty duration.
    pub fn new(max_creations: usize, window_secs: u64, cooldown_secs: u64) -> Self {
        Self {
            entries: HashMap::new(),
            in_flight: HashMap::new(),
            max_creations,
            window: Duration::from_secs(window_secs),
            cooldown: Duration::from_secs(cooldown_secs),
        }
    }

    /// Acquires a short-lived per-user lock to prevent concurrent duplicate room creations.
    pub fn try_acquire_inflight(&mut self, user_id: u64) -> bool {
        let now = Instant::now();
        if let Some(&started) = self.in_flight.get(&user_id)
            && now.duration_since(started) < INFLIGHT_TTL
        {
            return false;
        }
        self.in_flight.insert(user_id, now);
        true
    }

    /// Releases the per-user in-flight room creation lock once creation finishes or aborts.
    pub fn release_inflight(&mut self, user_id: u64) {
        self.in_flight.remove(&user_id);
    }

    /// Evaluates whether a user may create a new room and records the attempt or triggers a cooldown.
    pub fn check_and_record(&mut self, user_id: u64, username: &str) -> RateLimitOutcome {
        let now = Instant::now();
        let entry = self.entries.entry(user_id).or_insert_with(|| UserSpamEntry {
            username: String::new(),
            recent_creations: VecDeque::with_capacity(self.max_creations),
            cooldown_until: None,
            last_dm_sent: None,
        });

        entry.username.clear();
        entry.username.push_str(username);

        if let Some(until_instant) = entry.cooldown_until {
            if until_instant > now {
                let remaining_secs = until_instant.duration_since(now).as_secs().max(1);
                let should_dm = should_send_dm(&mut entry.last_dm_sent, now);
                return RateLimitOutcome::Blocked {
                    remaining_secs,
                    should_dm,
                    newly_penalized: false,
                };
            }
            entry.cooldown_until = None;
            entry.last_dm_sent = None;
        }

        evict_stale_timestamps(&mut entry.recent_creations, now, self.window);

        if entry.recent_creations.len() >= self.max_creations {
            entry.recent_creations.clear();
            entry.cooldown_until = Some(now + self.cooldown);
            entry.last_dm_sent = Some(now);
            return RateLimitOutcome::Blocked {
                remaining_secs: self.cooldown.as_secs(),
                should_dm: true,
                newly_penalized: true,
            };
        }

        entry.recent_creations.push_back(now);
        RateLimitOutcome::Allowed
    }

    /// Returns a sorted list of users currently serving an anti-spam cooldown penalty.
    pub fn active_cooldowns(&self) -> Vec<CooldownView> {
        let now = Instant::now();
        let mut active: Vec<CooldownView> = self
            .entries
            .iter()
            .filter_map(|(&user_id, entry)| {
                let until = entry.cooldown_until?;
                (until > now).then(|| CooldownView {
                    user_id: user_id.to_string(),
                    username: entry.username.clone(),
                    remaining_secs: until.duration_since(now).as_secs().max(1),
                })
            })
            .collect();

        active.sort_by_key(|a| std::cmp::Reverse(a.remaining_secs));
        active
    }

    /// Purges expired user records and shrinks over-allocated hash maps to prevent memory growth.
    pub fn prune_expired(&mut self) {
        let now = Instant::now();
        let window = self.window;

        self.in_flight
            .retain(|_, started| now.duration_since(*started) < INFLIGHT_TTL);

        self.entries.retain(|_, entry| {
            if let Some(until) = entry.cooldown_until {
                if until > now {
                    return true;
                }
                entry.cooldown_until = None;
            }
            evict_stale_timestamps(&mut entry.recent_creations, now, window);
            !entry.recent_creations.is_empty()
        });

        compact_map(&mut self.entries);
        compact_map(&mut self.in_flight);
    }
}

/// Removes creation timestamps older than `window` from the front of the per-user deque.
fn evict_stale_timestamps(queue: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while let Some(&oldest) = queue.front() {
        if now.duration_since(oldest) > window {
            queue.pop_front();
        } else {
            break;
        }
    }
}

/// Determines whether a cooldown DM may be sent while respecting the per-user DM throttle interval.
fn should_send_dm(last_dm_sent: &mut Option<Instant>, now: Instant) -> bool {
    match *last_dm_sent {
        Some(prev) if now.duration_since(prev) < DM_NOTIFY_INTERVAL => false,
        _ => {
            *last_dm_sent = Some(now);
            true
        }
    }
}

/// Shrinks a HashMap's heap allocation when spare capacity grows disproportionately large.
fn compact_map<K: Eq + std::hash::Hash, V>(map: &mut HashMap<K, V>) {
    if map.capacity() > 64 && map.capacity() > map.len().saturating_mul(4) {
        map.shrink_to_fit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that exceeding the creation quota triggers a cooldown and throttles duplicate DMs.
    #[test]
    fn enforces_five_creations_then_cooldown() {
        let mut guard = SpamGuard::new(5, 180, 1800);
        for _ in 0..5 {
            assert_eq!(
                guard.check_and_record(42, "Minh"),
                RateLimitOutcome::Allowed
            );
        }

        assert!(matches!(
            guard.check_and_record(42, "Minh"),
            RateLimitOutcome::Blocked {
                should_dm: true,
                newly_penalized: true,
                ..
            }
        ));

        assert!(matches!(
            guard.check_and_record(42, "Minh"),
            RateLimitOutcome::Blocked {
                should_dm: false,
                newly_penalized: false,
                ..
            }
        ));
    }
}
