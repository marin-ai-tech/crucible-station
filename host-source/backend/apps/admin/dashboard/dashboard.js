"use strict";

const byId = id => document.getElementById(id);
const whole = new Intl.NumberFormat("en", { maximumFractionDigits: 0 });
const axisNumber = new Intl.NumberFormat("en", { maximumFractionDigits: 3 });
const shortTime = new Intl.DateTimeFormat("en", { hour: "numeric", minute: "2-digit", second: "2-digit" });
const windowTime = new Intl.DateTimeFormat("en", {
  month: "short", day: "numeric", hour: "numeric", minute: "2-digit", second: "2-digit",
});

const history = { page: null, before: null, previous: [], loading: false, failed: false };
const engine = { process: null, action: null, statusRequest: 0, logsLoading: false };
const plugins = { loading: false, action: false };
const director = { loading: false, pending: null, pendingSince: 0 };
const PENDING_COMMAND_MS = 30000;
const durationSeries = [
  { field: "mean_ns", color: "--mean", dash: [] },
  { field: "p95_ns", color: "--p95", dash: [6, 4] },
  { field: "p99_ns", color: "--p99", dash: [2, 4] },
];
const colors = getComputedStyle(document.documentElement);
const color = name => colors.getPropertyValue(name).trim();

function setText(id, value) {
  const node = byId(id);
  if (node.textContent !== value) node.textContent = value;
}

function count(value) {
  return Number.isFinite(value) ? whole.format(value) : "—";
}

function milliseconds(ns) {
  if (!Number.isFinite(ns)) return "—";
  if (ns > 0 && ns < 10_000) return "<0.01 ms";
  return (ns / 1_000_000).toFixed(2) + " ms";
}

function elapsed(ms) {
  return Number.isFinite(ms) ? (ms / 1000).toFixed(1) + " s" : "—";
}

function showError(id, message) {
  setText(id, message);
  byId(id).hidden = !message;
}

async function request(path, options = {}) {
  const response = await fetch(path, { cache: "no-store", ...options });
  const isJson = response.headers.get("content-type")?.startsWith("application/json");
  const body = isJson ? await response.json() : await response.text();
  if (!response.ok) {
    throw new Error((isJson ? body.error : body) || "Request failed.");
  }
  return body;
}

function populateTable(id, rows, columnCount, emptyMessage) {
  const fragment = document.createDocumentFragment();
  for (const row of rows) {
    const tr = document.createElement("tr");
    for (const value of row) {
      const td = document.createElement("td");
      td.textContent = value;
      tr.append(td);
    }
    fragment.append(tr);
  }
  if (rows.length === 0) {
    const tr = document.createElement("tr");
    const td = document.createElement("td");
    td.colSpan = columnCount;
    td.textContent = emptyMessage;
    tr.append(td);
    fragment.append(tr);
  }
  byId(id).replaceChildren(fragment);
}

function renderHistory() {
  const samples = history.page?.samples ?? [];
  const latest = samples.at(-1);
  setText("mean", milliseconds(latest?.mean_ns));
  setText("p95", milliseconds(latest?.p95_ns));
  setText("p99", milliseconds(latest?.p99_ns));
  setText("skipped", count(latest?.skipped_ticks));

  if (latest) {
    const label = history.before === null ? "Latest window" : "Last window on this page";
    setText("window-label", label + " · " + elapsed(latest.window_ms) +
      " ending " + windowTime.format(latest.ended_at_ms));
    setText("range-label", windowTime.format(samples[0].ended_at_ms) +
      " – " + windowTime.format(latest.ended_at_ms) + " · local time");
  } else {
    setText("window-label", history.before === null ? "Waiting for the first saved window…" : "No saved windows on this page");
    setText("range-label", "");
  }
  populateTable("table-body", [...samples].reverse().map(sample => [
    windowTime.format(sample.ended_at_ms),
    elapsed(sample.window_ms),
    count(sample.ticks),
    milliseconds(sample.mean_ns),
    milliseconds(sample.p95_ns),
    milliseconds(sample.p99_ns),
    milliseconds(sample.max_ns),
    count(sample.skipped_ticks),
    count(sample.lagging_iterations),
  ]), 9, "No saved windows.");
  drawCharts();
}

function historyControls() {
  byId("older").disabled = history.loading || !history.page?.next_before;
  byId("newer").disabled = history.loading || history.previous.length === 0;
  byId("latest").disabled = history.loading || (history.before === null && !history.failed);
}

async function loadHistory(before = null, previous = []) {
  if (history.loading) return;
  history.loading = true;
  historyControls();
  try {
    const query = before === null ? "" : "?before=" + encodeURIComponent(before);
    const page = await request("/api/metrics" + query, { signal: AbortSignal.timeout(4500) });
    if (!Array.isArray(page.samples)) throw new Error("Invalid history data.");
    history.page = page;
    history.before = before;
    history.previous = previous;
    history.failed = false;
    showError("error", "");
    renderHistory();
  } catch (error) {
    history.failed = true;
    showError("error", error.message || "Could not load tick history.");
  } finally {
    history.loading = false;
    historyControls();
  }
}

function plot(canvas, samples, step) {
  const { width, height } = canvas.getBoundingClientRect();
  const ctx = canvas.getContext("2d");
  if (!ctx || !width || !height) return null;
  const ratio = window.devicePixelRatio || 1;
  canvas.width = Math.round(width * ratio);
  canvas.height = Math.round(height * ratio);
  ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
  ctx.font = "11px system-ui, sans-serif";
  ctx.fillStyle = color("--muted");
  ctx.strokeStyle = color("--line");
  ctx.lineWidth = 1;
  if (samples.length === 0) {
    ctx.textAlign = "center";
    ctx.fillText("No measurements", width / 2, height / 2);
    return null;
  }

  const times = samples.map(sample => sample.ended_at_ms);
  const first = Math.min(...times);
  const last = Math.max(...times);
  const left = Math.max(38, Math.ceil(ctx.measureText(axisNumber.format(step * 4)).width) + 12);
  const right = width - 8;
  const top = 8;
  const bottom = height - 25;
  const x = ms => first === last ? (left + right) / 2 :
    left + (ms - first) / (last - first) * (right - left);
  const y = value => bottom - value / (step * 4) * (bottom - top);

  ctx.textAlign = "right";
  for (let line = 0; line <= 4; line += 1) {
    const value = step * line;
    const at = y(value);
    ctx.beginPath();
    ctx.moveTo(left, at);
    ctx.lineTo(right, at);
    ctx.stroke();
    ctx.fillText(axisNumber.format(value), left - 6, at + 4);
  }
  const time = last - first >= 86_400_000 ? windowTime : shortTime;
  ctx.textAlign = first === last ? "center" : "left";
  ctx.fillText(time.format(first), x(first), height - 5);
  if (first !== last) {
    ctx.textAlign = "right";
    ctx.fillText(time.format(last), x(last), height - 5);
  }
  return { ctx, x, y, left, right, first, last };
}

function drawDuration(samples) {
  const canvas = byId("duration-chart");
  const max = Math.max(0, ...samples.flatMap(sample => durationSeries.map(series =>
    (sample[series.field] ?? 0) / 1_000_000)));
  const rawStep = Math.max(.001, max / 4);
  const unit = 10 ** Math.floor(Math.log10(rawStep));
  const step = Math.ceil(rawStep / unit) * unit;
  const chart = plot(canvas, samples, step);
  if (!chart) return;
  const { ctx, x, y } = chart;

  for (const { field, color: stroke, dash } of durationSeries) {
    ctx.strokeStyle = ctx.fillStyle = color(stroke);
    ctx.lineWidth = 1.8;
    ctx.setLineDash(dash);
    ctx.beginPath();
    let last = null;
    for (const sample of samples) {
      const ns = sample[field];
      if (!Number.isFinite(ns)) {
        last = null;
        continue;
      }
      const fromLast = last === null ? 0 : sample.ended_at_ms - last.ended_at_ms;
      const gap = fromLast <= 0 || fromLast > 2.5 * Math.max(sample.window_ms, last?.window_ms ?? 0);
      const t = x(sample.ended_at_ms);
      const work = y(ns / 1_000_000);
      if (gap) ctx.moveTo(t, work);
      else ctx.lineTo(t, work);
      last = sample;
    }
    ctx.stroke();
    ctx.setLineDash([]);
    for (const sample of samples) {
      if (Number.isFinite(sample[field])) {
        ctx.beginPath();
        ctx.arc(x(sample.ended_at_ms), y(sample[field] / 1_000_000), samples.length > 60 ? 1.1 : 2.1, 0, Math.PI * 2);
        ctx.fill();
      }
    }
  }
}

function drawSkips(samples) {
  const max = Math.max(0, ...samples.map(sample => sample.skipped_ticks));
  const chart = plot(byId("skips-chart"), samples, Math.max(1, Math.ceil(max / 4)));
  if (!chart) return;
  const { ctx, x, y, left, right, first, last } = chart;
  ctx.fillStyle = color("--p99");
  for (const sample of samples) {
    if (sample.skipped_ticks === 0) continue;
    const proportional = last === first ? 14 :
      sample.window_ms / (last - first) * (right - left) * .72;
    const width = Math.max(2, Math.min(16, proportional));
    const start = Math.max(left, Math.min(right - width, x(sample.ended_at_ms) - width / 2));
    ctx.fillRect(start, y(sample.skipped_ticks), width, y(0) - y(sample.skipped_ticks));
  }
}

function drawCharts() {
  const samples = history.page?.samples ?? [];
  drawDuration(samples);
  drawSkips(samples);
}

function renderControls() {
  const known = typeof engine.process?.running === "boolean";
  const busy = engine.action !== null;
  byId("start").disabled = busy || !known || engine.process.running;
  byId("stop").disabled = busy || !known || !engine.process.running;
  const state = !known ? "unavailable" : engine.process.running ? "live" : "stopped";
  byId("status").dataset.state = state;
  setText("status", busy ? (engine.action === "start" ? "Starting…" : "Stopping…") :
    state === "live" ? "Running" : state === "stopped" ? "Stopped" : "Unavailable");
}

function renderEngine(data) {
  engine.process = data.process;
  const running = data.process?.running;
  const pid = data.process?.pid;
  const exit = data.process?.last_exit;
  if (running) setText("process-detail", pid ? "Running · PID " + pid : "Running");
  else setText("process-detail", exit == null ? "Engine is stopped." : "Engine is stopped · " +
    (typeof exit === "string" ? exit : "Last exit " + JSON.stringify(exit)));
  renderControls();

  const saved = data.engine;
  setText("engine-version", saved?.core_version ?? "—");
  setText("engine-rate", Number.isFinite(saved?.tick_rate) ? saved.tick_rate + " Hz" : "—");
  const extension = saved?.extension;
  setText("engine-extension", extension?.id ? extension.id + (extension.version ? " " + extension.version : "") : "—");
  const modules = Array.isArray(saved?.modules) ? saved.modules : [];
  byId("modules").replaceChildren(...modules.map(name => {
    const li = document.createElement("li");
    li.textContent = name;
    return li;
  }));
  setText("engine-note", saved ? (running ? "" : "Last recorded engine configuration.") :
    (running ? "Waiting for the first recorded configuration." : "Start the engine to record its configuration."));

  const mechanics = Array.isArray(saved?.mechanics) ? [...saved.mechanics] : [];
  mechanics.sort((left, right) => right.total_ns - left.total_ns);
  populateTable("mechanics-body", mechanics.map(row => [
    row.name, row.phase, count(row.calls), milliseconds(row.total_ns), milliseconds(row.max_ns),
  ]), 5, "No timing samples for mechanics yet.");
  const recorded = Number.isFinite(saved?.ended_at_ms) ? " · " + windowTime.format(saved.ended_at_ms) : "";
  setText("mechanics-note", mechanics.length ? "Latest recorded window" + recorded :
    "Waiting for a saved timing window…");
}

function element(tag, value, className) {
  const node = document.createElement(tag);
  if (value != null) node.textContent = value;
  if (className) node.className = className;
  return node;
}

function pluginDetails(target, label, value) {
  const row = element("div");
  row.append(element("dt", label), element("dd", value ?? "—"));
  target.append(row);
}

function renderPluginPanel(container, version, loaded) {
  const panel = version?.panel;
  if (!panel) return;
  const node = element("section", null, "plugin-panel");
  node.append(element("h3", panel.title), element("p", panel.description, "muted"));
  const fields = element("dl");
  const values = {
    "package.version": version.version,
    "package.sha256": version.sha256,
    "host.round_phase": loaded?.round_phase,
    "host.round_number": loaded?.round_number,
    "host.player_count": loaded?.player_count,
  };
  for (const field of panel.fields) {
    const value = field.source === "literal" ? field.value : values[field.source];
    if (typeof value === "string" || typeof value === "number" || value == null) {
      pluginDetails(fields, field.label, value);
    }
  }
  node.append(fields);
  container.append(node);
}

function pluginButton(label, disabled, path) {
  const button = element("button", label);
  button.type = "button";
  button.disabled = disabled;
  button.addEventListener("click", () => runPluginOperation(path));
  return button;
}

function renderPlugins(data) {
  setText("plugins-note", !data.configured ? "Plugin management is disabled." :
    data.plugins.length === 0 ? "No plugin stores are configured." : "");
  const fragments = data.plugins.map(plugin => {
    const node = element("article", null, "plugin-entry");
    node.append(element("h3", plugin.id));
    if (plugin.error) {
      node.append(element("p", plugin.error, "error"));
      return node;
    }
    const details = element("dl", null, "engine-info");
    const versions = plugin.versions ?? [];
    const active = versions.find(version => version.identity === plugin.selected && version.verified);
    const loaded = versions.find(version => version.identity === data.loaded?.identity && version.verified);
    pluginDetails(details, "Selected for next start", plugin.selected ?? "None");
    pluginDetails(details, "Loaded by host", loaded?.identity ?? (data.running ? "Unconfirmed" : "Host stopped"));
    node.append(details);
    const canSelect = data.running === false;
    const base = plugin.id + "/" + (plugin.selected ?? "none") + "/";
    const rows = element("ul");
    for (const version of versions) {
      const row = element("li");
      row.append(element("code", version.identity));
      if (version.verified) {
        if (version.identity !== plugin.selected) {
          row.append(pluginButton("Select", !canSelect, "select/" + base + version.identity));
        }
        if (version.identity === plugin.previous) {
          row.append(pluginButton("Roll back", !canSelect, "rollback/" + base + version.identity));
        }
      } else {
        row.append(element("span", " · Verification failed", "error"));
      }
      rows.append(row);
    }
    for (const archive of plugin.archives ?? []) {
      const row = element("li");
      row.append(element("code", archive), pluginButton("Stage", false, "stage/" + plugin.id + "/" + archive));
      rows.append(row);
    }
    if (rows.childElementCount) node.append(rows);
    else node.append(element("p", "No packages or staged candidates.", "muted"));
    const panel = loaded ?? active;
    if (panel?.panel_error) node.append(element("p", panel.panel_error, "muted"));
    renderPluginPanel(node, panel, loaded ? data.loaded : null);
    return node;
  });
  byId("plugin-inventory").replaceChildren(...fragments);
}

async function loadPlugins() {
  if (plugins.loading || plugins.action) return;
  plugins.loading = true;
  byId("refresh-plugins").disabled = true;
  try {
    renderPlugins(await request("/api/plugins", { signal: AbortSignal.timeout(33000) }));
  } catch (error) {
    byId("plugin-inventory").replaceChildren();
    setText("plugins-note", "Plugin inventory is temporarily unavailable.");
    showError("plugins-error", error.message);
  } finally {
    plugins.loading = false;
    byId("refresh-plugins").disabled = false;
  }
}

async function runPluginOperation(path) {
  if (plugins.loading || plugins.action || engine.action) return;
  plugins.action = true;
  byId("refresh-plugins").disabled = true;
  showError("plugins-error", "");
  for (const button of byId("plugin-inventory").querySelectorAll("button")) button.disabled = true;
  try {
    await request("/api/plugins/" + path, {
      method: "POST", headers: { "X-Crucible-Admin": "1" }, signal: AbortSignal.timeout(33000),
    });
  } catch (error) {
    showError("plugins-error", error.message);
  } finally {
    plugins.action = false;
    await loadPlugins();
  }
}

async function loadStatus() {
  if (engine.action !== null) return;
  const requestId = ++engine.statusRequest;
  try {
    const status = await request("/api/status", { signal: AbortSignal.timeout(4500) });
    if (requestId === engine.statusRequest) renderEngine(status);
  } catch {
    if (requestId === engine.statusRequest) {
      engine.process = null;
      setText("process-detail", "Could not read the engine status.");
      renderControls();
    }
  }
}

function renderDirector(data) {
  const state = data.state;
  const active = data.active === true;
  const commands = Array.isArray(data.commands) ? data.commands : [];
  // Settle the pending command first so the controls below reflect it in this render.
  if (director.pending) {
    const completed = commands.find(command => command.id === director.pending);
    if (completed && completed.status !== "pending") {
      setText("director-command-note", `${completed.kind}: ${completed.status}${completed.reason ? " — " + completed.reason : ""} at tick ${completed.applied_tick ?? "—"}.`);
      director.pending = null;
    } else if (Date.now() - director.pendingSince > PENDING_COMMAND_MS) {
      // Unlock the controls; the journal keeps showing the command until the host settles it.
      const kind = completed?.kind ?? "Command";
      setText("director-command-note", `${kind}: not applied after ${PENDING_COMMAND_MS / 1000} seconds. It stays pending in the command journal until the host applies or rejects it.`);
      director.pending = null;
    }
  }
  const usable = active && state !== "stale" && state !== "stopped" && !director.pending;
  const paused = data.paused === true;
  byId("director-pause").disabled = !usable || paused;
  byId("director-resume").disabled = !usable || !paused;
  byId("director-skip").disabled = !usable || paused || data.next_tick == null;
  byId("director-detail").hidden = !active;
  showError("director-error", "");
  setText("director-note", state === "stale" ? "Director data is stale (no update for over 10 seconds)." :
    state === "stopped" ? "The host is stopped. This is its last director state; start the engine to send commands." :
    state === "absent" ? "No director state has been recorded yet." :
    state === "inactive" ? "No round director is active." :
    state === "waiting" ? "Waiting for the first director decision." :
    state === "history" ? "Director event history is available." : "Director data is unavailable.");
  if (!active) return;
  setText("director-preset", data.preset ?? "—");
  setText("director-round", count(data.round));
  setText("director-budget", count(data.budget));
  setText("director-spent", count(data.spent));
  setText("director-remaining", count(data.remaining));
  setText("director-next", data.next_tick == null ? "No further decision" : count(data.next_tick));
  setText("director-paused", state === "stopped" ? "Host stopped" : paused ? "Paused" : "Running");
  populateTable("director-commands", commands.map(command => [
    new Date(command.requested_at_ms).toLocaleTimeString(), command.kind, command.rule ?? "—",
    command.status, command.reason ?? "—", command.applied_tick == null ? "—" : count(command.applied_tick),
  ]), 6, "No commands yet.");
  const events = Array.isArray(data.history) ? data.history : [];
  setText("director-history-note", events.length ? "" : "No events yet.");
  populateTable("director-history", events.map(event => [
    count(event.tick), event.event, count(event.cost), count(event.remaining), event.outcome,
  ]), 5, "No events yet.");
  const candidates = Array.isArray(data.candidates) ? data.candidates : [];
  const rows = byId("director-candidates");
  const focusedRule = document.activeElement?.dataset?.rule;
  rows.replaceChildren();
  for (const candidate of candidates) {
    const row = document.createElement("tr");
    for (const value of [candidate.event, count(candidate.cost), candidate.available ? "Available" : candidate.reason ?? "Unavailable"]) {
      const cell = document.createElement("td");
      cell.textContent = value;
      row.append(cell);
    }
    const action = document.createElement("td");
    if (candidate.available) {
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = "Launch";
      button.dataset.rule = candidate.event;
      button.disabled = !usable || paused;
      button.addEventListener("click", () => {
        if (window.confirm(`Launch ${candidate.event} for ${candidate.cost} budget?`)) {
          directorCommand("force", candidate.event);
        }
      });
      action.append(button);
    }
    row.append(action);
    rows.append(row);
  }
  if (focusedRule) {
    for (const button of rows.querySelectorAll("button")) {
      if (button.dataset.rule === focusedRule && !button.disabled) button.focus();
    }
  }
}

async function directorCommand(kind, rule = null) {
  if (director.pending) return;
  const id = crypto.randomUUID();
  director.pending = id;
  director.pendingSince = Date.now();
  setText("director-command-note", `${kind}: waiting for application…`);
  try {
    await request("/api/director/command", {
      method: "POST",
      headers: { "X-Crucible-Admin": "1", "Content-Type": "application/json" },
      body: JSON.stringify({ id, kind, rule }),
    });
  } catch (error) {
    director.pending = null;
    setText("director-command-note", error.message || "Director command failed.");
  }
  await loadDirector();
}

async function loadDirector() {
  if (director.loading) return;
  director.loading = true;
  try {
    renderDirector(await request("/api/director", { signal: AbortSignal.timeout(4500) }));
  } catch (error) {
    byId("director-detail").hidden = true;
    setText("director-note", "");
    showError("director-error", error.message || "Could not read director state.");
  } finally {
    director.loading = false;
  }
}

async function loadLogs() {
  if (engine.logsLoading) return;
  engine.logsLoading = true;
  byId("refresh-logs").disabled = true;
  try {
    const data = await request("/api/logs", { signal: AbortSignal.timeout(4500) });
    const logs = byId("log-content");
    const follow = logs.scrollHeight - logs.scrollTop - logs.clientHeight < 30;
    logs.textContent = data.logs || "No server output yet.";
    if (follow) logs.scrollTop = logs.scrollHeight;
    setText("logs-note", "Updated " + shortTime.format(Date.now()));
  } catch (error) {
    setText("logs-note", error.message || "Could not load logs.");
  } finally {
    engine.logsLoading = false;
    byId("refresh-logs").disabled = false;
  }
}

async function control(action) {
  if (engine.action !== null) return;
  engine.action = action;
  engine.statusRequest += 1;
  renderControls();
  showError("process-error", "");
  try {
    await request("/api/" + action, {
      method: "POST",
      headers: { "X-Crucible-Admin": "1" },
    });
  } catch (error) {
    showError("process-error", error.message || "The process command failed.");
  } finally {
    engine.action = null;
    await loadStatus();
    await loadPlugins();
    await loadLogs();
  }
}

byId("start").addEventListener("click", () => control("start"));
byId("director-pause").addEventListener("click", () => directorCommand("pause"));
byId("director-resume").addEventListener("click", () => directorCommand("resume"));
byId("director-skip").addEventListener("click", () => directorCommand("skip"));
byId("stop").addEventListener("click", () => control("stop"));
byId("refresh-logs").addEventListener("click", loadLogs);
byId("refresh-plugins").addEventListener("click", () => {
  showError("plugins-error", "");
  loadPlugins();
});
byId("older").addEventListener("click", () => loadHistory(
  history.page.next_before, [...history.previous, history.before],
));
byId("newer").addEventListener("click", () => {
  const previous = history.previous.slice();
  loadHistory(previous.pop(), previous);
});
byId("latest").addEventListener("click", () => loadHistory());
window.addEventListener("resize", drawCharts);
renderHistory();
loadHistory();
loadStatus();
loadDirector();
loadLogs();
loadPlugins();
window.setInterval(() => {
  if (history.before === null) loadHistory();
  loadStatus();
  loadDirector();
}, 5000);
window.setInterval(loadPlugins, 15000);
