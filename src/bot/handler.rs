use std::sync::Arc;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use serenity::all::{
    ActivityData, Context, EventHandler, Guild, GuildChannel, GuildId, Message, Ready,
    UnavailableGuild, VoiceState,
};
use tracing::info;

use crate::bot::voice;
use crate::state::AppState;

/// Gateway event handler routing voice room triggers, auto-cleanups, and guild lifecycle updates.
pub struct BotHandler {
    pub state: Arc<AppState>,
}

#[async_trait]
impl EventHandler for BotHandler {
    /// Initializes bot presence, online status, and guild telemetry once connected to Discord.
    async fn ready(&self, ctx: Context, ready: Ready) {
        self.state.bot_online.store(true, Ordering::Relaxed);
        self.state
            .guild_count
            .store(ready.guilds.len(), Ordering::Relaxed);

        if let Ok(mut name) = self.state.bot_name.write() {
            *name = ready.user.name.clone();
        }

        ctx.set_activity(Some(ActivityData::watching("Create * room • Voice Engine")));

        info!("Connected to Discord as {}", ready.user.name);
        self.state.push_activity(
            "Discord Gateway",
            "Connected",
            format!(
                "Logged in as {} ({} servers)",
                ready.user.name,
                ready.guilds.len()
            ),
        );
    }

    /// Updates cached server count once initial guild shards finish loading.
    async fn cache_ready(&self, ctx: Context, guilds: Vec<GuildId>) {
        self.state
            .guild_count
            .store(guilds.len().max(ctx.cache.guild_count()), Ordering::Relaxed);
    }

    /// Keeps guild telemetry count accurate when the bot joins a new server.
    async fn guild_create(&self, ctx: Context, _guild: Guild, _is_new: Option<bool>) {
        self.state
            .guild_count
            .store(ctx.cache.guild_count(), Ordering::Relaxed);
    }

    /// Purges tracked rooms and updates guild count if the bot leaves or is removed from a server.
    async fn guild_delete(&self, ctx: Context, incomplete: UnavailableGuild, _full: Option<Guild>) {
        if !incomplete.unavailable {
            self.state.clear_guild_rooms(incomplete.id);
        }
        self.state
            .guild_count
            .store(ctx.cache.guild_count(), Ordering::Relaxed);
    }

    /// Evicts a tracked temporary room immediately if an administrator manually deletes the channel.
    async fn channel_delete(
        &self,
        _ctx: Context,
        channel: GuildChannel,
        _messages: Option<Vec<Message>>,
    ) {
        self.state.remove_room(channel.id);
    }

    /// Routes all voice channel joins, switches, and disconnects to the fast parallel voice engine.
    async fn voice_state_update(&self, ctx: Context, old: Option<VoiceState>, new: VoiceState) {
        voice::handle_voice_state_update(&ctx, &self.state, old, new).await;
    }
}
