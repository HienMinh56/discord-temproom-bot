use std::sync::Arc;

use serenity::all::{
    Cache, ChannelId, ChannelType, Context, CreateChannel, CreateMessage, GuildId, Http,
    PermissionOverwrite, PermissionOverwriteType, Permissions, RoleId, UserId, VoiceState,
};
use tracing::{info, warn};

use crate::bot::parser::{
    TriggerSpec, format_duration_en, format_temp_room_name, parse_trigger_channel,
};
use crate::state::ratelimit::RateLimitOutcome;
use crate::state::{ActiveRoom, AppState};

struct TriggerContext {
    guild_name: String,
    trigger_id: ChannelId,
    parent_id: Option<ChannelId>,
    trigger_position: u16,
    support_overwrites: Vec<PermissionOverwrite>,
    needs_background_reorder: bool,
    spec: TriggerSpec,
}

/// Processes a Discord `voice_state_update` event, running old-room deletion and new-room creation in parallel.
pub async fn handle_voice_state_update(
    ctx: &Context,
    state: &Arc<AppState>,
    old: Option<VoiceState>,
    new: VoiceState,
) {
    let Some(guild_id) = new.guild_id.or_else(|| old.as_ref().and_then(|o| o.guild_id)) else {
        return;
    };

    let old_channel = old.as_ref().and_then(|o| o.channel_id);
    let new_channel = new.channel_id;

    if old_channel == new_channel {
        return;
    }

    // 1. Spawn old temporary room cleanup immediately in parallel without cloning full Context.
    if let Some(left_id) = old_channel
        && state.is_tracked_room(left_id)
    {
        let cache = Arc::clone(&ctx.cache);
        let http = Arc::clone(&ctx.http);
        let state_bg = Arc::clone(state);
        tokio::spawn(async move {
            cleanup_or_update_room(&cache, &http, &state_bg, guild_id, left_id).await;
        });
    }

    // 2. Update member count if joining an existing tracked temporary room, or trigger new room creation.
    if let Some(joined_id) = new_channel {
        if state.is_tracked_room(joined_id) {
            let count = count_voice_members(&ctx.cache, guild_id, joined_id);
            state.update_room_members(joined_id, count);
            return;
        }

        process_potential_trigger(ctx, state, guild_id, joined_id, &new).await;
    }
}

/// Periodically sweeps orphan empty rooms across cached guilds as a safety net against missed gateway events.
pub async fn reconcile_all_guilds(cache: &Cache, http: &Http, state: &AppState) {
    let now_secs = AppState::unix_now();

    for room in state.tracked_rooms() {
        if now_secs.saturating_sub(room.created_at_secs) < 15 {
            continue;
        }
        reconcile_single_room(cache, http, state, &room).await;
    }
}

/// Deletes any currently empty tracked temporary rooms prior to graceful process exit (`Ctrl+C`).
pub async fn cleanup_empty_rooms_on_exit(cache: &Cache, http: &Http, state: &AppState) {
    for room in state.tracked_rooms() {
        reconcile_single_room(cache, http, state, &room).await;
    }
}

/// Verifies a single tracked room against the guild cache, deleting it if empty or removing it if missing.
async fn reconcile_single_room(cache: &Cache, http: &Http, state: &AppState, room: &ActiveRoom) {
    let channel_exists = {
        let Some(guild) = cache.guild(room.guild_id) else {
            return;
        };
        guild.channels.contains_key(&room.channel_id)
    };

    if !channel_exists {
        state.remove_room(room.channel_id);
        return;
    }

    let count = count_voice_members(cache, room.guild_id, room.channel_id);
    if count == 0 {
        if state.remove_room(room.channel_id).is_some() {
            let _ = room.channel_id.delete(http).await;
            info!("Cleaned up empty temporary room '{}'", room.room_name);
        }
    } else {
        state.update_room_members(room.channel_id, count);
    }
}

/// Deletes a tracked temporary room immediately once empty, or updates its live member count.
async fn cleanup_or_update_room(
    cache: &Cache,
    http: &Http,
    state: &AppState,
    guild_id: GuildId,
    channel_id: ChannelId,
) {
    let remaining = count_voice_members(cache, guild_id, channel_id);
    if remaining > 0 {
        state.update_room_members(channel_id, remaining);
        return;
    }

    if let Some(removed) = state.remove_room(channel_id) {
        if let Err(err) = channel_id.delete(http).await {
            warn!(
                "Failed to delete empty temp room '{}' ({}): {err}",
                removed.room_name, channel_id
            );
        } else {
            info!(
                "Auto-deleted empty temp room '{}' in '{}'",
                removed.room_name, removed.guild_name
            );
        }
    }
}

/// Handles a user clicking a `Create <topic> room` trigger channel with zero blocking overhead before REST creation.
async fn process_potential_trigger(
    ctx: &Context,
    state: &Arc<AppState>,
    guild_id: GuildId,
    joined_channel_id: ChannelId,
    voice_state: &VoiceState,
) {
    if voice_state.member.as_ref().is_some_and(|m| m.user.bot) {
        return;
    }

    let Some(trigger) = inspect_trigger_channel(&ctx.cache, state, guild_id, joined_channel_id)
    else {
        return;
    };

    let user_id = voice_state.user_id;
    let user_display = resolve_display_name_fast(&ctx.cache, guild_id, user_id, voice_state);

    if !state.try_acquire_inflight(user_id.get()) {
        return;
    }

    if let RateLimitOutcome::Blocked {
        remaining_secs,
        should_dm,
        newly_penalized,
    } = state.check_rate_limit(user_id.get(), &user_display)
    {
        state.release_inflight(user_id.get());
        state.record_spam_block(&trigger.guild_name, &user_display, newly_penalized);

        if should_dm {
            let http = Arc::clone(&ctx.http);
            let guild_name = trigger.guild_name;
            let max_creations = state.config.spam_max_creations;
            let window_secs = state.config.spam_window_secs;
            tokio::spawn(async move {
                send_cooldown_dm(
                    &http,
                    user_id,
                    &guild_name,
                    remaining_secs,
                    max_creations,
                    window_secs,
                )
                .await;
            });
        }

        if let Err(err) = guild_id.disconnect_member(&ctx.http, user_id).await {
            warn!("Could not disconnect rate-limited user {user_id}: {err}");
        }
        return;
    }

    create_and_move_user(ctx, state, guild_id, user_id, user_display, trigger).await;
    state.release_inflight(user_id.get());
}

/// Creates the temporary voice room and moves the user immediately on the critical path, deferring any reorder.
async fn create_and_move_user(
    ctx: &Context,
    state: &Arc<AppState>,
    guild_id: GuildId,
    user_id: UserId,
    user_display: String,
    trigger: TriggerContext,
) {
    let room_name = format_temp_room_name(&trigger.spec.topic_tag, &user_display);
    let is_support = trigger.spec.is_support;

    let mut builder = CreateChannel::new(&room_name)
        .kind(ChannelType::Voice)
        .position(trigger.trigger_position);

    if let Some(parent_id) = trigger.parent_id {
        builder = builder.category(parent_id);
    }

    if is_support {
        let bot_id = ctx.cache.current_user().id;
        let overwrites =
            build_support_overwrites(guild_id, user_id, bot_id, &trigger.support_overwrites);
        builder = builder.permissions(overwrites);
    }

    let created = match guild_id.create_channel(&ctx.http, builder).await {
        Ok(ch) => ch,
        Err(err) => {
            warn!(
                "Failed to create temporary room '{}' in '{}': {err}",
                room_name, trigger.guild_name
            );
            return;
        }
    };

    info!(
        "Created temp room '{}' (support={}) for '{}' in '{}'",
        room_name, is_support, user_display, trigger.guild_name
    );

    let parent_id = trigger.parent_id;
    let trigger_id = trigger.trigger_id;
    let needs_reorder = trigger.needs_background_reorder;

    // Move owned Strings directly into ActiveRoom without extra heap `.clone()` allocations.
    state.register_room(ActiveRoom {
        channel_id: created.id,
        guild_id,
        guild_name: trigger.guild_name,
        trigger_channel_id: trigger_id,
        owner_name: user_display,
        room_name,
        topic_tag: trigger.spec.topic_tag,
        is_support,
        created_at_secs: AppState::unix_now(),
        member_count: 1,
    });

    if let Err(err) = guild_id.move_member(&ctx.http, user_id, created.id).await {
        warn!("Creator left voice before move into {} completed ({err}); cleaning up", created.id);
        if count_voice_members(&ctx.cache, guild_id, created.id) == 0
            && state.remove_room(created.id).is_some()
        {
            let _ = created.id.delete(&ctx.http).await;
        }
        return;
    }

    if needs_reorder {
        let cache = Arc::clone(&ctx.cache);
        let http = Arc::clone(&ctx.http);
        let state_bg = Arc::clone(state);
        let new_id = created.id;
        tokio::spawn(async move {
            reorder_below_existing_group(&cache, &http, &state_bg, guild_id, parent_id, trigger_id, new_id)
                .await;
        });
    }
}

/// Builds strict private ACL overwrites for Support rooms: blocks `@everyone`, allows user, bot, and allowed trigger roles.
fn build_support_overwrites(
    guild_id: GuildId,
    owner_id: UserId,
    bot_id: UserId,
    trigger_overwrites: &[PermissionOverwrite],
) -> Vec<PermissionOverwrite> {
    let everyone_role = RoleId::new(guild_id.get());
    let mut result = Vec::with_capacity(trigger_overwrites.len() + 3);

    result.push(PermissionOverwrite {
        allow: Permissions::empty(),
        deny: Permissions::VIEW_CHANNEL | Permissions::CONNECT,
        kind: PermissionOverwriteType::Role(everyone_role),
    });

    let staff_gate = Permissions::VIEW_CHANNEL
        | Permissions::CONNECT
        | Permissions::MANAGE_CHANNELS
        | Permissions::MOVE_MEMBERS;

    for ow in trigger_overwrites {
        if let PermissionOverwriteType::Role(role_id) = ow.kind
            && role_id != everyone_role
            && ow.allow.intersects(staff_gate)
        {
            result.push(PermissionOverwrite {
                allow: ow.allow
                    | Permissions::VIEW_CHANNEL
                    | Permissions::CONNECT
                    | Permissions::SPEAK
                    | Permissions::STREAM
                    | Permissions::USE_VAD,
                deny: Permissions::empty(),
                kind: PermissionOverwriteType::Role(role_id),
            });
        }
    }

    let member_voice_perms = Permissions::VIEW_CHANNEL
        | Permissions::CONNECT
        | Permissions::SPEAK
        | Permissions::STREAM
        | Permissions::USE_VAD;

    result.push(PermissionOverwrite {
        allow: member_voice_perms,
        deny: Permissions::empty(),
        kind: PermissionOverwriteType::Member(owner_id),
    });

    result.push(PermissionOverwrite {
        allow: Permissions::VIEW_CHANNEL
            | Permissions::MANAGE_CHANNELS
            | Permissions::CONNECT
            | Permissions::MOVE_MEMBERS,
        deny: Permissions::empty(),
        kind: PermissionOverwriteType::Member(bot_id),
    });

    result
}

/// Reorders sibling voice channels in the background when an unrelated channel shared the same raw position integer.
async fn reorder_below_existing_group(
    cache: &Cache,
    http: &Http,
    state: &AppState,
    guild_id: GuildId,
    parent_id: Option<ChannelId>,
    trigger_id: ChannelId,
    new_channel_id: ChannelId,
) {
    let group_ids = state.trigger_group_channel_ids(trigger_id);

    let ordered_payload: Option<Vec<(ChannelId, u64)>> = {
        let Some(guild) = cache.guild(guild_id) else {
            return;
        };

        let mut siblings: Vec<(ChannelId, u16)> = guild
            .channels
            .values()
            .filter(|ch| {
                ch.kind == ChannelType::Voice
                    && ch.parent_id == parent_id
                    && ch.id != new_channel_id
            })
            .map(|ch| (ch.id, ch.position))
            .collect();

        siblings.sort_by_key(|&(id, pos)| (pos, id.get()));

        siblings
            .iter()
            .rposition(|&(id, _)| id == trigger_id || group_ids.contains(&id))
            .map(|idx| {
                siblings.insert(idx + 1, (new_channel_id, 0));
                siblings
                    .into_iter()
                    .enumerate()
                    .map(|(new_pos, (id, _))| (id, new_pos as u64))
                    .collect()
            })
    };

    if let Some(positions) = ordered_payload
        && let Err(err) = guild_id.reorder_channels(http, positions).await
    {
        warn!("Could not normalize voice channel positions in {guild_id}: {err}");
    }
}

/// Extracts trigger channel metadata synchronously with O(1) tie detection and zero overwrite cloning for non-support rooms.
fn inspect_trigger_channel(
    cache: &Cache,
    state: &AppState,
    guild_id: GuildId,
    channel_id: ChannelId,
) -> Option<TriggerContext> {
    let guild = cache.guild(guild_id)?;
    let channel = guild.channels.get(&channel_id)?;
    if channel.kind != ChannelType::Voice {
        return None;
    }

    let spec = parse_trigger_channel(&channel.name)?;

    let needs_background_reorder = guild.channels.values().any(|other| {
        other.id != channel.id
            && other.kind == ChannelType::Voice
            && other.parent_id == channel.parent_id
            && other.position == channel.position
            && other.id.get() > channel.id.get()
            && !state.belongs_to_trigger(other.id, channel.id)
    });

    let support_overwrites = if spec.is_support {
        channel.permission_overwrites.clone()
    } else {
        Vec::new()
    };

    Some(TriggerContext {
        guild_name: guild.name.clone(),
        trigger_id: channel.id,
        parent_id: channel.parent_id,
        trigger_position: channel.position,
        support_overwrites,
        needs_background_reorder,
        spec,
    })
}

/// Counts current voice participants inside `channel_id` using the in-memory guild voice state cache.
fn count_voice_members(cache: &Cache, guild_id: GuildId, channel_id: ChannelId) -> usize {
    cache.guild(guild_id).map_or(0, |guild| {
        guild
            .voice_states
            .values()
            .filter(|vs| vs.channel_id == Some(channel_id))
            .count()
    })
}

/// Resolves the member's display name synchronously from the voice event payload or guild cache.
fn resolve_display_name_fast(
    cache: &Cache,
    guild_id: GuildId,
    user_id: UserId,
    voice_state: &VoiceState,
) -> String {
    if let Some(member) = &voice_state.member {
        return member.display_name().to_string();
    }

    cache
        .guild(guild_id)
        .and_then(|g| g.members.get(&user_id).map(|m| m.display_name().to_string()))
        .unwrap_or_else(|| format!("User {}", user_id.get()))
}

/// Sends a polite English Direct Message informing a user of their temporary anti-spam cooldown.
async fn send_cooldown_dm(
    http: &Http,
    user_id: UserId,
    guild_name: &str,
    remaining_secs: u64,
    max_creations: usize,
    window_secs: u64,
) {
    let wait_str = format_duration_en(remaining_secs);
    let message = format!(
        "⏳ **Temporary Voice Room Cooldown**\n\
         You created temporary voice rooms too rapidly in **{guild_name}** \
         (limit: **{max_creations} rooms** within **{} minutes**).\n\
         Please wait **{wait_str}** before creating another voice room.",
        (window_secs / 60).max(1)
    );

    if let Ok(dm_channel) = user_id.create_dm_channel(http).await {
        let _ = dm_channel
            .send_message(http, CreateMessage::new().content(message))
            .await;
    }
}
