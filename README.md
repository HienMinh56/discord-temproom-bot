# VoiceRoom — Discord Temporary Voice Bot & Web Telemetry

A clean, memory-safe Discord temporary voice channel bot written in **Rust** (`Serenity` + `DashMap` + `Axum`) unified in structure and design with `musicbot`, featuring instant parallel room creation, private Support ACL inheritance, anti-spam protection, and a live English Web Analytics Dashboard.

## How It Works

| Trigger Channel Pattern | Generated Temporary Room | Access Control |
| :--- | :--- | :--- |
| `Create <Topic> room` *(e.g. `Create Gaming room`)* | `[Gaming] <User>'s room` | Public / inherits category permissions |
| `Create <*Support*> room` *(e.g. `Create Support room`)* | `[Support] <User>'s room` | Private: denies `@everyone`, allows creator, bot & roles permitted on the trigger channel |

- **Ordering:** New temporary rooms are placed below older rooms spawned from the same trigger channel.
- **Auto-Cleanup:** Temporary rooms are deleted immediately in parallel as soon as the last participant leaves (`0` members).
- **Anti-Spam Shield:** Creating more than `5` rooms within `3 minutes` triggers a `30-minute` cooldown, disconnects the user from the trigger channel, and sends a throttled English DM notification.

## Project Structure

```text
voicechannelbot/
├── .env.example          # Environment configuration template
├── Cargo.toml            # Rust dependencies & release LTO profile (aligned with musicbot)
├── static/               # English Web Analytics Dashboard frontend
│   ├── index.html        # Telemetry layout & KPI cards
│   ├── styles.css        # GPU-friendly responsive dark studio styling
│   └── app.js            # Live polling, AbortController, DOM diffing & Canvas RAM sparkline
└── src/
    ├── main.rs           # Entry point, Web Preview Mode fallback & graceful Ctrl+C cleanup
    ├── config/
    │   └── mod.rs        # Validated .env runtime settings (WEB_ADDR=127.0.0.1:3001)
    ├── state/
    │   ├── mod.rs        # Pure in-memory DashMap, bounded 40-item ring buffer & PID monitor
    │   ├── metrics.rs    # Lock-free AtomicU64 room lifecycle counters
    │   └── ratelimit.rs  # Sliding-window anti-spam guard with automatic HashMap compaction
    ├── bot/
    │   ├── mod.rs        # Serenity client builder (max_messages = 0, cache_users = false)
    │   ├── handler.rs    # Gateway event handler (ready, guild lifecycle, voice dispatch)
    │   ├── parser.rs     # Trigger channel parser & 100-char safe room title formatter
    │   └── voice.rs      # Parallel voice room creation, Support ACLs & instant auto-deletion
    └── web/
        ├── mod.rs        # Axum HTTP router & ServeDir("static") asset server
        └── handlers.rs   # /api/stats & /api/health JSON endpoints
```

## Memory Leak Prevention Highlights

- **Pure In-Memory Bounded State (No Disk Bloat):** Matches `musicbot` with zero disk state files; all state lives in bounded in-memory collections.
- **Zero Message & User Map Caching:** Serenity's gateway cache sets `max_messages = 0` and `cache_users = false`.
- **Lock-Free Sharded Maps & Atomics:** Active rooms use `DashMap<ChannelId, ActiveRoom>` and counters use `AtomicU64`/`AtomicUsize`.
- **Bounded Collections & Auto-Compaction:** Activity feed uses a fixed 40-item `VecDeque` ring buffer, `SpamGuard` prunes expired timestamps and shrinks spare `HashMap` capacity every 30s, and `sysinfo` refreshes strictly the current PID.

## Quick Start

1. **Configure `.env`:**
   ```powershell
   Copy-Item .env.example .env
   # Set DISCORD_TOKEN in .env (or leave empty to test Web Preview Mode)
   ```
2. **Required Discord Bot Permissions:** `View Channels`, `Manage Channels`, `Manage Roles`, `Connect`, `Move Members`.
3. **Run alongside `musicbot`:**
   - `musicbot` → `http://127.0.0.1:3000`
   - `voicechannelbot` → `http://127.0.0.1:3001`
   ```powershell
   cargo run --release
   ```
