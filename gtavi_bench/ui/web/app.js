// SPDX-License-Identifier: GPL-3.0-or-later
// The launcher page: a thin view over gtavi_bench/ui/api.py (pywebview js_api). Every decision and
// message comes from Python; this file only renders and forwards clicks.
"use strict";

// ---------------------------------------------------------------- pure helpers (unit-checked)
const fmt = {
  clock(s) {
    if (s === null || s === undefined || !isFinite(s)) return "";
    s = Math.max(0, Math.round(s));
    return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
  },
  ms(v) { return v === null || v === undefined ? "–" : `${v.toFixed(1)} ms`; },
  gib(v) { return v === null || v === undefined ? "–" : `${v.toFixed(2)} GiB`; },
  shot(i, n, shot) {
    if (i === null || i === undefined || !shot) return null;
    const where = shot.area === "indoor" ? "Indoor" : shot.area === "outdoor" ? "Outdoor" : (shot.area || "");
    return `Shot ${i + 1} of ${n} · ${where}, ${shot.camera === "moving" ? "moving" : "static"} camera`;
  },
  confidence(c) {
    return { high: "high confidence", low: "low confidence", "name-only": "identified by name only" }[c] || "";
  },
};
if (typeof module !== "undefined") module.exports = { fmt };
if (typeof document === "undefined") { /* loaded by the unit check */ }
else {

// ---------------------------------------------------------------- page
const $ = (id) => document.getElementById(id);
const el = (tag, attrs = {}, ...kids) => {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") e.className = v; else if (k.startsWith("on")) e.addEventListener(k.slice(2), v); else e.setAttribute(k, v);
  }
  for (const k of kids) if (k !== null && k !== undefined) e.append(k);
  return e;
};
let api = null, boot = null, view = null, pollTimer = null, shotsMeta = [];

function call(name, ...args) {
  return api[name](...args).catch((e) => { console.error(name, e); return null; });
}

function renderLayer(lay) {
  const box = $("layer-status");
  box.replaceChildren();
  if (!lay || lay.state === "empty") {
    box.append(el("div", { class: "hint" }, lay ? lay.hint : ""));
    return;
  }
  if (lay.state === "error") {
    box.append(el("div", { class: "inline-msg error" }, lay.message));
    return;
  }
  const row = el("div", { class: "pill-row" },
    el("span", { class: `pill ${lay.color}` }, el("span", { class: "dot" }), lay.label),
    el("span", { class: "family" }, lay.family),
    lay.confidence && lay.confidence !== "high" ? el("span", { class: "muted small" }, "· " + fmt.confidence(lay.confidence)) : null,
    el("button", { class: "link", onclick: openDetails }, "Details"));
  box.append(row);
  if (lay.reasons && lay.reasons.length && lay.state !== "ok") {
    box.append(el("ul", { class: "reasons" }, ...lay.reasons.slice(0, 4).map((r) => el("li", {}, r))));
  }
  if (lay.suggestion) {
    box.append(el("div", { class: "suggest" },
      el("button", { class: "btn", onclick: async () => apply(await call("use_suggestion")) }, "Use the built executable"),
      el("span", { class: "muted small" }, " " + lay.suggestion)));
  }
}

function renderGame(g) {
  const box = $("game-status");
  box.replaceChildren();
  if (!g || g.state === "empty") return;
  box.append(el("div", { class: `inline-msg ${g.state === "ok" ? "ok" : "error"}` }, g.message));
}

function renderSettingsLine(s) {
  $("settings-line").textContent = s.line;
  $("custom-badge").hidden = !s.custom;
}

function renderCache(c) {
  $("cache-banner").hidden = !c;
  if (!c) return;
  $("cache-text").textContent = c.message;
  $("cache-choice").textContent = { ask: "You'll be asked whether to warm up first when you click Run.",
    warm: "Run will warm them up first (that pass is not measured).", proceed: "Run will go ahead anyway; the report is flagged." }[c.choice] || "";
}

function apply(v) {
  if (!v) return;
  view = v;
  renderLayer(v.layer);
  renderGame(v.game);
  renderSettingsLine(v.settings);
  renderCache(v.cache);
  $("missing").hidden = true;
  if (v.field_error) showMissing([v.field_error.message]);
  if ($("sheet-settings").hidden === false) renderSettingsRows();
}

function showMissing(items, title = "Before you can run:") {
  const box = $("missing");
  box.replaceChildren(el("div", { class: "strong" }, title), el("ul", {}, ...items.map((m) => el("li", {}, m))));
  box.hidden = false;
}

function bindInput(id, key) {
  const input = $(id);
  let t = null;
  const send = async () => apply(await call("set_field", key, input.value));
  input.addEventListener("change", send);
  input.addEventListener("input", () => { clearTimeout(t); t = setTimeout(send, 700); });
}

// ---------------------------------------------------------------- settings sheet
function renderSettingsRows() {
  const grid = $("settings-rows");
  grid.replaceChildren();
  const byKey = Object.fromEntries(boot.settings.map((s) => [s.key, s]));
  for (const r of view.settings.rows) {
    const def = byKey[r.key];
    let input;
    if (def.values) {
      input = el("select", { id: `set-${r.key}` },
        el("option", { value: "preset" }, `Preset (${r.preset_label})`),
        ...def.values.map((v) => el("option", { value: v.value }, v.label)));
      input.value = r.value === null ? "preset" : r.value;
    } else {
      input = el("input", { id: `set-${r.key}`, type: "number", min: "0", step: "1", placeholder: `Preset (${r.preset_label})` });
      input.value = r.value === null ? "" : r.value;
    }
    input.addEventListener("change", async () => apply(await call("set_field", `override:${r.key}`, input.value || "preset")));
    grid.append(el("label", { for: `set-${r.key}`, title: def.help }, r.label), input);
  }
}

function openSettings(tab = "game") {
  const a = boot.state.advanced;
  $("adv-warmup").value = a.warmup;
  $("adv-ready").value = a.ready_timeout_s;
  $("adv-overlay-hide").checked = !!a.overlay_hide_during_measurement;
  $("adv-sound").checked = !!a.sound_at_end;
  $("adv-presentmon").value = a.presentmon_path || "";
  $("adv-channel").value = a.update_channel || "stable";
  $("adv-repo").value = a.update_repo || "";
  renderSettingsRows();
  selectTab(tab);
  $("sheet-settings").hidden = false;
}

function selectTab(name) {
  document.querySelectorAll(".tab").forEach((t) => t.classList.toggle("active", t.dataset.tab === name));
  $("tab-game").hidden = name !== "game";
  $("tab-advanced").hidden = name !== "advanced";
  $("reset-settings").style.visibility = name === "game" ? "visible" : "hidden";
}

function bindAdvanced(id, key, prop = "value") {
  $(id).addEventListener("change", async () => {
    const v = $(id)[prop];
    boot.state.advanced[key.split(":")[1]] = v;
    apply(await call("set_field", key, v));
  });
}

// ---------------------------------------------------------------- details sheet
function openDetails() {
  const lay = view.layer;
  const body = $("details-body");
  const sec = (title, items) => items && items.length ? [el("dt", {}, title), el("dd", {}, el("ul", {}, ...items.map((x) => el("li", {}, x))))] : [];
  body.replaceChildren(el("dl", { class: "details" },
    el("dt", {}, "Detected as"), el("dd", {}, `${lay.family}`),
    el("dt", {}, "Support"), el("dd", {}, `${lay.label} · profile ${lay.profile} (${lay.status}) · ${fmt.confidence(lay.confidence) || lay.confidence}`),
    ...sec("Why", lay.reasons),
    ...sec("What the tool can do with it", lay.capabilities),
    ...sec("Build", lay.facts),
    ...sec("Clues found", lay.evidence)));
  $("details-title").textContent = "Compat layer";
  $("sheet-details").hidden = false;
}

// ---------------------------------------------------------------- questions
function ask(title, text, buttons) {
  return new Promise((resolve) => {
    $("ask-title").textContent = title;
    $("ask-text").textContent = text;
    const box = $("ask-buttons");
    box.replaceChildren(...buttons.map((b) => el("button", { class: `btn ${b.primary ? "btn-primary" : ""}`,
      onclick: () => { $("sheet-ask").hidden = true; resolve(b.value); } }, b.label)));
    $("sheet-ask").hidden = false;
  });
}

// ---------------------------------------------------------------- run
async function run(choice = null) {
  const r = await call("run", choice);
  if (!r) return;
  if (r.missing) { showMissing(r.missing); return; }
  if (r.ask_warmup) {
    const c = await ask("Shaders aren't warmed up", r.message + " Warm-up runs the test once without measuring, so the measured run doesn't compile shaders.",
      [{ label: "Cancel", value: null }, { label: "Run anyway", value: "proceed" }, { label: "Warm up first", value: "warm", primary: true }]);
    if (c) run(c);
    return;
  }
  if (!r.started) { showMissing([r.message], "Can't start the test:"); return; }
  enterRun();
}

function enterRun() {
  $("view-setup").hidden = true; $("view-run").hidden = false;
  $("setup-actions").hidden = true; $("run-actions").hidden = false;
  $("start-now").hidden = false; $("open-results").hidden = true; $("back").hidden = true;
  $("run-result").hidden = true;
  $("run-shots").replaceChildren(...shotsMeta.map((s, i) => el("div", { "data-i": i }, fmt.shot(i, shotsMeta.length, s).replace(/^Shot \d+ of \d+ · /, ""))));
  clearInterval(pollTimer);
  pollTimer = setInterval(poll, 1000);
  poll();
}

function leaveRun() {
  clearInterval(pollTimer);
  $("view-setup").hidden = false; $("view-run").hidden = true;
  $("setup-actions").hidden = false; $("run-actions").hidden = true;
  refresh();
}

async function poll() {
  const s = await call("poll");
  if (!s) return;
  $("run-phase").textContent = s.phase_label;
  $("run-detail").textContent = s.detail || "";
  $("run-index").textContent = s.run_index && s.run_index[1] > 1 ? `Run ${s.run_index[0]} of ${s.run_index[1]}` : "";
  const measuring = s.phase === "measuring";
  const shotLine = fmt.shot(s.shot_index, s.shot_count, s.shot);
  $("run-shot").textContent = shotLine || (measuring ? "Measuring" : s.phase_label);
  $("run-ends").textContent = measuring && s.ends_in_s !== null ? `Test ends in ${fmt.clock(s.ends_in_s)}`
    : s.wait_left_s !== null ? `gives up in ${fmt.clock(s.wait_left_s)}` : "";
  const bar = $("run-bar").parentElement;
  bar.classList.toggle("indeterminate", !measuring && !["done", "failed"].includes(s.phase));
  $("run-bar").style.width = measuring && s.progress !== null ? `${(s.progress * 100).toFixed(1)}%` : (s.phase === "done" ? "100%" : bar.classList.contains("indeterminate") ? "" : "0");
  document.querySelectorAll("#run-shots div").forEach((d) => {
    const i = Number(d.dataset.i);
    d.classList.toggle("now", measuring && i === s.shot_index);
    d.classList.toggle("done", measuring && s.shot_index !== null && i < s.shot_index);
  });
  $("m-frame").textContent = fmt.ms(s.frame_ms);
  $("m-commit").textContent = fmt.gib(s.private_commit_gib);
  $("m-ws").textContent = fmt.gib(s.working_set_gib);
  $("run-elapsed").textContent = s.elapsed_s !== null ? `Elapsed ${fmt.clock(s.elapsed_s)}` : "";
  $("run-warnings").replaceChildren(...(s.warnings || []).map((w) => el("li", {}, w)));
  $("start-now").hidden = !["loading", "settling"].includes(s.phase);
  if (["done", "failed"].includes(s.phase) && !s.running) {
    clearInterval(pollTimer);
    showResult(s);
  }
}

function showResult(s) {
  const r = s.result || { ok: false, runs: [] };
  const box = $("run-result");
  box.hidden = false;
  box.className = `result ${r.ok ? "ok" : "fail"}`;
  $("result-title").textContent = r.ok ? "Test complete" : "The test did not complete";
  const lines = (r.runs || []).filter((x) => !x.warmup_pass).map((x) =>
    `${x.ok ? "Completed" : "Did not complete"}${x.shots_total ? `: ${x.shots_measured || 0}/${x.shots_total} shots measured` : ""}${x.reason ? ` (${x.reason})` : ""}`);
  if (r.message) lines.push(r.message);
  $("result-lines").replaceChildren(...lines.map((l) => el("li", {}, l)));
  $("start-now").hidden = true; $("open-results").hidden = false; $("back").hidden = false;
  call("notify_done", r.ok);
}

// ---------------------------------------------------------------- start
async function refresh() { apply(await call("status")); }

async function start() {
  boot = await call("init");
  if (!boot) return;
  document.title = boot.title;
  const st = boot.state;
  $("layer").value = st.layer; $("game").value = st.game; $("output").value = st.output || boot.default_output;
  $("output").placeholder = boot.default_output;
  $("overlay").checked = st.overlay;
  $("preset").replaceChildren(...boot.presets.map((p) => el("option", { value: p.id }, p.title)));
  $("preset").value = st.preset;
  shotsMeta = (await call("shots")) || [];
  apply(boot.view);

  bindInput("layer", "layer"); bindInput("game", "game"); bindInput("output", "output");
  $("preset").addEventListener("change", async () => apply(await call("set_field", "preset", $("preset").value)));
  $("overlay").addEventListener("change", async () => apply(await call("set_field", "overlay", $("overlay").checked)));
  $("browse-layer").addEventListener("click", async () => { const v = await call("browse", "layer-file"); $("layer").value = (await call("get_state")).layer; apply(v); });
  $("browse-layer-more").addEventListener("click", (e) => { e.stopPropagation(); $("browse-layer-menu").hidden = !$("browse-layer-menu").hidden; });
  document.querySelectorAll("#browse-layer-menu button").forEach((b) => b.addEventListener("click", async () => {
    $("browse-layer-menu").hidden = true;
    const v = await call("browse", b.dataset.kind); $("layer").value = (await call("get_state")).layer; apply(v);
  }));
  document.addEventListener("click", () => { $("browse-layer-menu").hidden = true; });
  $("browse-game").addEventListener("click", async () => { const v = await call("browse", "game"); $("game").value = (await call("get_state")).game; apply(v); });
  $("browse-output").addEventListener("click", async () => { const v = await call("browse", "output"); $("output").value = (await call("get_state")).output || boot.default_output; apply(v); });
  $("browse-presentmon").addEventListener("click", async () => { const v = await call("browse", "presentmon"); $("adv-presentmon").value = (await call("get_state")).advanced.presentmon_path; apply(v); });
  $("edit-settings").addEventListener("click", () => openSettings("game"));
  $("open-settings").addEventListener("click", () => openSettings("game"));
  $("close-settings").addEventListener("click", () => { $("sheet-settings").hidden = true; });
  $("reset-settings").addEventListener("click", async () => { apply(await call("set_field", "reset_overrides", "")); renderSettingsRows(); });
  document.querySelectorAll(".tab").forEach((t) => t.addEventListener("click", () => selectTab(t.dataset.tab)));
  $("close-details").addEventListener("click", () => { $("sheet-details").hidden = true; });
  bindAdvanced("adv-warmup", "advanced:warmup");
  bindAdvanced("adv-ready", "advanced:ready_timeout_s");
  bindAdvanced("adv-overlay-hide", "advanced:overlay_hide_during_measurement", "checked");
  bindAdvanced("adv-sound", "advanced:sound_at_end", "checked");
  bindAdvanced("adv-presentmon", "advanced:presentmon_path");
  bindAdvanced("adv-channel", "advanced:update_channel");
  bindAdvanced("adv-repo", "advanced:update_repo");
  $("run").addEventListener("click", () => run());
  $("start-now").addEventListener("click", () => call("start_now"));
  $("open-results").addEventListener("click", () => call("open_folder", "output"));
  $("back").addEventListener("click", leaveRun);
  $("updates").addEventListener("click", async () => {
    $("update-text").textContent = "Checking…";
    const u = await call("check_updates");
    $("update-text").textContent = u ? u.message : "";
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") ["sheet-settings", "sheet-details"].forEach((id) => { $(id).hidden = true; });
  });
  if ((await call("poll")).running) enterRun();
  window.__ready = true;
}

function connect() {
  if (window.pywebview && window.pywebview.api && window.pywebview.api.init) { api = window.pywebview.api; start(); return true; }
  if (window.__mockApi) { api = window.__mockApi; start(); return true; }
  return false;
}
if (!connect()) window.addEventListener("pywebviewready", connect, { once: true });
}
