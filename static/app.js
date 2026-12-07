const MAX_MEMORY_SAMPLES = 36;
const POLL_INTERVAL_MS = 2500;

const memorySeries = [];
let activeFetchController = null;
let latestData = null;
let uptimeBaseSecs = 0;
let uptimeSyncedMs = 0;
let roomFilter = "all";
let roomSearchQuery = "";

let prevDistSig = "";
let prevCooldownSig = "";
let prevRoomsSig = "";
let prevEventsSig = "";

let dom = null;

/**
 * Caches static DOM element references once on startup to avoid repeated hash lookups.
 */
function cacheDomElements() {
  dom = {
    botIdentity: document.getElementById("bot-identity"),
    spamPolicy: document.getElementById("spam-policy"),
    statusPill: document.getElementById("status-pill"),
    kpiUptime: document.getElementById("kpi-uptime"),
    kpiGuilds: document.getElementById("kpi-guilds"),
    kpiActiveRooms: document.getElementById("kpi-active-rooms"),
    kpiRoomsFoot: document.getElementById("kpi-rooms-foot"),
    kpiTotalCreated: document.getElementById("kpi-total-created"),
    kpiCreatedFoot: document.getElementById("kpi-created-foot"),
    kpiSpamBlocked: document.getElementById("kpi-spam-blocked"),
    kpiSpamFoot: document.getElementById("kpi-spam-foot"),
    kpiMemory: document.getElementById("kpi-memory"),
    kpiCpu: document.getElementById("kpi-cpu"),
    memMin: document.getElementById("mem-min"),
    memPeak: document.getElementById("mem-peak"),
    memCanvas: document.getElementById("memory-chart"),
    distBars: document.getElementById("distribution-bars"),
    cooldownBox: document.getElementById("cooldown-box"),
    activeBadge: document.getElementById("active-count-badge"),
    roomsContainer: document.getElementById("rooms-container"),
    activityContainer: document.getElementById("activity-container"),
    lastUpdated: document.getElementById("last-updated"),
    refreshBtn: document.getElementById("refresh-btn"),
    roomSearch: document.getElementById("room-search"),
  };
}

/**
 * Escapes untrusted text safely before inserting into HTML templates.
 */
function escapeHtml(raw) {
  return String(raw ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

/**
 * Formats a duration in seconds into `HH:MM:SS` or `MM:SS`.
 */
function formatSeconds(totalSecs, forceHours = false) {
  const safe = Math.max(0, Math.floor(Number(totalSecs) || 0));
  const hours = Math.floor(safe / 3600);
  const mins = Math.floor((safe % 3600) / 60);
  const secs = safe % 60;

  const mm = String(mins).padStart(2, "0");
  const ss = String(secs).padStart(2, "0");
  if (forceHours || hours > 0) {
    return `${String(hours).padStart(2, "0")}:${mm}:${ss}`;
  }
  return `${mm}:${ss}`;
}

/**
 * Formats a Unix epoch timestamp (seconds) into local `HH:MM:SS`.
 */
function formatClockTime(epochSecs) {
  if (!epochSecs) return "--:--:--";
  return new Date(epochSecs * 1000).toLocaleTimeString("en-US", { hour12: false });
}

/**
 * Pushes a memory reading into the bounded fixed-size history buffer.
 */
function pushMemorySample(memoryMb) {
  if (memorySeries.length >= MAX_MEMORY_SAMPLES) {
    memorySeries.shift();
  }
  memorySeries.push(memoryMb);
}

/**
 * Renders the smooth memory usage sparkline onto the HTML5 canvas without allocating DOM nodes.
 */
function drawMemoryChart() {
  const canvas = dom.memCanvas;
  if (!canvas || memorySeries.length === 0) return;

  const ctx = canvas.getContext("2d");
  const dpr = window.devicePixelRatio || 1;
  const rect = canvas.getBoundingClientRect();

  const targetW = Math.max(1, Math.floor(rect.width * dpr));
  const targetH = Math.max(1, Math.floor(rect.height * dpr));
  if (canvas.width !== targetW || canvas.height !== targetH) {
    canvas.width = targetW;
    canvas.height = targetH;
  }

  ctx.save();
  ctx.scale(dpr, dpr);
  const width = rect.width;
  const height = rect.height;
  ctx.clearRect(0, 0, width, height);

  const minVal = Math.min(...memorySeries);
  const maxVal = Math.max(...memorySeries);
  dom.memMin.textContent = `${minVal.toFixed(1)} MB`;
  dom.memPeak.textContent = `${maxVal.toFixed(1)} MB`;

  const floor = Math.max(0, minVal - 4);
  const span = Math.max(8, maxVal + 4 - floor);

  ctx.strokeStyle = "rgba(148, 163, 184, 0.1)";
  ctx.lineWidth = 1;
  for (let i = 1; i <= 3; i += 1) {
    const y = (height / 4) * i;
    ctx.beginPath();
    ctx.moveTo(0, y);
    ctx.lineTo(width, y);
    ctx.stroke();
  }

  const padX = 8;
  const padY = 14;
  const plotW = Math.max(1, width - padX * 2);
  const plotH = Math.max(1, height - padY * 2);

  const points = memorySeries.map((val, idx) => {
    const ratioX = memorySeries.length === 1 ? 0.5 : idx / (memorySeries.length - 1);
    const ratioY = (val - floor) / span;
    return {
      x: padX + ratioX * plotW,
      y: padY + plotH - ratioY * plotH,
    };
  });

  const grad = ctx.createLinearGradient(0, padY, 0, height);
  grad.addColorStop(0, "rgba(34, 211, 238, 0.32)");
  grad.addColorStop(1, "rgba(99, 102, 241, 0.01)");

  ctx.beginPath();
  ctx.moveTo(points[0].x, height - padY);
  for (const pt of points) ctx.lineTo(pt.x, pt.y);
  ctx.lineTo(points[points.length - 1].x, height - padY);
  ctx.closePath();
  ctx.fillStyle = grad;
  ctx.fill();

  ctx.beginPath();
  points.forEach((pt, i) => (i === 0 ? ctx.moveTo(pt.x, pt.y) : ctx.lineTo(pt.x, pt.y)));
  ctx.strokeStyle = "#22d3ee";
  ctx.lineWidth = 2.2;
  ctx.stroke();

  const last = points[points.length - 1];
  ctx.beginPath();
  ctx.arc(last.x, last.y, 4, 0, Math.PI * 2);
  ctx.fillStyle = "#a5f3fc";
  ctx.fill();

  ctx.restore();
}

/**
 * Updates the horizontal room lifecycle and anti-spam distribution bars only when counters change.
 */
function renderDistributionBars(metrics) {
  const m = metrics || {};
  const entries = [
    { label: "standard_rooms", count: m.standard_created || 0, unit: "created" },
    { label: "support_private", count: m.support_created || 0, unit: "created" },
    { label: "auto_cleaned", count: m.auto_cleaned || 0, unit: "deleted" },
    { label: "spam_blocked", count: m.spam_blocked || 0, unit: "blocked" },
    { label: "cooldowns_30m", count: m.cooldowns_triggered || 0, unit: "penalties" },
  ];

  const sig = entries.map((e) => e.count).join("|");
  if (sig === prevDistSig) return;
  prevDistSig = sig;

  const maxCount = Math.max(1, ...entries.map((item) => item.count));
  dom.distBars.innerHTML = entries
    .map((item) => {
      const pct = item.count === 0 ? 3 : Math.max(6, Math.round((item.count / maxCount) * 100));
      return `
        <div class="cmd-row">
          <div class="cmd-meta">
            <span class="cmd-name">${escapeHtml(item.label)}</span>
            <span class="cmd-count">${item.count.toLocaleString("en-US")} ${item.unit}</span>
          </div>
          <div class="cmd-track">
            <div class="cmd-fill" style="width: ${pct}%"></div>
          </div>
        </div>
      `;
    })
    .join("");
}

/**
 * Renders active 30-minute anti-spam cooldowns without redundant DOM churn.
 */
function renderCooldownSummary(cooldowns) {
  const list = cooldowns || [];
  const sig =
    list.length === 0
      ? "empty"
      : list.map((c) => `${c.user_id}:${Math.floor(c.remaining_secs / 5)}`).join("|");
  if (sig === prevCooldownSig) return;
  prevCooldownSig = sig;

  if (list.length === 0) {
    dom.cooldownBox.innerHTML = `<div class="cooldown-ok">Anti-Spam Guard healthy • No users currently on 30m cooldown</div>`;
    return;
  }

  dom.cooldownBox.innerHTML = list
    .slice(0, 3)
    .map(
      (c) => `
      <div class="cooldown-chip">
        <span><strong>${escapeHtml(c.username)}</strong> (${escapeHtml(c.user_id)})</span>
        <strong>${formatSeconds(c.remaining_secs)} left</strong>
      </div>
    `
    )
    .join("");
}

/**
 * Renders active temporary voice room cards, skipping DOM replacement when room membership is unchanged.
 */
function renderActiveRooms(rooms) {
  const allRooms = rooms || [];
  dom.activeBadge.textContent = `${allRooms.length} Active`;

  const q = roomSearchQuery.trim().toLowerCase();
  const filtered = allRooms.filter((r) => {
    if (roomFilter === "support" && !r.is_support) return false;
    if (roomFilter === "standard" && r.is_support) return false;
    if (!q) return true;
    return (
      r.room_name.toLowerCase().includes(q) ||
      r.owner_name.toLowerCase().includes(q) ||
      r.guild_name.toLowerCase().includes(q) ||
      r.topic_tag.toLowerCase().includes(q)
    );
  });

  const sig =
    `${roomFilter}|${q}|` +
    filtered.map((r) => `${r.channel_id}:${r.member_count}:${r.room_name}`).join(";");

  const nowUnix = Math.floor(Date.now() / 1000);
  if (sig === prevRoomsSig) {
    updateLiveClocks(nowUnix);
    return;
  }
  prevRoomsSig = sig;

  if (filtered.length === 0) {
    dom.roomsContainer.innerHTML = `
      <div class="empty-box">
        <p>No matching active temporary voice rooms.</p>
        <p style="margin-top: 6px;">Click any <code>Create &lt;Topic&gt; room</code> channel in Discord to spawn a room.</p>
      </div>
    `;
    return;
  }

  dom.roomsContainer.innerHTML = filtered
    .map((r) => {
      const stateClass = r.is_support ? "state-support" : "state-standard";
      const stateLabel = r.is_support ? "🔒 Private Support" : `[${escapeHtml(r.topic_tag)}]`;
      const age = formatSeconds(nowUnix - r.created_at_secs);
      const memberLabel = `${r.member_count} ${r.member_count === 1 ? "member" : "members"}`;

      return `
        <div class="queue-card">
          <div class="queue-top">
            <span class="guild-title">${escapeHtml(r.guild_name)}</span>
            <span class="state-tag ${stateClass}">${stateLabel}</span>
          </div>
          <div class="room-main-row">
            <div>
              <div class="room-title">${escapeHtml(r.room_name)}</div>
              <div class="room-sub">Created by ${escapeHtml(r.owner_name)}</div>
            </div>
            <div class="room-metrics">
              <div class="room-users">${memberLabel}</div>
              <div class="room-age" data-created-secs="${r.created_at_secs}">${age}</div>
            </div>
          </div>
        </div>
      `;
    })
    .join("");
}

/**
 * Ticks bot uptime and open room elapsed timers smoothly every second without rebuilding DOM nodes.
 */
function updateLiveClocks(nowUnix) {
  if (uptimeSyncedMs > 0) {
    const deltaSecs = Math.floor((Date.now() - uptimeSyncedMs) / 1000);
    dom.kpiUptime.textContent = formatSeconds(uptimeBaseSecs + deltaSecs, true);
  }
  dom.roomsContainer.querySelectorAll("[data-created-secs]").forEach((el) => {
    const created = Number(el.dataset.createdSecs) || nowUnix;
    el.textContent = formatSeconds(nowUnix - created);
  });
}

/**
 * Renders the bounded 40-event ring-buffer activity log matching musicbot's ActivityEntry schema.
 */
function renderActivities(items) {
  const list = items || [];
  const sig =
    list.length === 0
      ? "empty"
      : `${list.length}:${list[0].timestamp_secs}:${list[0].action}:${list[0].detail}`;
  if (sig === prevEventsSig) return;
  prevEventsSig = sig;

  if (list.length === 0) {
    dom.activityContainer.innerHTML = `<div class="empty-box">No activity events recorded yet.</div>`;
    return;
  }

  dom.activityContainer.innerHTML = list
    .map((entry) => {
      const actionClass =
        entry.action === "Room Cleaned"
          ? "act-deleted"
          : entry.action === "Spam Cooldown"
          ? "act-cooldown"
          : "";
      return `
        <div class="activity-item">
          <span class="act-time">${formatClockTime(entry.timestamp_secs)}</span>
          <div>
            <div class="act-head">
              <span class="act-action ${actionClass}">${escapeHtml(entry.action)}</span>
              <span class="act-guild">• ${escapeHtml(entry.guild)}</span>
            </div>
            <p class="act-detail">${escapeHtml(entry.detail)}</p>
          </div>
        </div>
      `;
    })
    .join("");
}

/**
 * Batches all telemetry DOM updates inside a single animation frame for jank-free rendering.
 */
function applySnapshotToDom(data) {
  uptimeBaseSecs = data.uptime_secs || 0;
  uptimeSyncedMs = Date.now();

  dom.botIdentity.textContent = data.bot_name;
  dom.spamPolicy.textContent = data.spam_policy;

  if (data.bot_online) {
    dom.statusPill.className = "pill pill-online";
    dom.statusPill.textContent = "Discord Connected";
  } else {
    dom.statusPill.className = "pill pill-preview";
    dom.statusPill.textContent = "Web Preview Mode";
  }

  const rm = data.room_metrics || {};

  dom.kpiUptime.textContent = formatSeconds(uptimeBaseSecs, true);
  dom.kpiGuilds.textContent = data.guild_count.toLocaleString("en-US");
  dom.kpiActiveRooms.textContent = data.active_room_count.toLocaleString("en-US");
  dom.kpiRoomsFoot.textContent =
    `Peak: ${data.peak_concurrent_rooms} • ${data.active_voice_users} in voice`;

  dom.kpiTotalCreated.textContent = data.total_rooms_created.toLocaleString("en-US");
  dom.kpiCreatedFoot.textContent =
    `${rm.auto_cleaned || 0} auto-cleaned • ${formatSeconds(data.total_voice_seconds)} voice time`;

  dom.kpiSpamBlocked.textContent = (rm.spam_blocked || 0).toLocaleString("en-US");
  dom.kpiSpamFoot.textContent = `${rm.cooldowns_triggered || 0} penalties triggered`;

  const memMb = Number(data.memory_mb) || 0;
  const cpuPct = Number(data.cpu_percent) || 0;
  dom.kpiMemory.textContent = `${memMb.toFixed(1)} MB`;
  dom.kpiCpu.textContent = `CPU: ${cpuPct.toFixed(1)}% • Bounded heap`;

  pushMemorySample(memMb);
  drawMemoryChart();
  renderDistributionBars(rm);
  renderCooldownSummary(data.active_cooldowns);
  renderActiveRooms(data.active_rooms);
  renderActivities(data.recent_activities);

  dom.lastUpdated.textContent =
    `Last synced at ${new Date().toLocaleTimeString("en-US", { hour12: false })}`;
}

/**
 * Fetches `/api/stats` with abort protection and schedules a single rAF render pass.
 */
async function fetchAndRenderStats() {
  if (activeFetchController) activeFetchController.abort();
  activeFetchController = new AbortController();

  try {
    const res = await fetch("/api/stats", {
      signal: activeFetchController.signal,
      headers: { Accept: "application/json" },
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();
    latestData = data;
    window.requestAnimationFrame(() => applySnapshotToDom(data));
  } catch (err) {
    if (err.name === "AbortError") return;
    dom.statusPill.className = "pill pill-offline";
    dom.statusPill.textContent = "Server Unreachable";
  } finally {
    activeFetchController = null;
  }
}

/**
 * Bootstraps dashboard polling, interactive filters, and responsive canvas redraws.
 */
function initDashboard() {
  cacheDomElements();

  dom.refreshBtn.addEventListener("click", fetchAndRenderStats);

  dom.roomSearch.addEventListener("input", (e) => {
    roomSearchQuery = e.target.value || "";
    if (latestData) renderActiveRooms(latestData.active_rooms);
  });

  document.querySelectorAll("[data-room-filter]").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.querySelectorAll("[data-room-filter]").forEach((b) => b.classList.remove("active"));
      btn.classList.add("active");
      roomFilter = btn.dataset.roomFilter;
      if (latestData) renderActiveRooms(latestData.active_rooms);
    });
  });

  window.addEventListener("resize", () => {
    window.requestAnimationFrame(drawMemoryChart);
  });

  fetchAndRenderStats();

  setInterval(() => {
    if (!document.hidden) fetchAndRenderStats();
  }, POLL_INTERVAL_MS);

  setInterval(() => {
    if (!document.hidden) updateLiveClocks(Math.floor(Date.now() / 1000));
  }, 1000);
}

document.addEventListener("DOMContentLoaded", initDashboard);
