use std::env;
use std::net::SocketAddr;

use anyhow::{Context, Result};

/// Holds validated runtime configuration loaded from environment variables.
#[derive(Clone, Debug)]
pub struct AppConfig {
    pub discord_token: Option<String>,
    pub web_addr: SocketAddr,
    pub spam_max_creations: usize,
    pub spam_window_secs: u64,
    pub spam_cooldown_secs: u64,
    pub spam_policy: String,
}

impl AppConfig {
    /// Loads and parses application configuration from `.env` and process environment.
    pub fn from_env() -> Result<Self> {
        let _ = dotenvy::dotenv();

        let discord_token = env::var("DISCORD_TOKEN")
            .ok()
            .map(|val| val.trim().to_string())
            .filter(|val| {
                !val.is_empty()
                    && val != "your_discord_bot_token_here"
                    && val != "ENTER_YOUR_BOT_TOKEN_HERE"
            });

        let raw_addr = env::var("WEB_ADDR").unwrap_or_else(|_| "127.0.0.1:3001".to_string());
        let web_addr: SocketAddr = raw_addr
            .parse()
            .with_context(|| format!("Invalid WEB_ADDR socket address: {raw_addr}"))?;

        let spam_max_creations = parse_env_u64("SPAM_MAX_CREATIONS", 5).clamp(1, 50) as usize;
        let spam_window_secs = parse_env_u64("SPAM_WINDOW_SECS", 180).max(10);
        let spam_cooldown_secs = parse_env_u64("SPAM_COOLDOWN_SECS", 1800).max(10);

        let spam_policy = format!(
            "{spam_max_creations} / {}m → {}m",
            (spam_window_secs / 60).max(1),
            (spam_cooldown_secs / 60).max(1)
        );

        Ok(Self {
            discord_token,
            web_addr,
            spam_max_creations,
            spam_window_secs,
            spam_cooldown_secs,
            spam_policy,
        })
    }
}

/// Parses an unsigned integer environment variable, falling back to `default` if absent or invalid.
fn parse_env_u64(key: &str, default: u64) -> u64 {
    env::var(key)
        .ok()
        .and_then(|val| val.trim().parse::<u64>().ok())
        .unwrap_or(default)
}
