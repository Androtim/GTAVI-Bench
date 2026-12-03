// SPDX-License-Identifier: GPL-3.0-or-later
// The launcher page over the Tauri commands (src-tauri/src/commands.rs). The page keeps the user's
// choices (UserConfig) and asks the service about each field when it changes; logic.js decides
// what to say. Layout and styles come from the Python launcher page (gtavi_bench/ui/web/).
"use strict";
(function () {
  const L = window.BenchLogic;
  const T = window.__TAURI__;
  if (!T) { console.error("no Tauri bridge"); return; }
  const invoke = (name, args) => T.core.invoke(name, args);

  const $ = (id) => document.getElementById(id);
  const el = (tag, attrs = {}, ...kids) => {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) {
      if (k === "class") e.className = v; else if (k.startsWith("on")) e.addEventListener(k.slice(2), v); else e.setAttribute(k, v);
    }
    for (const k of kids) if (k !== null && k !== undefined) e.append(k);
    return e;
  };

  // ---------------------------------------------------------------- state
  let info = null, presets = [], specs = [], shots = [];
  let cfg = null;                       // UserConfig (camelCase)
  const st = {                          // the latest answers, for logic.js
    layerPath: "", det: null, detErr: null, gamePath: "", game: null, gameErr: null,
    eff: null, effErr: null, cache: null, warmup: "ask",
  };
  let seq = 0;                          // drops answers to superseded questions
  let runId = null, finished = false;

  async function call(name, args) {
    try { return { ok: await invoke(name, args) }; } catch (e) { return { err: typeof e === "object" ? e : { code: "error", message: String(e) } }; }
  }

  let saveTimer = null;
  function save() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => call("save_config", { cfg }), 300);
  }

  // ---------------------------------------------------------------- checks
  async function checkLayer() {
    const my = ++seq;
    st.layerPath = cfg.layerPath; st.det = null; st.detErr = null; st.cache = null;
    if (cfg.layerPath.trim()) {
      render();
      const r = await call("detect_layer", { path: cfg.layerPath });
      if (my !== seq) return;
      st.det = r.ok || null; st.detErr = r.err || null;
    }
    await checkSettings();
  }

  async function checkGame() {
    const my = ++seq;
    st.gamePath = cfg.gamePath; st.game = null; st.gameErr = null; st.cache = null;
    if (cfg.gamePath.trim()) {
      render();
      const r = await call("validate_game_folder", { path: cfg.gamePath });
      if (my !== seq) return;
      st.game = r.ok || null; st.gameErr = r.err || null;
    }
    await checkCache();
  }

  async function checkSettings() {
    const r = await call("effective_settings", { presetId: cfg.presetId, overrides: cfg.overrides, layer: cfg.layerPath || null });
    st.eff = r.ok || null; st.effErr = r.err || null;
    await checkCache();
  }

  async function checkCache() {
    st.cache = null;
    const lv = L.layerView(st.layerPath, st.det, st.detErr), gv = L.gameView(st.gamePath, st.game, st.gameErr);
    if (L.shouldCheckCache(lv, gv) && !st.effErr) {
      const my = seq;
      const r = await call("check_shader_cache", { layer: cfg.layerPath, game: cfg.gamePath, presetId: cfg.presetId, overrides: cfg.overrides });
      if (my !== seq) return;
      st.cache = r.ok || null;
    }
    render();
  }

  // ---------------------------------------------------------------- rendering
  function render() {
    st.warmup = cfg.advanced.warmup;
    renderLayer(L.layerView(st.layerPath, st.det, st.detErr));
    renderGame(L.gameView(st.gamePath, st.game, st.gameErr));
    const s = L.settingsLine(st.eff);
    $("settings-line").textContent = s.line;
    $("custom-badge").hidden = !s.custom;
    const b = L.cacheBanner(L.layerView(st.layerPath, st.det, st.detErr), L.gameView(st.gamePath, st.game, st.gameErr), st.cache, cfg.advanced.warmup);
    $("cache-banner").hidden = !b;
    if (b) {
      $("cache-text").textContent = b.message;
      $("cache-choice").replaceChildren(b.choiceText + " ",
        el("button", { class: "link", onclick: () => run("warm") }, "Warm up first"), " · ",
        el("button", { class: "link", onclick: () => run("proceed") }, "Run anyway"));
    }
    if (!$("missing").hidden) {
      const m = L.missing(st);
      if (m.length) showMissing(m); else $("missing").hidden = true;
    }
    if (!$("sheet-settings").hidden) renderSettingsRows();
  }

  function renderLayer(lv) {
    const box = $("layer-status");
    box.replaceChildren();
    if (lv.state === "empty") { box.append(el("div", { class: "hint empty" }, lv.hint)); return; }
    if (lv.state === "checking") { box.append(el("div", { class: "hint" }, "Checking…")); return; }
    if (lv.state === "error") { box.append(el("div", { class: "inline-msg error" }, lv.message)); return; }
    box.append(el("div", { class: "pill-row" },
      el("span", { class: `pill ${lv.color}` }, el("span", { class: "dot" }), lv.label),
      el("span", { class: "family" }, lv.family),
      lv.confidence ? el("span", { class: "muted small" }, "· " + L.fmt.confidence(lv.confidence)) : null,
      el("button", { class: "link", onclick: () => openDetails(lv) }, "Details")));
    if (lv.reasons.length && lv.state !== "supported") {
      box.append(el("ul", { class: "reasons" }, ...lv.reasons.slice(0, 4).map((r) => el("li", {}, r))));
    }
    if (lv.suggestion) {
      box.append(el("div", { class: "suggest" },
        el("button", { class: "link", title: lv.suggestion, onclick: () => setField("layerPath", lv.suggestion) }, `Use ${lv.suggestion} instead`)));
    }
  }

  function renderGame(gv) {
    const box = $("game-status");
    box.replaceChildren();
    if (gv.state === "empty") return;
    if (gv.state === "checking") { box.append(el("div", { class: "hint" }, "Checking…")); return; }
    box.append(el("div", { class: `inline-msg ${gv.state === "ok" ? "ok" : "error"}` }, gv.message));
  }

  function showMissing(items, title = "Before you can run:") {
    $("missing").replaceChildren(el("div", { class: "strong" }, title), el("ul", {}, ...items.map((m) => el("li", {}, m))));
    $("missing").hidden = false;
  }

  // ---------------------------------------------------------------- fields
  async function setField(key, value) {
    cfg[key] = typeof value === "string" ? value.trim().replace(/^"|"$/g, "") : value;
    save();
    if (key === "layerPath") { $("layer").value = cfg.layerPath; await checkLayer(); }
    else if (key === "gamePath") { $("game").value = cfg.gamePath; await checkGame(); }
    else if (key === "presetId") { await checkSettings(); }
    else if (key === "outputDir") { $("output").value = cfg.outputDir || info.defaultOutputDir; }
    else render();
  }

  function bindInput(id, key) {
    const input = $(id);
    let t = null;
    const send = () => { clearTimeout(t); if (input.value.trim() !== (cfg[key] || "")) setField(key, input.value); };
    input.addEventListener("change", send);
    input.addEventListener("input", () => { clearTimeout(t); t = setTimeout(send, 700); });
  }

  async function browse(kind, key, start) {
    const r = await call("pick_path", { kind, start: start || null });
    if (r.ok) {
      if (key.startsWith("advanced.")) { cfg.advanced[key.slice(9)] = r.ok; $("adv-presentmon").value = r.ok; save(); }
      else await setField(key, r.ok);
    }
  }

  // ---------------------------------------------------------------- settings sheet
  function renderSettingsRows() {
    const grid = $("settings-rows");
    grid.replaceChildren();
    if (!st.eff) { grid.append(el("div", { class: "muted" }, st.effErr ? st.effErr.message : "")); return; }
    const byKey = Object.fromEntries(specs.map((s) => [s.key, s]));
    for (const r of st.eff.settings) {
      const def = byKey[r.key] || { choices: [] };
      const presetLabel = L.valueLabel(r.key, r.presetValue);
      let input;
      if (def.kind === "choice") {
        input = el("select", { id: `set-${r.key}` }, el("option", { value: "preset" }, `Preset (${presetLabel})`),
          ...def.choices.map((v) => el("option", { value: v }, L.valueLabel(r.key, v))));
        input.value = r.overridden ? r.value : "preset";
      } else {
        input = el("input", { id: `set-${r.key}`, type: "number", min: "0", step: "1", placeholder: `Preset (${presetLabel})` });
        input.value = r.overridden ? r.value : "";
      }
      input.addEventListener("change", () => setOverride(r.key, input.value));
      const reset = r.overridden ? el("button", { class: "link", onclick: () => setOverride(r.key, "preset") }, "Reset") : null;
      grid.append(el("label", { for: `set-${r.key}`, title: def.help || "" }, L.LABELS[r.key] || r.label),
        el("div", { class: "row" }, input, reset));
    }
  }

  async function setOverride(key, value) {
    if (value === "" || value === "preset" || value === null) delete cfg.overrides[key];
    else cfg.overrides[key] = String(value);
    save();
    await checkSettings();
  }

  function openSettings() {
    const a = cfg.advanced;
    $("adv-warmup").value = a.warmup;
    $("adv-ready").value = a.readinessTimeoutS;
    $("adv-overlay-hide").checked = !!a.overlayHideDuringMeasurement;
    $("adv-sound").checked = !!a.soundAtEnd;
    $("adv-presentmon").value = a.presentmonPath || "";
    $("adv-channel").value = a.updateChannel || "stable";
    $("adv-repo").value = a.updateRepo || "";
    renderSettingsRows();
    selectTab("game");
    $("sheet-settings").hidden = false;
  }

  function selectTab(name) {
    document.querySelectorAll(".tab").forEach((t) => t.classList.toggle("active", t.dataset.tab === name));
    $("tab-game").hidden = name !== "game";
    $("tab-advanced").hidden = name !== "advanced";
    $("reset-settings").style.visibility = name === "game" ? "visible" : "hidden";
  }

  function bindAdvanced(id, key, read) {
    $(id).addEventListener("change", () => { cfg.advanced[key] = read($(id)); save(); render(); });
  }

  // ---------------------------------------------------------------- details sheet
  function openDetails(lv) {
    const sec = (title, items) => items && items.length ? [el("dt", {}, title), el("dd", {}, el("ul", {}, ...items.map((x) => el("li", {}, x))))] : [];
    $("details-body").replaceChildren(el("dl", { class: "details" },
      el("dt", {}, "Detected as"), el("dd", {}, `${lv.family} · ${lv.profileTitle}`),
      el("dt", {}, "Support"), el("dd", {}, `${lv.label} · profile ${lv.profile} (${lv.status}) · ${L.fmt.confidence(lv.confidence)}`),
      ...sec("Why", lv.reasons), ...sec("What the tool can do with it", lv.capabilities),
      ...sec("Build", lv.facts), ...sec("Clues found", lv.evidence)));
    $("sheet-details").hidden = false;
  }

  function ask(title, text, buttons) {
    return new Promise((resolve) => {
      $("ask-title").textContent = title;
      $("ask-text").textContent = text;
      $("ask-buttons").replaceChildren(...buttons.map((b) => el("button", { class: `btn ${b.primary ? "btn-primary" : ""}`,
        onclick: () => { $("sheet-ask").hidden = true; resolve(b.value); } }, b.label)));
      $("sheet-ask").hidden = false;
    });
  }

  // ---------------------------------------------------------------- run
  async function run(choice = null) {
    const d = L.runDecision(st, choice);
    if (d.action === "missing") { showMissing(d.items); return; }
    if (d.action === "ask") {
      const c = await ask("Shaders aren't warmed up", d.message + " Warm-up runs the test once without measuring, so the measured run doesn't compile shaders.",
        [{ label: "Cancel", value: null }, { label: "Run anyway", value: "proceed" }, { label: "Warm up first", value: "warm", primary: true }]);
      if (c) run(c);
      return;
    }
    $("missing").hidden = true;
    const req = { layerPath: cfg.layerPath, gamePath: cfg.gamePath, presetId: cfg.presetId, overrides: cfg.overrides,
      outputDir: cfg.outputDir || info.defaultOutputDir, overlay: cfg.overlay, warmup: d.warmup, advanced: cfg.advanced };
    finished = false;
    enterRun();
    const r = await call("start_run", { req });
    if (r.err) { leaveRun(); showMissing([r.err.message], "Can't start the test:"); return; }
    runId = r.ok.runId;
  }

  function enterRun() {
    $("view-setup").hidden = true; $("view-run").hidden = false;
    $("setup-actions").hidden = true; $("run-actions").hidden = false;
    $("start-now").hidden = true; $("cancel-run").hidden = false; $("open-results").hidden = true; $("back").hidden = true;
    $("run-result").hidden = true;
    $("run-phase").textContent = "Preparing"; $("run-detail").textContent = ""; $("run-ends").textContent = "";
    $("run-shot").textContent = "Waiting for the world";
    $("run-bar").parentElement.classList.add("indeterminate"); $("run-bar").style.width = "";
    ["m-frame", "m-commit", "m-ws"].forEach((id) => { $(id).textContent = "–"; });
    $("run-warnings").replaceChildren(); $("run-elapsed").textContent = "";
    $("run-shots").replaceChildren(...shots.map((s, i) => el("div", { "data-i": i }, L.fmt.shot(i, shots.length, s).replace(/^Shot \d+ of \d+ · /, ""))));
  }

  function leaveRun() {
    runId = null;
    $("view-setup").hidden = false; $("view-run").hidden = true;
    $("setup-actions").hidden = false; $("run-actions").hidden = true;
    checkCache();
  }

  function onProgress(s) {
    if (finished || (runId && s.runId !== runId)) return;
    runId = s.runId;
    $("run-phase").textContent = s.phaseLabel;
    $("run-detail").textContent = s.detail || "";
    const measuring = s.phase === "measuring";
    const line = L.fmt.shot(s.shotIndex, s.shotCount, shots[s.shotIndex]);
    $("run-shot").textContent = line || (measuring ? "Measuring" : s.phaseLabel);
    $("run-ends").textContent = measuring && s.endsInS !== null ? `Test ends in ${L.fmt.clock(s.endsInS)}`
      : s.waitLeftS !== null ? `gives up in ${L.fmt.clock(s.waitLeftS)}` : "";
    const bar = $("run-bar").parentElement;
    bar.classList.toggle("indeterminate", !measuring);
    $("run-bar").style.width = measuring && s.progress !== null ? `${(s.progress * 100).toFixed(1)}%` : "";
    document.querySelectorAll("#run-shots div").forEach((d) => {
      const i = Number(d.dataset.i);
      d.classList.toggle("now", measuring && i === s.shotIndex);
      d.classList.toggle("done", (measuring && s.shotIndex !== null && i < s.shotIndex) || ["closing", "reporting"].includes(s.phase));
    });
    $("m-frame").textContent = L.fmt.ms(s.frameTimeMs);
    $("m-commit").textContent = L.fmt.gib(s.privateCommitGib);
    $("m-ws").textContent = L.fmt.gib(s.workingSetGib);
    $("run-elapsed").textContent = `Elapsed ${L.fmt.clock(s.elapsedS)}`;
    $("run-warnings").replaceChildren(...(s.warnings || []).map((w) => el("li", {}, w)));
    $("start-now").hidden = !["loading", "settling"].includes(s.phase);
  }

  function onFinished(r) {
    if (runId && r.runId !== runId) return;
    finished = true;
    const ok = r.status === "completed";
    const box = $("run-result");
    box.hidden = false;
    box.className = `result ${ok ? "ok" : "fail"}`;
    $("result-title").textContent = ok ? "Test complete" : r.status === "cancelled" ? "The test was cancelled" : "The test did not complete";
    $("result-lines").replaceChildren(...L.resultLines(r).map((l) => el("li", {}, l)));
    $("run-phase").textContent = ok ? "Finished" : r.status === "cancelled" ? "Cancelled" : "Stopped";
    $("run-detail").textContent = "";
    $("run-ends").textContent = "";
    if (ok) $("run-shot").textContent = `All ${shots.length} shots measured`;
    document.querySelectorAll("#run-shots div").forEach((d) => { d.classList.remove("now"); d.classList.toggle("done", ok); });
    const bar = $("run-bar").parentElement;
    bar.classList.remove("indeterminate");
    $("run-bar").style.width = ok ? "100%" : $("run-bar").style.width;
    $("start-now").hidden = true; $("cancel-run").hidden = true;
    $("open-results").hidden = !r.runFolder; $("back").hidden = false;
    $("open-results").dataset.path = r.runFolder || "";
    call("notify_done", { ok, sound: !!cfg.advanced.soundAtEnd });
  }

  // ---------------------------------------------------------------- start
  async function start() {
    info = (await call("app_info")).ok;
    presets = (await call("list_presets")).ok || [];
    specs = (await call("list_settings")).ok || [];
    shots = (await call("shots")).ok || [];
    cfg = (await call("load_config")).ok;
    if (!cfg) cfg = { layerPath: "", gamePath: "", presetId: "", overrides: {}, outputDir: "", overlay: true, advanced: {} };
    cfg.overrides = cfg.overrides || {};
    if (!presets.some((p) => p.id === cfg.presetId)) cfg.presetId = (presets.find((p) => p.default) || presets[0] || { id: "" }).id;
    document.title = `GTAVI-Bench ${info.version}`;

    $("layer").value = cfg.layerPath; $("game").value = cfg.gamePath;
    $("output").value = cfg.outputDir || info.defaultOutputDir; $("output").placeholder = info.defaultOutputDir;
    $("overlay").checked = cfg.overlay;
    $("preset").replaceChildren(...presets.map((p) => el("option", { value: p.id, title: p.description }, p.title)));
    $("preset").value = cfg.presetId;

    bindInput("layer", "layerPath"); bindInput("game", "gamePath"); bindInput("output", "outputDir");
    $("preset").addEventListener("change", () => setField("presetId", $("preset").value));
    $("overlay").addEventListener("change", () => setField("overlay", $("overlay").checked));
    $("browse-layer").addEventListener("click", () => browse("layer-file", "layerPath", cfg.layerPath));
    $("browse-layer-more").addEventListener("click", (e) => { e.stopPropagation(); $("browse-layer-menu").hidden = !$("browse-layer-menu").hidden; });
    document.querySelectorAll("#browse-layer-menu button").forEach((b) => b.addEventListener("click", () => {
      $("browse-layer-menu").hidden = true; browse(b.dataset.kind, "layerPath", cfg.layerPath);
    }));
    document.addEventListener("click", () => { $("browse-layer-menu").hidden = true; });
    $("browse-game").addEventListener("click", () => browse("game", "gamePath", cfg.gamePath));
    $("browse-output").addEventListener("click", () => browse("output", "outputDir", cfg.outputDir || info.defaultOutputDir));
    $("browse-presentmon").addEventListener("click", () => browse("presentmon", "advanced.presentmonPath", cfg.advanced.presentmonPath));
    $("edit-settings").addEventListener("click", openSettings);
    $("open-settings").addEventListener("click", openSettings);
    $("close-settings").addEventListener("click", () => { $("sheet-settings").hidden = true; });
    $("reset-settings").addEventListener("click", async () => { cfg.overrides = {}; save(); await checkSettings(); });
    document.querySelectorAll(".tab").forEach((t) => t.addEventListener("click", () => selectTab(t.dataset.tab)));
    $("close-details").addEventListener("click", () => { $("sheet-details").hidden = true; });
    bindAdvanced("adv-warmup", "warmup", (e) => e.value);
    bindAdvanced("adv-ready", "readinessTimeoutS", (e) => Math.max(30, parseInt(e.value, 10) || 360));
    bindAdvanced("adv-overlay-hide", "overlayHideDuringMeasurement", (e) => e.checked);
    bindAdvanced("adv-sound", "soundAtEnd", (e) => e.checked);
    bindAdvanced("adv-presentmon", "presentmonPath", (e) => e.value.trim());
    bindAdvanced("adv-channel", "updateChannel", (e) => e.value);
    bindAdvanced("adv-repo", "updateRepo", (e) => e.value.trim());
    $("run").addEventListener("click", () => run());
    $("start-now").addEventListener("click", () => runId && call("start_now", { runId }));
    $("cancel-run").addEventListener("click", () => runId && call("cancel_run", { runId }));
    $("open-results").addEventListener("click", () => call("open_folder", { path: $("open-results").dataset.path }));
    $("back").addEventListener("click", leaveRun);
    const updArgs = () => ({ channel: cfg.advanced.updateChannel || "stable", repo: cfg.advanced.updateRepo || "" });
    $("updates").addEventListener("click", async () => {
      $("update-text").textContent = "Checking…";
      $("update-install").hidden = true;
      const u = await call("check_updates", updArgs());
      $("update-text").textContent = u.ok ? u.ok.message : u.err.message;
      $("update-install").hidden = !(u.ok && u.ok.status === "available");
    });
    $("update-install").addEventListener("click", async () => {
      $("update-install").hidden = true;
      $("updates").disabled = true;
      $("update-text").textContent = "Downloading and checking the new version…";
      const r = await call("install_update", updArgs());
      $("updates").disabled = false;
      $("update-text").textContent = r.ok ? r.ok.message : r.err.message;
      $("update-restart").hidden = !(r.ok && r.ok.restartRequired);
    });
    $("update-restart").addEventListener("click", () => call("restart_app"));
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape") ["sheet-settings", "sheet-details"].forEach((id) => { $(id).hidden = true; });
    });
    await T.event.listen("run-progress", (e) => onProgress(e.payload));
    await T.event.listen("run-finished", (e) => onFinished(e.payload));

    st.layerPath = cfg.layerPath; st.gamePath = cfg.gamePath;
    render();
    call("ui_ready");
    if (cfg.layerPath) await checkLayer(); else await checkSettings();
    if (cfg.gamePath) await checkGame();
    window.__ready = true;
  }

  start();
})();
