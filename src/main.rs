#![deny(unused)]

mod bot;
mod config;
mod state;
mod web;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use tokio::sync::watch;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use crate::config::AppConfig;
use crate::state::AppState;

/// Application entry point coordinating logging, shared in-memory state, web analytics, and Discord gateway lifecycle.
#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();

    let config = AppConfig::from_env()?;
    let state = AppState::new(config.clone());

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let web_state = Arc::clone(&state);
    let web_shutdown = shutdown_rx.clone();
    let web_handle = tokio::spawn(async move {
        if let Err(err) = web::run_web_server(config.web_addr, web_state, web_shutdown).await {
            error!("Web dashboard server error: {err:#}");
        }
    });

    if let Some(token) = config.discord_token.clone() {
        let mut discord_client = bot::build_discord_client(&token, Arc::clone(&state)).await?;
        let shard_manager = Arc::clone(&discord_client.shard_manager);
        let cache = Arc::clone(&discord_client.cache);
        let http = Arc::clone(&discord_client.http);

        let reaper_state = Arc::clone(&state);
        let reaper_cache = Arc::clone(&cache);
        let reaper_http = Arc::clone(&http);
        let mut reaper_shutdown = shutdown_rx;
        let reaper_handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(30));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        reaper_state.run_maintenance();
                        bot::voice::reconcile_all_guilds(&reaper_cache, &reaper_http, &reaper_state).await;
                    }
                    _ = reaper_shutdown.changed() => break,
                }
            }
        });

        let bot_handle = tokio::spawn(async move {
            if let Err(err) = discord_client.start().await {
                error!("Discord gateway client stopped: {err:#}");
            }
        });

        let _ = tokio::signal::ctrl_c().await;
        info!("Shutting down Discord shards, cleaning empty rooms, and stopping web server...");

        let _ = shutdown_tx.send(true);
        shard_manager.shutdown_all().await;
        bot::voice::cleanup_empty_rooms_on_exit(&cache, &http, &state).await;

        let _ = tokio::join!(bot_handle, reaper_handle, web_handle);
    } else {
        warn!(
            "DISCORD_TOKEN is not set in .env — running in Web Analytics Preview Mode at http://{}",
            config.web_addr
        );
        state.push_activity(
            "Configuration",
            "Preview Mode",
            "Set DISCORD_TOKEN in .env to connect the bot to Discord",
        );

        let _ = tokio::signal::ctrl_c().await;
        info!("Shutting down web server...");
        let _ = shutdown_tx.send(true);
        let _ = web_handle.await;
    }

    Ok(())
}

/// Configures structured console logging with sensible defaults (`info` level).
fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("voicechannelbot=info,tower_http=warn,serenity=warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .init();
}
