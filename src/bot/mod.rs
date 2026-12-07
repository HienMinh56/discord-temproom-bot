pub mod handler;
pub mod parser;
pub mod voice;

use std::sync::Arc;

use anyhow::{Context, Result};
use serenity::Client;
use serenity::all::GatewayIntents;
use serenity::cache::Settings as CacheSettings;

use crate::bot::handler::BotHandler;
use crate::state::AppState;

/// Builds a memory-tuned Serenity client retaining only guild channels and voice states in cache.
pub async fn build_discord_client(token: &str, state: Arc<AppState>) -> Result<Client> {
    let intents = GatewayIntents::GUILDS | GatewayIntents::GUILD_VOICE_STATES;

    // Disable message and global user maps to prevent unbounded RAM growth across large servers.
    let mut cache_settings = CacheSettings::default();
    cache_settings.max_messages = 0;
    cache_settings.cache_users = false;

    Client::builder(token, intents)
        .cache_settings(cache_settings)
        .event_handler(BotHandler { state })
        .await
        .context("Failed to initialize Discord client")
}
