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
  let info = null, presets = [], specs = [], shots = [], allShots = [], shotSets = [];
  let cfg = null;                       // UserConfig (camelCase)
  const st = {                          // the latest answers, for logic.js
    layerPath: "", det: null, detErr: null, gamePath: "", game: null, gameErr: null,
    eff: null, effErr: null, cache: null, warmup: "ask",
    layerId: null,                      // the port exe's identity (sha-256, automatic name)
    layerBusy: false,                   // detect_layer is running: port field locked, Run greyed out
    settingsBusy: false,                // effective_settings + the cache check: preset locked, Run greyed out
    running: false,                     // a run or a warm-up-only pass is going: Run and Warm up shaders greyed out
    activity: null,                     // what the slow check is reading ({what, seconds}), for the "Still …" lines
    seeding: null,                      // the play cache is being copied: {done, total} bytes; Run and the buttons greyed out
    seedTried: false,                   // this Run click already tried the copy (a failure falls through to the warm-up)
    plan: null,                         // the warnings the run would start with ([{code, text}], plan_warnings), shown before Run
    planBusy: false,                    // plan_warnings is running: Run waits for it (the warnings come before the run)
  };
  const since = { layer: 0, settings: 0 };   // when the running layer / preset check started (ms)
  // Request ids per kind of question: an answer to a superseded question is dropped.
  const req = { layer: L.latest(), ident: L.latest(), game: L.latest(), settings: L.latest(), cache: L.latest(), plan: L.latest() };
  let keptLayer = "";                   // the saved port: kept in the config file (the CLI uses it) until one is picked here
  let runId = null, finished = false;
  let warmOnly = false;                 // the run view shows a warm-up-only pass (Warm up shaders)
  let warmingFor = "";                 // what the running warm-up-only pass warms
  let warmedFor = "";                   // what a finished warm-up-only pass warmed (layer, game, preset): the notice turns green
  const warmKey = () => JSON.stringify([cfg.layerPath, cfg.gamePath, cfg.presetId, cfg.overrides, !!cfg.shortRun]);

  async function call(name, args) {
    try { return { ok: await invoke(name, args) }; } catch (e) { return { err: typeof e === "object" ? e : { code: "error", message: String(e) } }; }
  }

  let saveTimer = null;
  function save() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => call("save_config", { cfg: L.configToSave(cfg, keptLayer) }), 300);
  }

  // ---------------------------------------------------------------- checks
  // Every check is bounded (L.CHECK_LIMIT_S): past it, the check ends with a message saying what it
  // was reading, never an endless spinner; a late answer to the latest question is still used.
  const LIMIT_MS = L.CHECK_LIMIT_S * 1000;
  function callLimited(name, args, what) {
    return L.timed(call(name, args), LIMIT_MS, () => L.timeoutError(what, L.CHECK_LIMIT_S, st.activity));
  }

  // While a check runs: ask the service once a second what it is reading, and redraw the busy lines.
  let activityTimer = null;
  function watchActivity() {
    if (activityTimer) return;
    activityTimer = setInterval(async () => {
      if (!st.layerBusy && !st.settingsBusy) { clearInterval(activityTimer); activityTimer = null; st.activity = null; return; }
      const a = await call("check_activity");
      st.activity = a.ok || null;
      safeRender();
    }, 1000);
  }

  // A drawing error must never leave a check's busy state behind (the preset stayed locked).
  function safeRender() {
    try { render(); } catch (e) { console.error("render failed", e); }
  }

  // Every check runs in the app's background threads (commands.rs); while the port or the preset
  // is being checked, its field is locked and Run is greyed out (L.runState).
  async function checkLayer() {
    const my = req.layer.begin();
    req.ident.begin();                  // drop a pending identity answer for the old layer
    st.layerPath = cfg.layerPath; st.det = null; st.detErr = null; st.cache = null; st.lastCacheState = null; st.layerId = null;
    st.layerBusy = !!cfg.layerPath.trim();
    since.layer = Date.now();
    renderLayerName();
    safeRender();
    if (st.layerBusy) {
      watchActivity();
      try {
        const r = await callLimited("detect_layer", { path: cfg.layerPath }, "Checking the port");
        if (!req.layer.isLatest(my)) return;
        st.det = r.ok || null; st.detErr = r.err || null;
      } finally {
        if (req.layer.isLatest(my)) st.layerBusy = false;
      }
    }
    if (st.det && st.det.exe) identifyLayer(st.det);
    await checkSettings();
  }

  // The port name row (sha-256 of the exe): fills in when ready; never holds up Run.
  async function identifyLayer(det) {
    const my = req.ident.begin();
    const id = await call("layer_identity", { exe: det.exe, family: det.family || null });
    if (!req.ident.isLatest(my) || st.det !== det) return;
    st.layerId = id.ok || null;
    renderLayerName();
  }

  // ---------------------------------------------------------------- port name
  // The Port name field: the detected name ("kilo-nvidia · landing13") is filled in as its real
  // value; an edit is remembered for this exe's sha-256 and wins from then on; clearing it (or
  // typing the detected name back) forgets the edit and the detected name fills in again.
  function renderLayerName() {
    const f = L.layerNameField(st.layerId, cfg.advanced.layerNames);
    const row = $("layer-name-row"), input = $("layer-name");
    row.hidden = !f.shown;
    if (!f.shown) return;
    input.placeholder = "A name for this build";
    if (document.activeElement !== input) input.value = f.value;
    const id = st.layerId;
    const src = { product_name: "the exe's product name", file_description: "the exe's description",
      window_title: "the window title", readme: "the README next to it", folder_name: "its folder", exe_file_name: "the exe's name" }[id.name_source];
    $("layer-name-source").textContent = f.saved ? "your name, shown on the result image"
      : src ? `detected from ${src}; type to change it` : "detected; type to change it";
  }

  function setLayerName(v) {
    const id = st.layerId;
    if (!id || !id.sha256) return;
    const names = Object.assign({}, cfg.advanced.layerNames || {});
    const key = id.sha256.toLowerCase();
    const own = L.layerNameToSave(v, L.detectedLayerName(id));
    if (own) names[key] = own; else delete names[key];
    cfg.advanced.layerNames = names;
    save();
    renderLayerName();
  }

  async function checkGame() {
    const my = req.game.begin();
    st.gamePath = cfg.gamePath; st.game = null; st.gameErr = null; st.cache = null; st.lastCacheState = null;
    if (cfg.gamePath.trim()) {
      render();
      const r = await call("validate_game_folder", { path: cfg.gamePath });
      if (!req.game.isLatest(my)) return;
      st.game = r.ok || null; st.gameErr = r.err || null;
    }
    await checkCache();
  }

  // The preset's settings, then the shader cache for them: the preset field is locked and Run
  // greyed out until both have answered (or a newer check took over).
  // The busy state always ends: on an answer, an error, a time-out (L.CHECK_LIMIT_S) or a drawing
  // error; a superseded check leaves it to the newer one, which ends it the same way.
  async function checkSettings() {
    const my = req.settings.begin();
    st.settingsBusy = true;
    since.settings = Date.now();
    safeRender();
    watchActivity();
    try {
      const r = await callLimited("effective_settings", { presetId: cfg.presetId, overrides: cfg.overrides, layer: cfg.layerPath || null },
        "Loading the preset");
      if (!req.settings.isLatest(my)) return;
      st.eff = r.ok || null; st.effErr = r.err || null;
      await checkCache();
    } catch (e) {
      if (req.settings.isLatest(my)) st.effErr = { code: "error", message: `The preset could not be loaded: ${(e && e.message) || e}` };
    } finally {
      if (req.settings.isLatest(my)) { st.settingsBusy = false; safeRender(); }
    }
  }

  async function checkCache() {
    const my = req.cache.begin();
    st.cache = null;
    checkPlan();                        // the run's warnings and refusal, asked beside the cache
    const lv = L.layerView(st.layerPath, st.det, st.detErr), gv = L.gameView(st.gamePath, st.game, st.gameErr);
    if (L.shouldCheckCache(lv, gv) && !st.effErr) {
      const r = await callLimited("check_shader_cache", { layer: cfg.layerPath, game: cfg.gamePath, presetId: cfg.presetId, overrides: cfg.overrides, shortRun: !!cfg.shortRun },
        "Checking the shader cache");
      if (!req.cache.isLatest(my)) return;
      // an error or a time-out: say so in the notice (state unknown) instead of waiting for ever
      st.cache = r.ok || { state: "unknown", message: r.err.message, notes: [] };
    }
    safeRender();
  }

  // The warnings the run would start with (camera not pinned, settings skipped, no title press,
  // frame times, the shader cache, ...), worked out by the service as the run works them out, shown
  // before Run is pressed and again on its confirm (owner, 2026-12-05: "why didn't it tell me before
  // the run"). An error or a time-out: no list (the run screen still says them from the start).
  async function checkPlan() {
    const my = req.plan.begin();
    st.plan = null;
    const lv = L.layerView(st.layerPath, st.det, st.detErr);
    if (!L.usableLayer(lv) || st.effErr) { st.planBusy = false; safeRender(); return; }
    st.planBusy = true;
    safeRender();
    // judged for the short run when it is ticked, as the cache banner is (the list never contradicts it)
    const r = await callLimited("plan_warnings", { layer: cfg.layerPath, game: cfg.gamePath, presetId: cfg.presetId, overrides: cfg.overrides, shortRun: !!cfg.shortRun },
      "Checking what the run would start with");
    if (!req.plan.isLatest(my)) return;
    st.plan = Array.isArray(r.ok) ? r.ok : [];
    st.planBusy = false;
    safeRender();
  }

  // ---------------------------------------------------------------- rendering
  function render() {
    st.warmup = cfg.advanced.warmup;
    renderLayer(L.layerView(st.layerPath, st.det, st.detErr));
    renderGame(L.gameView(st.gamePath, st.game, st.gameErr));
    renderRunState();
    const s = L.settingsLine(st.eff);
    const pl = L.presetLine(st, (Date.now() - since.settings) / 1000);
    $("settings-line").replaceChildren(...(pl.busy ? [el("span", { class: "spinner", "aria-hidden": "true" }), pl.text] : [pl.text]));
    $("settings-line").classList.toggle("loading", pl.busy);
    $("settings-line").classList.toggle("error", pl.error);
    const pb = st.settingsBusy ? null : L.presetBlocker(st);
    $("preset-blocker").hidden = !pb;
    $("preset-blocker").textContent = pb ? pb.text : "";
    // closest PortWatch: the amber "Not exact" badge by the preset (hover: the mismatches) and the warning under it
    const ne = st.settingsBusy ? null : L.presetNotExact(st);
    $("notexact-badge").hidden = !ne;
    $("notexact-badge").textContent = ne ? ne.label : "";
    $("notexact-badge").title = ne ? ne.title : "";
    $("preset-notexact").hidden = !ne;
    // plain words: the mismatches, then one line on running it exactly; the numbered steps only behind "How?"
    $("preset-notexact").replaceChildren(...(ne ? [ne.warning + (ne.hint ? `
To run it exactly: ${ne.hint}` : ""),
      ...(ne.steps ? [" ", el("details", { class: "howto" }, el("summary", {}, "How?"), el("div", { class: "howto-steps" }, ne.steps))] : [])] : []));
    $("custom-badge").hidden = !s.custom;
    $("lock-badge").hidden = !s.locked;
    const b = L.cacheBanner(L.layerView(st.layerPath, st.det, st.detErr), L.gameView(st.gamePath, st.game, st.gameErr), st.cache,
      cfg.advanced.warmup, warmedFor !== "" && warmedFor === warmKey(), st.seeding);
    $("cache-banner").hidden = !b;
    if (b) {
      $("cache-banner").classList.toggle("ok", !!b.ok);
      $("cache-dot").className = `dot ${b.ok ? "green" : "amber"}`;
      $("cache-text").textContent = b.message;
      // no "Run anyway" here: Run itself asks (owner, 2026-12-04). While the play cache is copied,
      // Stop ends the copy (the cache stays as it was) and Run does not go on to start the game
      const stopping = !!(st.seeding && st.seeding.stopping);
      $("cache-choice").replaceChildren(b.choiceText, ...(b.state === "seeding" ? [" ", el("button", Object.assign({ class: "btn", id: "seed-stop",
        onclick: stopSeed }, stopping ? { disabled: "" } : {}), stopping ? "Stopping…" : "Stop")] : []));
    }
    if (st.cache) st.lastCacheState = st.cache.state;
    // every warning the run would start with that is not shown above (owner, 2026-12-05)
    const elevateUp = !$("elevate-banner").hidden;
    const br = L.beforeRunBox(st, elevateUp);
    $("before-run").hidden = !br.shown;
    $("before-run").classList.toggle("loading", br.busy);
    $("before-run-list").replaceChildren(...br.items.map((t) => el("li", {}, t)));
    const wr = L.warmRunButton(st);
    $("warm-run").hidden = !wr.shown;
    $("warm-run").disabled = !wr.enabled;
    if (!$("missing").hidden) {
      const m = L.missing(st);
      if (m.length) showMissing(m); else $("missing").hidden = true;
    }
    if (!$("sheet-settings").hidden) renderSettingsRows();
  }

  // Run greyed out while the port or the preset is checked, or for an unsupported port (with
  // "Can't run: <reason>"); the port field and the preset are locked while their check runs.
  function renderRunState() {
    const rs = L.runState(st);
    $("run").disabled = !rs.enabled;
    $("run").dataset.loading = rs.loading ? "1" : "";
    $("run-reason").hidden = !rs.reason;
    $("run-reason").textContent = rs.reason || "";
    $("run-reason").classList.toggle("blocked", !rs.enabled && !rs.loading);
    $("layer").readOnly = st.layerBusy;
    $("layer").classList.toggle("busy", st.layerBusy);
    $("browse-layer").disabled = st.layerBusy;
    $("browse-layer-more").disabled = st.layerBusy;
    if (st.layerBusy) $("browse-layer-menu").hidden = true;
    $("preset").disabled = st.settingsBusy;
  }

  function renderLayer(lv) {
    const box = $("layer-status");
    box.replaceChildren();
    if (lv.state === "empty") { box.append(el("div", { class: "hint empty" }, lv.hint)); return; }
    if (lv.state === "checking") {
      box.append(el("div", { class: "hint loading" }, el("span", { class: "spinner", "aria-hidden": "true" }),
        st.layerBusy ? L.busyText("Checking the port", (Date.now() - since.layer) / 1000, st.activity) : "Checking the port…"));
      return;
    }
    if (lv.state === "error") { box.append(el("div", { class: "inline-msg error" }, lv.message)); return; }
    box.append(el("div", { class: "pill-row" },
      el("span", { class: `pill ${lv.color}` }, el("span", { class: "dot" }), lv.label),
      el("span", { class: "family" }, lv.family),
      lv.confidence ? el("span", { class: "muted small" }, "· " + L.fmt.confidence(lv.confidence)) : null,
      el("button", { class: "link", onclick: () => openDetails(lv) }, "Details")));
    if (lv.reasons.length && lv.state !== "supported") {
      box.append(el("ul", { class: "reasons" }, ...lv.reasons.slice(0, 4).map((r) => el("li", {}, r))));
    }
    renderElevate(lv);
    if (lv.suggestion) {
      box.append(el("div", { class: "suggest" },
        el("button", { class: "link", title: lv.suggestion, onclick: () => setField("layerPath", lv.suggestion) }, `Use ${lv.suggestion} instead`)));
    }
  }

  // Start GTAVI-Bench again elevated (Windows asks; the person answers). The port, preset and
  // settings are saved first, so the elevated window opens on the same choices; this one closes
  // once it runs. Declined: stay, and say what that means for the frame times.
  // The button sits in the bottom bar next to Run (owner, 2026-12-04), with one short line why.
  let elevateMsg = "";
  function renderElevate(lv) {
    const e = L.elevateButton(lv, elevateMsg, !!(cfg.advanced && cfg.advanced.hideElevateOffer));
    $("elevate-banner").hidden = !e.shown;
    $("elevate-banner").classList.toggle("soft", false); // both are warnings (owner, 2026-12-05)
    $("elevate-title").textContent = e.title;
    $("elevate-hide").hidden = !e.soft;
    $("elevate").disabled = !!st.running;
    $("elevate-note").textContent = e.note;
  }
  async function relaunchElevated() {
    clearTimeout(saveTimer);
    await call("save_config", { cfg: L.configToSave(cfg, keptLayer) });
    // the port, preset and game travel on the relaunch's command line too (the elevated window fills them in)
    const r = await call("relaunch_elevated", L.elevateArgs(cfg));
    elevateMsg = r.err ? `${r.err.message || r.err}: frame times will be 5 s averages` : (r.ok.started ? "" : r.ok.message);
    renderElevate(L.layerView(st.layerPath, st.det, st.detErr));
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
    // locked while its check runs (the field shows it; this also stops a late browse/click)
    if ((key === "layerPath" && st.layerBusy) || (key === "presetId" && st.settingsBusy)) {
      if (key === "layerPath") $("layer").value = cfg.layerPath; else $("preset").value = cfg.presetId;
      return;
    }
    cfg[key] = typeof value === "string" ? value.trim().replace(/^"|"$/g, "") : value;
    if (key === "layerPath") keptLayer = "";   // picked here: this choice is what gets saved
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

  // ---------------------------------------------------------------- settings sheet: presets
  // The list shows every preset (base ones locked); the one picked is the run's preset. A base
  // preset's settings are read-only; "Create custom preset" duplicates it under a new name, and a
  // custom preset's settings, name and existence can be changed here.
  const form = { mode: null, name: "", touched: false, err: null };

  async function refreshPresets(selectId) {
    presets = (await call("list_presets")).ok || presets;
    fillPresetSelect();
    if (selectId) { cfg.presetId = selectId; $("preset").value = selectId; save(); }
    await checkSettings();
  }

  function fillPresetSelect() {
    $("preset").replaceChildren(...L.presetGroups(presets).map((g) => el("optgroup", { label: g.label },
      ...g.items.map((i) => el("option", { value: i.id, title: (presets.find((p) => p.id === i.id) || {}).description || "" }, i.text)))));
    $("preset").value = cfg.presetId;
  }

  function renderPresetList() {
    const list = $("preset-list");
    list.replaceChildren(...presets.map((p) => {
      const r = L.presetRow(p);
      const b = el("button", { class: "preset-item" + (p.id === cfg.presetId ? " selected" : ""), role: "option", "aria-selected": String(p.id === cfg.presetId),
        onclick: () => { if (st.settingsBusy) return; form.mode = null; setField("presetId", p.id).then(() => { $("preset").value = cfg.presetId; }); } },
        r.locked ? el("span", { class: "lock", title: "Locked base preset" }) : el("span", { class: "badge" }, "custom"),
        el("span", { class: "name" }, r.name), el("span", { class: "sub" }, r.sub));
      b.disabled = st.settingsBusy;
      return b;
    }));
  }

  function renderPresetHead() {
    const head = $("preset-head");
    const p = presets.find((x) => x.id === cfg.presetId);
    head.replaceChildren();
    if (!p) return;
    const r = L.presetRow(p);
    if (form.mode) {
      const isCreate = form.mode === "create";
      const input = el("input", { id: "preset-name", type: "text", spellcheck: "false", value: form.name, "aria-label": "Preset name" });
      const problem = () => form.err || (form.touched ? L.checkPresetName(form.name, presets, isCreate ? null : p.id) : null);
      const ok = el("button", { class: "btn btn-primary", onclick: () => submitName(p) }, isCreate ? "Create" : "Rename");
      input.addEventListener("input", () => { form.name = input.value; form.touched = true; form.err = null; const m = problem(); msg.textContent = m || ""; ok.disabled = !!m || !form.name.trim(); });
      input.addEventListener("keydown", (e) => { if (e.key === "Enter") submitName(p); if (e.key === "Escape") { form.mode = null; render(); } });
      const msg = el("div", { class: "msg" }, problem() || "");
      ok.disabled = !!problem() || !form.name.trim();
      head.append(el("span", {}, isCreate ? `New custom preset from ${p.id}:` : "New name:"), input, ok,
        el("button", { class: "btn btn-quiet", onclick: () => { form.mode = null; render(); } }, "Cancel"), msg);
      setTimeout(() => input.focus(), 0);
      return;
    }
    if (r.locked) {
      head.append(el("span", { class: "lock" }), el("strong", {}, p.id), el("span", { class: "muted" }, p.version),
        el("button", { class: "btn", onclick: () => { form.mode = "create"; form.name = L.suggestPresetName(p.id, presets); form.touched = true; form.err = null; render(); } },
          `Create custom preset from ${p.id}\u2026`),
        el("div", { class: "note" }, "Locked: base presets can't be changed."));
    } else if (r.editable) {
      head.append(el("span", { class: "badge" }, "custom"), el("strong", {}, p.id), el("span", { class: "muted" }, r.sub),
        el("button", { class: "link", onclick: () => { form.mode = "rename"; form.name = p.id; form.touched = false; form.err = null; render(); } }, "Rename"),
        el("button", { class: "link", onclick: () => deletePreset(p) }, "Delete"),
        el("div", { class: "note" }, "Changes are saved to this custom preset at once; each change gives it a new revision."));
    } else {
      head.append(el("strong", {}, p.id), el("div", { class: "note" }, "This preset comes from the definitions folder; edit its file to change it."));
    }
  }

  async function submitName(p) {
    const name = form.name.trim();
    const problem = L.checkPresetName(name, presets, form.mode === "rename" ? p.id : null);
    if (problem || !name) { form.err = problem || null; form.touched = true; render(); return; }
    const r = form.mode === "create" ? await call("create_custom_preset", { name, from: p.id })
      : await call("rename_custom_preset", { name: p.id, newName: name });
    if (r.err) { form.err = r.err.message; render(); return; }
    form.mode = null;
    await refreshPresets(r.ok.id);
  }

  async function deletePreset(p) {
    if (!window.confirm(`Delete the custom preset "${p.id}"? Reports of runs made with it keep its settings and hash.`)) return;
    const r = await call("delete_custom_preset", { name: p.id });
    if (r.err) { form.err = r.err.message; render(); return; }
    cfg.presetId = (presets.find((x) => x.default) || presets[0] || { id: "" }).id;
    await refreshPresets(cfg.presetId);
  }

  function renderSettingsRows() {
    renderPresetList();
    renderPresetHead();
    const grid = $("settings-rows");
    grid.replaceChildren();
    if (!st.eff) { grid.append(el("div", { class: "muted" }, st.effErr ? st.effErr.message : "")); return; }
    const p = presets.find((x) => x.id === cfg.presetId);
    const editable = !!p && L.presetRow(p).editable;
    const byKey = Object.fromEntries(specs.map((s) => [s.key, s]));
    for (const r of st.eff.settings) {
      const def = byKey[r.key] || { choices: [] };
      let input;
      if (def.kind === "choice") {
        input = el("select", { id: `set-${r.key}` }, ...def.choices.map((v) => el("option", { value: v }, L.valueLabel(r.key, v))));
      } else {
        input = el("input", { id: `set-${r.key}`, type: "number", min: "0", step: "1" });
      }
      input.value = r.value;
      input.disabled = !editable || st.settingsBusy;
      input.addEventListener("change", () => editSetting(r.key, input.value));
      const note = editable && r.overridden ? el("span", { class: "muted small" }, `base: ${L.valueLabel(r.key, r.presetValue)}`) : null;
      grid.append(el("label", { for: `set-${r.key}`, title: def.help || "" }, L.LABELS[r.key] || r.label),
        el("div", { class: "row" }, input, note));
    }
  }

  async function editSetting(key, value) {
    if (value === "" || value === null) { render(); return; }
    const r = await call("edit_custom_preset", { name: cfg.presetId, changes: { [key]: String(value) } });
    if (r.err) { form.err = r.err.message; st.effErr = r.err; render(); return; }
    await refreshPresets(r.ok.id);
  }

  function openSettings() {
    const a = cfg.advanced;
    $("adv-ready").value = a.readinessTimeoutS;
    $("adv-overlay-hide").checked = !!a.overlayHideDuringMeasurement;
    $("adv-sound").checked = !!a.soundAtEnd;
    $("adv-keep-raw").checked = !!a.keepRaw;
    $("adv-preload-jobs").value = a.preloadJobs || 0;
    $("adv-presentmon").value = a.presentmonPath || "";
    $("adv-channel").value = a.updateChannel || "stable";
    $("adv-repo").value = a.updateRepo || "";
    renderSettingsRows();
    selectTab("game");
    $("sheet-settings").hidden = false;
    loadOldCaches();
  }

  // Shader caches unused for [retention] cache_days, each with a Remove button (never removed silently)
  async function loadOldCaches() {
    $("old-caches-note").textContent = L.oldCacheNote(null, null);
    $("old-caches").replaceChildren();
    const r = await call("old_caches", { layer: cfg.layerPath || null });
    const list = r.err ? [] : r.ok;
    $("old-caches-note").textContent = L.oldCacheNote(r.err ? null : list, r.err || null);
    $("old-caches").replaceChildren(...L.oldCacheRows(list).map((row) => {
      const btn = el("button", { class: "btn" }, "Remove");
      btn.addEventListener("click", async () => {
        btn.disabled = true;
        const d = await call("remove_cache", { name: row.name });
        if (d.err) { btn.disabled = false; $("old-caches-note").textContent = `${row.name} could not be removed: ${d.err.message}`; return; }
        loadOldCaches();
      });
      return el("li", { class: "row" }, el("span", {}, row.text), btn);
    }));
  }

  function selectTab(name) {
    document.querySelectorAll(".tab").forEach((t) => t.classList.toggle("active", t.dataset.tab === name));
    $("tab-game").hidden = name !== "game";
    $("tab-advanced").hidden = name !== "advanced";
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

  function ask(title, text, buttons, items) {
    return new Promise((resolve) => {
      $("ask-title").textContent = title;
      // the run's warnings under the question, one per line
      $("ask-text").replaceChildren(text, ...(items && items.length ? [el("ul", { class: "ask-list" }, ...items.map((t) => el("li", {}, t)))] : []));
      $("ask-buttons").replaceChildren(...buttons.map((b) => el("button", { class: `btn ${b.primary ? "btn-primary" : ""}`,
        onclick: () => { $("sheet-ask").hidden = true; resolve(b.value); } }, b.label)));
      $("sheet-ask").hidden = false;
    });
  }

  // ---------------------------------------------------------------- play cache
  // Copy from play cache: the owner's play cache for this port into the Bench cache (read only on
  // the play side), with its progress in the notice; then the cache is as the check says.
  async function seedPlay() {
    if (st.seeding || st.running || !st.cache || !st.cache.play) return false;
    st.seeding = { done: 0, total: st.cache.play.bytes };
    $("missing").hidden = true;
    render();
    const r = await call("seed_play_cache", { layer: cfg.layerPath, game: cfg.gamePath, presetId: cfg.presetId, overrides: cfg.overrides });
    st.seeding = null;
    if (r.ok) st.cache = r.ok.cache;
    const ok = !!(r.ok && r.ok.ok);
    // stopped by the user: not an error, nothing to show; the caller does not go on to the run
    const stopped = !!(r.ok && r.ok.stopped);
    if (!ok && !stopped) showMissing([r.err ? r.err.message : r.ok.message], "Couldn't copy the play cache:");
    render();
    return stopped ? "stopped" : ok;
  }

  // Stop during the copy: the copy ends at its next file and removes what it copied
  function stopSeed() {
    if (!st.seeding || st.seeding.stopping) return;
    st.seeding = Object.assign({}, st.seeding, { stopping: true });
    render();
    call("cancel_seed");
  }

  // ---------------------------------------------------------------- run
  async function run(choice = null, confirmed = false) {
    const d = L.runDecision(st, choice, confirmed);
    if (d.action === "blocked") { render(); return; }   // greyed out: checking, or an unsupported port
    if (d.action === "missing") { showMissing(d.items); return; }
    if (d.action === "seed") {
      // the play cache first, then the warm-up decision on what the cache is now; Stop during
      // the copy ends there (no game is started)
      if (await seedPlay() === "stopped") return;
      st.seedTried = true;
      try { await run(choice, confirmed); } finally { st.seedTried = false; }
      return;
    }
    if (d.action === "ask") {
      // Run never warms by itself (owner, 2026-12-04): a very clear warning, Warm shaders and run
      // first; with the run's warnings under it (owner, 2026-12-05). The answer starts.
      const c = await ask(d.title, d.message, d.buttons, d.items);
      if (c) run(c, true);
      return;
    }
    $("missing").hidden = true;
    startRun(d.warmup, false);
  }

  async function startRun(warmup, only) {
    const req = { layerPath: cfg.layerPath, gamePath: cfg.gamePath, presetId: cfg.presetId, overrides: cfg.overrides,
      outputDir: cfg.outputDir || info.defaultOutputDir, overlay: cfg.overlay, video: cfg.video,
      evidenceScreenshot: cfg.evidenceScreenshot, warmup, advanced: cfg.advanced,
      shortRun: !!cfg.shortRun && L.shortRunView(shotSets).available };
    // the run screen's shot bars: the short run's 4, else every shot
    shots = L.runShots(allShots, shotSets, req.shortRun);
    finished = false;
    warmOnly = only;
    warmingFor = only ? warmKey() : "";
    enterRun();
    const r = await call("start_run", { req });
    if (r.err && r.err.code === "busy") {
      // a run is already going: the run screen stays up and follows it (its progress events carry
      // its id), never the launcher over a running game
      $("run-detail").textContent = r.err.message;
      return;
    }
    if (r.err) { leaveRun(); showMissing([r.err.message], only ? "Can't warm the shaders up:" : "Can't start the test:"); return; }
    runId = r.ok.runId;
  }

  // Run now, on a warm-up's end card: stays on the run screen while the shader cache is checked
  // again, then starts from there. Only a question or a step the launcher shows goes back to it.
  async function runNow() {
    $("run-now").hidden = true; $("back").hidden = true; $("copy-error").hidden = true; $("open-results").hidden = true;
    $("run-phase").textContent = "Checking the shader cache";
    $("run-shot").textContent = "Checking the shader cache";
    await checkCache();
    const p = L.runNowPlan(st);
    if (p.stay) { startRun(p.warmup, false); return; }
    leaveRun(false);
    run();
  }

  function enterRun() {
    st.running = true;
    $("view-setup").hidden = true; $("view-run").hidden = false;
    $("hands-off").hidden = !BenchLogic.handsOffShown(warmOnly);   // a warm-up-only job has no shots and no flagged input: the card is for a Run
    $("setup-actions").hidden = true; $("run-actions").hidden = false;
    $("update-bar").hidden = true;   // no update check on the benchmark screen (launcher only)
    $("cancel-run").hidden = false; $("open-results").hidden = true; $("copy-error").hidden = true; $("back").hidden = true; $("run-now").hidden = true; $("back").textContent = "Done";
    $("run-result").hidden = true;
    lastResult = null;
    $("result-figure").hidden = true; $("copy-image").hidden = true; $("result-card").removeAttribute("src");
    $("image-status").textContent = ""; $("result-files").textContent = "";
    $("run-phase").textContent = "Preparing"; $("run-detail").textContent = ""; $("run-ends").textContent = "";
    $("run-shot").textContent = "Waiting for the world";
    $("cancel-run").textContent = warmOnly ? "Cancel warm-up" : "Cancel test";
    $("run-bar").parentElement.classList.add("indeterminate"); $("run-bar").style.width = "";
    ["m-frame", "m-commit", "m-ws"].forEach((id) => { $(id).textContent = "–"; });
    $("run-warnings").replaceChildren(); $("run-elapsed").textContent = ""; lastStatus = null;
    $("run-shots").hidden = warmOnly;
    shotBarsPrev = null;
    drawShotBars(L.shotBars(shots.length, null, shotTitles(), null, null));
  }

  // The per-shot bars (owner, 2026-12-04): a bar and the average fps under each shot; a finished
  // shot keeps both for the rest of the run and on the closing screen.
  let shotBarsPrev = null;
  const shotTitles = () => shots.map((s, i) => L.fmt.shot(i, shots.length, s).replace(/^Shot \d+ of \d+ · /, ""));
  function drawShotBars(bars) {
    shotBarsPrev = bars;
    const titles = shotTitles();
    // 5 per row, equal cells (L.shotCell): the full name wraps instead of being cut
    $("run-shots").replaceChildren(...bars.map((b, i) => el("div", { class: `shot ${b.state}`, "data-i": i,
      style: `grid-row:${b.row + 1};grid-column:${b.col + 1}`, title: b.title },
      el("div", { class: "sbar" }, el("div", { class: "sfill", style: `width:${(b.fill * 100).toFixed(1)}%` })),
      el("div", { class: "sname" }, titles[i]), el("div", { class: "sfps" }, b.label))));
  }

  // recheck: false when the cache was just checked (Run now), so the launcher's Run does not find
  // the check started again and answer "still being checked"
  function leaveRun(recheck = true) {
    runId = null;
    st.running = false;
    warmOnly = false;
    $("view-setup").hidden = false; $("view-run").hidden = true;
    $("setup-actions").hidden = false; $("run-actions").hidden = true;
    $("update-bar").hidden = false;
    $("copy-image").hidden = true;
    if (recheck) checkCache(); else safeRender();
  }

  // runs that have ended: a late progress event of one never brings the run screen back
  const finishedRuns = new Set();

  function onProgress(s) {
    // a run going while the launcher is shown: the run screen comes back and follows it
    if (L.progressAttaches(st.running, finishedRuns, s.runId)) {
      finished = false;
      runId = s.runId;
      enterRun();
    }
    if (finished || (runId && s.runId !== runId)) return;
    runId = s.runId;
    $("run-phase").textContent = s.phaseLabel;
    $("run-detail").textContent = s.detail || "";
    const measuring = s.phase === "measuring";
    const line = L.fmt.shot(s.shotIndex, s.shotCount, shots[s.shotIndex]);
    $("run-shot").textContent = line || (measuring ? "Measuring" : s.phaseLabel);
    $("run-ends").textContent = measuring && s.endsInS !== null ? L.endsLine(s, measuring)
      : s.waitLeftS !== null && !warmOnly && s.warmupFraction === null && s.overallFraction == null && !/warm/i.test(s.phaseLabel || "") ? `gives up in ${L.fmt.clock(s.waitLeftS)}` : "";
    const bar = $("run-bar").parentElement;
    // Warm shaders and run: one bar from start to end; a warm-up: its progress; a run: the timeline
    const rb = L.runBar(s);
    bar.classList.toggle("indeterminate", rb.indeterminate);
    $("run-bar").style.width = rb.width;
    drawShotBars(L.shotBars(shots.length, s, shotTitles(), shotBarsPrev, null));
    $("m-frame").textContent = L.fmt.ms(s.frameTimeMs);
    $("m-commit").textContent = L.fmt.gib(s.privateCommitGib);
    $("m-ws").textContent = L.fmt.gib(s.workingSetGib);
    $("run-warnings").replaceChildren(...(s.warnings || []).map((w) => el("li", {}, w)));
    lastStatus = { s, at: performance.now() };
    drawLive(0);
  }

  // The run screen ticks by itself (owner, 2026-12-05: Elapsed and TOTAL TIME LEFT stood still
  // while the runner waited): every second the last status is redrawn as it reads now
  // (L.tickLines); the runner's next status replaces it.
  let lastStatus = null;
  function drawLive(dt) {
    if (!lastStatus) return;
    const s = lastStatus.s;
    $("run-elapsed").textContent = L.elapsedText(s.elapsedS, dt);
    // the same labelled lines as the in-game overlay (header, TOTAL TIME LEFT, details, live status)
    if (s.lines && s.lines.length) {
      const lines = L.tickLines(s.lines, dt);
      $("run-phase").textContent = lines[0].text;
      // a warning shows once: as an amber bullet in the list, not also as a line here
      $("run-detail").replaceChildren(...L.detailLines(lines.slice(1), s.warnings).map((l) => el("div", { class: `status-${l.style}` }, l.text)));
    }
  }
  setInterval(() => {
    if (!st.running || finished || !lastStatus) return;
    drawLive((performance.now() - lastStatus.at) / 1000);
  }, 1000);

  function onFinished(r) {
    if (r.runId) finishedRuns.add(r.runId);
    if (runId && r.runId !== runId) return;
    finished = true;
    $("hands-off").hidden = true;       // the game is closed: hands back
    const ok = r.status === "completed";
    if (warmOnly) { warmOnlyFinished(r, ok); return; }
    const box = $("run-result");
    box.hidden = false;
    box.className = `result ${ok ? "ok" : "fail"}`;
    $("result-title").textContent = ok ? "Test complete" : r.status === "cancelled" ? "The test was cancelled" : "The test did not complete";
    const ne = L.notExactBadge(r);
    $("result-notexact").hidden = !ne;
    $("result-notexact").textContent = ne ? ne.label : "";
    $("result-notexact").title = ne ? ne.title : "";
    $("result-notexact-line").hidden = !ne;
    $("result-notexact-line").textContent = ne ? `${ne.preset}: ${ne.line}` : "";
    $("result-lines").replaceChildren(...L.resultLines(r).map((l, i) => {
      const li = el("li", {}, l);
      for (const b of L.shotBadgesAt(r, i)) li.append(" ", el("span", { class: "badge badge-input", title: b.title }, b.label));
      return li;
    }));
    showResult(r);
    $("run-phase").textContent = ok ? "Finished" : r.status === "cancelled" ? "Cancelled" : "Stopped";
    $("run-detail").textContent = "";
    $("run-ends").textContent = "";
    if (ok) $("run-shot").textContent = `All ${shots.length} shots measured`;
    // the bars stay as they are (done shots keep their final fps); only a good end fills the last ones
    if (ok) drawShotBars(L.shotBars(shots.length, null, shotTitles(), shotBarsPrev, "ok"));
    const bar = $("run-bar").parentElement;
    bar.classList.remove("indeterminate");
    $("run-bar").style.width = ok ? "100%" : $("run-bar").style.width;
    $("cancel-run").hidden = true;
    $("open-results").hidden = !r.runFolder; $("back").hidden = false;
    $("open-results").dataset.path = r.runFolder || "";
    call("notify_done", { ok, sound: !!cfg.advanced.soundAtEnd });
  }

  // The end of a warm-up-only pass: stays on the run screen with a short card (what was warmed and
  // for how long, or why not) and "Run now" / "Back"; the launcher's notice turns green on Back.
  function warmOnlyFinished(r, ok) {
    if (ok) warmedFor = warmingFor;
    const card = L.warmCard(r, ok);
    const box = $("run-result");
    box.hidden = false;
    box.className = `result ${ok ? "ok" : "fail"}`;
    $("result-title").textContent = card.title;
    $("result-notexact").hidden = true;
    $("result-notexact-line").hidden = true;
    $("result-lines").replaceChildren();
    $("run-phase").textContent = card.phase;
    $("run-detail").textContent = "";
    $("run-ends").textContent = "";
    $("run-shot").textContent = card.title;
    const bar = $("run-bar").parentElement;
    bar.classList.remove("indeterminate");
    if (ok) $("run-bar").style.width = "100%";
    $("cancel-run").hidden = true;
    // a warm-up has no results folder to offer: Back, and Copy error details on a failure
    $("open-results").hidden = !card.openResults || !r.runFolder;
    $("open-results").dataset.path = r.runFolder || "";
    $("copy-error").hidden = !card.copyError;
    $("copy-error").dataset.text = card.errorText || "";
    $("back").hidden = false; $("back").textContent = "Back";
    $("run-now").hidden = !card.runNow;
    call("notify_done", { ok, sound: !!cfg.advanced.soundAtEnd });
  }

  // ---------------------------------------------------------------- results (the card's look)
  let lastResult = null;
  const resultPath = (kind) => {
    const f = lastResult && lastResult.result;
    if (!f) return "";
    return kind === "html" ? f.htmlPath || "" : f.imagePath || f.htmlPath || "";
  };

  // The score in the card's style, the result image itself (same picture as the PNG beside the
  // HTML), Copy image / Save image, and what happened to the raw files.
  async function showResult(r) {
    lastResult = r;
    const f = r.result;
    if (!f) return;
    const src = resultPath("image");
    // with the result image shown, a failed run's reason and every warning with its reason stay
    // above it (1.0.19: the reasons were replaced by the image); everything else is in the image
    const setLines = (lines) => $("result-lines").replaceChildren(...lines.map((l) => el("li", {}, l)));
    if (src) setLines(L.resultNote(r));
    const files = [];
    if (f.htmlPath) files.push(`Report: ${f.htmlPath}`);
    if (f.imagePath) files.push(`Image: ${f.imagePath}`);
    if (f.mosaicPath) files.push(`Mosaic: ${f.mosaicPath}`);
    if (f.rawNote) files.push(f.rawNote);
    for (const p of f.problems || []) files.push(p);
    $("result-files").replaceChildren(...files.map((t) => el("div", {}, t)));
    $("open-html").hidden = !f.htmlPath;
    $("copy-image").hidden = true;   // shown only once the image file was read back
    if (src) {
      const img = await call("result_image", { path: src });
      if (lastResult !== r) return;
      if (img.ok) {
        // decoded off the main thread before it is shown (a 4K card is a large picture)
        const card = $("result-card");
        card.decoding = "async";
        card.src = img.ok;
        await card.decode().catch(() => {});
        if (lastResult !== r) return;
        $("result-figure").hidden = false;
        $("copy-image").hidden = !L.copyImageVisible(img);
      }
      else {
        $("copy-image").hidden = true; $("result-figure").hidden = true;
        setLines(L.resultLines(r));
        $("result-files").append(el("div", { class: "amber" }, `The result image could not be shown: ${img.err.message || img.err}`));
      }
    }
  }

  async function copyImage() {
    const p = resultPath("image");
    if (!p) return;
    $("image-status").textContent = "Copying…";
    const r = await call("copy_result_image", { path: p });
    $("image-status").textContent = r.ok !== undefined ? "Copied: paste it into a chat or a document." : `Not copied: ${r.err.message || r.err}`;
  }

  async function saveImage() {
    const p = resultPath("image");
    if (!p) return;
    const r = await call("save_result_image", { path: p });
    if (r.err) $("image-status").textContent = `Not saved: ${r.err.message || r.err}`;
    else if (r.ok) $("image-status").textContent = `Saved: ${r.ok}`;
  }

  // ---------------------------------------------------------------- start
  async function start() {
    info = (await call("app_info")).ok;
    presets = (await call("list_presets")).ok || [];
    specs = (await call("list_settings")).ok || [];
    allShots = shots = (await call("shots")).ok || [];
    shotSets = (await call("shot_sets")).ok || [];
    // No port is filled in at launch (owner, 2026-12-04); the saved one stays in the
    // config file for the CLI until one is picked here (L.startupConfig / L.configToSave).
    ({ cfg, keptLayer } = L.startupConfig((await call("load_config")).ok, info.elevatedStart));
    if (cfg.video === undefined) cfg.video = true;
    cfg.overrides = {};   // presets are not changed per run (base presets are locked; custom ones are edited)
    if (!presets.some((p) => p.id === cfg.presetId)) cfg.presetId = (presets.find((p) => p.default) || presets[0] || { id: "" }).id;
    document.title = `GTAVI-Bench ${info.version}${info.elevated ? " (elevated)" : ""}`;

    $("layer").value = cfg.layerPath; $("game").value = cfg.gamePath;
    $("output").value = cfg.outputDir || info.defaultOutputDir; $("output").placeholder = info.defaultOutputDir;
    $("overlay").checked = cfg.overlay;
    $("video").checked = cfg.video;
    $("evidence-screenshot").checked = cfg.evidenceScreenshot;
    $("mosaic").checked = cfg.advanced.mosaic !== false;
    {
      // "Short run: 4 of the 10 scenes" (off by default), with the scenes it measures under it
      const sv = L.shortRunView(shotSets);
      $("short-run-field").hidden = !sv.available;
      $("short-run-label").textContent = sv.label;
      $("short-run-hint").textContent = sv.hint;
      $("short-run").checked = sv.available && !!cfg.shortRun;
    }
    fillPresetSelect();

    bindInput("layer", "layerPath"); bindInput("game", "gamePath"); bindInput("output", "outputDir");
    $("preset").addEventListener("change", () => setField("presetId", $("preset").value));
    $("overlay").addEventListener("change", () => setField("overlay", $("overlay").checked));
    $("video").addEventListener("change", () => setField("video", $("video").checked));
    $("evidence-screenshot").addEventListener("change", () => setField("evidenceScreenshot", $("evidence-screenshot").checked));
    // the mosaic choice lives under the new saved key advanced.mosaic (the old Advanced
    // checkbox's stillsMosaic was a default, not a choice, and is ignored)
    $("mosaic").addEventListener("change", () => { cfg.advanced.mosaic = $("mosaic").checked; save(); render(); });
    // a short run's cache is warm when its own 4 scenes were warmed: checked again for the choice
    $("short-run").addEventListener("change", async () => { await setField("shortRun", $("short-run").checked); await checkCache(); });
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
    document.querySelectorAll(".tab").forEach((t) => t.addEventListener("click", () => selectTab(t.dataset.tab)));
    $("close-details").addEventListener("click", () => { $("sheet-details").hidden = true; });
    bindAdvanced("adv-ready", "readinessTimeoutS", (e) => Math.max(30, parseInt(e.value, 10) || 360));
    bindAdvanced("adv-overlay-hide", "overlayHideDuringMeasurement", (e) => e.checked);
    bindAdvanced("adv-sound", "soundAtEnd", (e) => e.checked);
    bindAdvanced("adv-keep-raw", "keepRaw", (e) => e.checked);
    bindAdvanced("adv-preload-jobs", "preloadJobs", (e) => Math.min(256, Math.max(0, parseInt(e.value, 10) || 0)));
    $("layer-name").addEventListener("change", () => setLayerName($("layer-name").value));
    // the whole name is selected on focus, so typing replaces it (after the click's own caret)
    $("layer-name").addEventListener("focus", () => setTimeout(() => { if (document.activeElement === $("layer-name")) $("layer-name").select(); }, 0));
    $("layer-name").addEventListener("blur", () => renderLayerName());
    $("copy-image").addEventListener("click", copyImage);
    $("save-image").addEventListener("click", saveImage);
    $("open-html").addEventListener("click", () => resultPath("html") && call("open_report", { path: resultPath("html") }));
    bindAdvanced("adv-presentmon", "presentmonPath", (e) => e.value.trim());
    bindAdvanced("adv-channel", "updateChannel", (e) => e.value);
    bindAdvanced("adv-repo", "updateRepo", (e) => e.value.trim());
    $("run").addEventListener("click", () => run());
    // the footer's Warm shaders and run is the only warm action (owner, 2026-12-04: no buttons in the notice)
    $("elevate").addEventListener("click", relaunchElevated);
    $("elevate-hide").addEventListener("click", () => {
      cfg.advanced = Object.assign({}, cfg.advanced, { hideElevateOffer: true });
      save();
      renderElevate(L.layerView(st.layerPath, st.det, st.detErr));
    });
    $("warm-run").addEventListener("click", () => run("warm-then-measure"));
    $("cancel-run").addEventListener("click", () => runId && call("cancel_run", { runId }));
    $("copy-error").addEventListener("click", () => { try { navigator.clipboard.writeText($("copy-error").dataset.text || ""); } catch (e) { /* no clipboard */ } });
    $("open-results").addEventListener("click", () => call("open_folder", { path: $("open-results").dataset.path }));
    $("back").addEventListener("click", () => leaveRun());
    $("run-now").addEventListener("click", runNow);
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
    // at most one progress render per frame: the newest event wins (no backlog of DOM work)
    let pendingProgress = null;
    await T.event.listen("run-progress", (e) => {
      const first = pendingProgress === null;
      pendingProgress = e.payload;
      if (first) requestAnimationFrame(() => { const s = pendingProgress; pendingProgress = null; if (s) onProgress(s); });
    });
    await T.event.listen("run-finished", (e) => onFinished(e.payload));
    await T.event.listen("play-seed-progress", (e) => {
      if (!st.seeding) return;
      st.seeding = { done: e.payload.doneBytes, total: e.payload.totalBytes, stopping: st.seeding.stopping };
      render();
    });

    st.layerPath = cfg.layerPath; st.gamePath = cfg.gamePath;
    render();
    call("ui_ready");
    // a port filled in at start (elevated relaunch) runs the same detect path as a typed one
    const sc = L.startupChecks(cfg);
    await Promise.all([sc.layer ? checkLayer() : null, sc.settings ? checkSettings() : null, sc.game ? checkGame() : null]);
    window.__ready = true;
  }

  start();
})();
