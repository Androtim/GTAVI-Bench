// SPDX-License-Identifier: GPL-3.0-or-later
// Pure view logic: what the window says, computed from the service's answers. No DOM, no IPC, so
// app/tests/logic.test.js checks it with plain Node. Messages are state-aware: nothing is said
// about a field until it is set, and the shader-cache banner needs a usable port, a valid game
// folder and a finished check.
"use strict";
(function (root) {
  const LABELS = {
    console_profile: "Console profile", output_resolution: "Resolution", upscaler: "Upscaler",
    upscaler_mode: "Upscaler mode", framegen: "Framegen", framegen_type: "Framegen type",
    ray_tracing: "Ray tracing", frame_cap_fps: "Frame cap (fps)", window_mode: "Window mode",
  };
  const VALUE_LABELS = {
    "series-x": "Series X", "series-s": "Series S", dlss: "DLSS", title: "Game's own", none: "None", dlaa: "DLAA",
    ultraperformance: "Ultra performance", ultraquality: "Ultra quality", fsr: "FSR", xess: "XeSS", fsr4: "FSR 4", off: "Off", software: "Software",
    hardware: "Hardware", windowed: "Windowed", borderless: "Borderless", auto: "Auto", native: "Native",
  };

  function valueLabel(key, v) {
    v = String(v);
    if (key === "frame_cap_fps") return v === "0" ? "Uncapped" : `${v} fps`;
    if (key === "framegen" && v.endsWith("x")) return `On (${v})`;
    if (VALUE_LABELS[v]) return VALUE_LABELS[v];
    if (key === "output_resolution") return v.replace("x", " x ");
    return v.charAt(0).toUpperCase() + v.slice(1);
  }

  const blank = (s) => !s || !String(s).trim();

  const PILL = { supported: ["green", "Supported"], partial: ["amber", "Partial"], unsupported: ["red", "Unsupported"] };

  /** Port field status. det: LayerDetection or null (not checked yet); err: {code, message} or null. */
  function layerView(path, det, err) {
    if (blank(path)) return { state: "empty", hint: "Pick your port to start" };
    if (err) return { state: "error", message: err.message || String(err) };
    if (!det) return { state: "checking" };
    const level = det.support.level;
    let [color, label] = PILL[level] || PILL.unsupported;
    if (det.kind === "source") label = "Source code, not a build";
    return {
      state: level, color, label, family: det.family, profile: det.profileId, profileTitle: det.profileTitle,
      status: det.profileStatus, confidence: det.confidence, kind: det.kind,
      reasons: (det.support.reasons || []).filter((r) => r.replace(/\.$/, "").toLowerCase() !== label.toLowerCase())
        // the elevated banner above the footer says this once (owner, 2026-12-04)
        .filter((r) => !(det.support.elevate && /present events/i.test(r) && /frame times/i.test(r))),
      suggestion: det.support.suggestion || null,
      // "Run with elevated privileges" and its one line: this account may not read present events
      // and the port logs no frames (the service decides; null: no button)
      elevate: level === "unsupported" ? null : det.support.elevate || null,
      capabilities: (det.capabilities || []).map((c) => `${c.name}: ${c.note}`),
      facts: det.facts || [], evidence: det.evidence || [],
    };
  }

  const usableLayer = (lv) => lv.state === "supported" || lv.state === "partial";

  /** Game folder status: nothing until it is set. */
  function gameView(path, check, err) {
    if (blank(path)) return { state: "empty" };
    if (err) return { state: "error", message: err.message || String(err) };
    if (!check) return { state: "checking" };
    return { state: check.ok ? "ok" : "error", message: check.message };
  }

  /** Should the shader cache be checked now? With a usable port: the cache's state is read from the
   *  layer, the preset and the cache folder, never from the game folder (owner, 2026-12-04: no notice
   *  at all while the game folder was empty). gv is kept for callers; it plays no part. */
  function shouldCheckCache(lv, _gv) {
    return usableLayer(lv);
  }

  const CACHE_TEXT = {
    cold: "Shaders are not warmed up for this port yet. The first run would compile them while measuring.",
    partial: "Shaders partly warmed. The last warm-up was stopped.",
    stale: "The shaders were warmed up by a different build or with other settings, so they must be rebuilt by this build.",
    unknown: "This port's shader cache can't be checked.",
  };
  // owner, 2026-12-04: Run never warms shaders by itself. A cache that is not warm is warmed only
  // by "Warm shaders and run" (the warm-up, then the measured pass in the same game, not closed);
  // Run asks first (WARM_DIALOG). The notice's action is Warm shaders and run.
  const NOT_WARM_CHOICE = "Use Warm shaders and run (not measured warm-up first, can take 10+ minutes). Run asks first.";

  /** The notice's text for a cache that is not warm. A stale cache names what differs when the
   *  service knows it ("Warmed with upscaler fsr, this run uses dlss: the shaders must be rebuilt by
   *  this build."), else the general sentence. */
  function cacheText(cache) {
    if (cache.state === "partial") return cache.message;
    if (cache.state === "stale" && /rebuilt by this build/.test(cache.message || "")) return cache.message;
    return CACHE_TEXT[cache.state] || cache.message;
  }

  /** The warning when Run is clicked and the shaders aren't warmed (owner, 2026-12-04): a very clear
   *  warning and three answers, Warm shaders and run first (the default). value: the run request's
   *  warmup ("warm-then-measure" | "anyway") or null for Cancel. */
  const WARM_DIALOG = {
    title: "Shaders aren't warmed for this port",
    text: "Shaders aren't warmed for this port. The run will stutter while shaders compile, and the frame times and score will be wrong. " +
      "Warm shaders and run warms them first (not measured), then measures in the same game without closing it.",
    buttons: [
      { label: "Warm shaders and run", value: "warm-then-measure", primary: true },
      { label: "Run anyway", value: "anyway" },
      { label: "Cancel", value: null },
    ],
  };

  /** Bytes as whole megabytes (at least 1 MB). */
  function mb(bytes) {
    return `${Math.max(1, Math.round((bytes || 0) / 1e6))} MB`;
  }

  // owner, 2026-12-04: a Bench cache that is not warm is copied from the play cache of the same
  // layer first (a few seconds instead of a long warm-up); short words only
  const PLAY_LEAD = { cold: "Shaders aren't warmed for this port yet", stale: "Shaders aren't warmed for this build yet",
    partial: "Shaders are only partly warmed for this port", unknown: "Shaders aren't warmed for this port yet" };

  /** The notice's text when the owner's play cache can be copied (cache.play: PlayCacheOffer).
   *  Informational only: Run does the copy (owner, 2026-12-04: no buttons in the notice). */
  function playOfferText(cache) {
    const p = cache.play;
    const other = p.sameBuild === false ? " Another port build made them, so this one recompiles them." : "";
    return `${PLAY_LEAD[cache.state] || PLAY_LEAD.cold}. Run copies them from your play cache first (${mb(p.bytes)}, a few seconds).${other}`;
  }

  /** The line while the play cache is copied (seeding: {done, total} bytes). */
  function seedingText(seeding) {
    const t = seeding.total || 0;
    const pct = t > 0 ? Math.min(99, Math.floor((seeding.done || 0) / t * 100)) : 0;
    return { message: `Copying shaders from your play cache… ${pct} %`, detail: t > 0 ? `${mb(seeding.done)} of ${mb(t)}` : "" };
  }

  /** The shader notice, or null. cache: ShaderCacheCheck or null (check not run yet). Amber while
   *  the cache is not warm, informational only (no buttons: Run copies from the play cache when it
   *  can be copied, cache.play, and the footer's Warm shaders and run warms); green "Shaders warmed up" once a warm-up from the
   *  launcher has finished and the cache reads warm (warmedUp), green "Shaders copied from your
   *  play cache" while a cache copied from it reads warm (cache.fromPlay). seeding: the copy's
   *  progress while it runs ({done, total} bytes), else null. */
  function cacheBanner(lv, gv, cache, warmupChoice, warmedUp, seeding) {
    if (!shouldCheckCache(lv, gv) || !cache) return null;
    if (seeding) {
      const t = seedingText(seeding);
      return { state: "seeding", ok: false, message: t.message, detail: t.detail, forced: true, choice: null, choiceText: t.detail,
        busy: true };
    }
    if (cache.state === "warm") {
      if (warmedUp) return { state: "warmed", ok: true, message: "Shaders warmed up", detail: cache.message, forced: false, choice: null,
        choiceText: "The next run measures without compiling shaders first." };
      return cache.fromPlay ? { state: "copied", ok: true, message: "Shaders copied from your play cache", detail: cache.message, forced: false,
        choice: null, choiceText: "The next run measures without compiling shaders first." } : null;
    }
    // nothing is forced and nothing is chosen ahead (warmupChoice is ignored): Run asks
    if (cache.play) {
      return { state: cache.state, ok: false, message: playOfferText(cache), detail: cache.message, forced: false,
        choice: "ask", choiceText: "" };
    }
    return {
      state: cache.state, ok: false, message: cacheText(cache), detail: cache.message, forced: false,
      choice: "ask", choiceText: cache.seed ? `${NOT_WARM_CHOICE} ${seedText(cache.seed)}` : NOT_WARM_CHOICE,
    };
  }

  /** 1.0.17: the seed Warm shaders and run copies first (cache.seed: SeedOffer), said before Run:
   *  "Warm shaders and run first copies 25,774 files (1.25 GB) from another GTAVI-Bench cache of this
   *  port (C:\...\standard-hitman-v7), then runs `warm --used` before the game." */
  function seedText(seed) {
    const n = (seed.files || 0).toLocaleString("en-US");
    const size = (seed.bytes || 0) >= 1e9 ? `${((seed.bytes || 0) / 1e9).toFixed(2)} GB` : mb(seed.bytes);
    const then = seed.then ? `, then runs ${seed.then} before the game` : "";
    return `Warm shaders and run first copies ${n} files (${size}) from another GTAVI-Bench cache of this port (${seed.from})${then}.`;
  }

  /** The one-line settings summary under the preset. eff: EffectiveSettings or null.
   *  A base preset is locked; a custom preset lists what differs from the base it was made from. */
  function settingsLine(eff) {
    if (!eff) return { custom: false, locked: false, line: "" };
    const custom = eff.kind ? eff.kind !== "base" : !!eff.custom;
    const changed = eff.settings.filter((s) => s.overridden).map((s) => `${LABELS[s.key] || s.label} ${valueLabel(s.key, s.value)}`);
    const unsupported = eff.settings.filter((s) => !s.supportedByLayer).map((s) => LABELS[s.key] || s.label);
    let line;
    if (!custom) line = "Base preset, locked";
    else if (eff.basedOn) line = `Custom, from ${eff.basedOn.name} ${eff.basedOn.version}` + (changed.length ? ": " + changed.join(", ") : ": same settings");
    else line = "Preset from the definitions folder";
    if (unsupported.length) line += ` · not applied by this port: ${unsupported.join(", ")}`;
    return { custom, locked: !custom, line };
  }

  const NAME_RE = /^[A-Za-z0-9][A-Za-z0-9_-]{0,39}$/;

  /** Problem with a new custom preset name, or null. Nothing is said while the name is blank.
   *  except: the preset being renamed (its own name is fine). Mirrors bench-core presets::check_name. */
  function checkPresetName(name, presets, except) {
    if (blank(name)) return null;
    name = String(name).trim();
    if (!NAME_RE.test(name)) return "Use up to 40 letters, digits, - or _, starting with a letter or digit.";
    const same = (presets || []).find((p) => p.id.toLowerCase() === name.toLowerCase() && (!except || p.id.toLowerCase() !== except.toLowerCase()));
    if (!same) return null;
    return same.kind === "base" ? `"${same.id}" is a base preset; choose another name.` : `A preset called "${same.id}" already exists.`;
  }

  /** A free name for a custom preset made from `baseId`: "<base>-custom", then "-custom-2", ... */
  function suggestPresetName(baseId, presets) {
    const taken = new Set((presets || []).map((p) => p.id.toLowerCase()));
    const stem = `${baseId}-custom`.slice(0, 33);
    if (!taken.has(stem.toLowerCase())) return stem;
    for (let i = 2; ; i++) if (!taken.has(`${stem}-${i}`.toLowerCase())) return `${stem}-${i}`;
  }

  /** Dropdown groups: base presets first, then custom ones, then definitions-folder ones. */
  function presetGroups(presets) {
    const groups = [["base", "Base presets"], ["custom", "Custom presets"], ["local", "Definitions folder"]];
    return groups.map(([kind, label]) => ({
      kind, label,
      items: (presets || []).filter((p) => (p.kind || "base") === kind).map((p) => ({
        id: p.id, text: kind === "base" ? p.title : `${p.id} (custom${p.basedOn ? `, from ${p.basedOn.name}` : ""})`, locked: kind === "base",
      })),
    })).filter((g) => g.items.length);
  }

  /** One row of the preset list in the settings view. */
  function presetRow(p) {
    const kind = p.kind || "base";
    const locked = kind === "base";
    const sub = locked ? `Base preset ${p.version} · locked`
      : kind === "custom" ? `Custom · revision ${p.version}` + (p.basedOn ? ` · from ${p.basedOn.name} ${p.basedOn.version}` : "")
      : `Definitions folder · ${p.version}`;
    return { id: p.id, name: locked ? p.title : p.id, sub, locked, editable: kind === "custom",
      actions: locked ? ["duplicate"] : kind === "custom" ? ["rename", "delete"] : [] };
  }

  /** What is missing before Run can start (Run stays clickable and shows this list). */
  function missing(st) {
    const out = [];
    const lv = layerView(st.layerPath, st.det, st.detErr);
    const gv = gameView(st.gamePath, st.game, st.gameErr);
    if (lv.state === "empty") out.push("Pick your port.");
    else if (lv.state === "error") out.push("The port can't be checked: " + lv.message);
    else if (lv.state === "checking") out.push("The port is still being checked.");
    else if (lv.state === "unsupported") out.push("The port can't be used: " + (lv.reasons[0] || lv.label));
    if (gv.state === "empty") out.push("Pick the game folder.");
    else if (gv.state === "error") out.push(gv.message);
    else if (gv.state === "checking") out.push("The game folder is still being checked.");
    if (st.effErr) out.push(st.effErr.message);
    return out;
  }

  /** The Run button. Greyed out (enabled: false) while the port or the preset is being
   *  checked (loading: true) and when the port is unsupported ("Can't run: <reason>"). Anything
   *  else missing (no port picked yet, no game folder) keeps Run clickable: the click lists it.
   *  st.layerBusy: detect_layer is running; st.settingsBusy: effective_settings and the cache
   *  check after it are running (owner, 2026-12-04). */
  function runState(st) {
    const lv = layerView(st.layerPath, st.det, st.detErr);
    if (st.layerBusy || (lv.state === "checking" && !blank(st.layerPath))) {
      return { enabled: false, loading: true, reason: "Checking the port…" };
    }
    if (st.settingsBusy) return { enabled: false, loading: true, reason: "Loading the preset…" };
    if (st.seeding) return { enabled: false, loading: true, reason: "Copying shaders from your play cache…" };
    if (lv.state === "unsupported") return { enabled: false, loading: false, reason: "Can't run: " + (lv.reasons[0] || lv.label) };
    const pb = presetBlocker(st);
    if (pb) return { enabled: false, loading: false, reason: "Can't run: " + pb.short };
    // a refusal the run's plan knows before the launch (the camera can't be pinned: owner,
    // 2026-12-05, "no, refuse such runs"): Run disabled with its own plain words
    const blocker = planBlocker(st);
    if (blocker) return { enabled: false, loading: false, reason: blocker };
    return { enabled: true, loading: false, reason: null };
  }

  /** The words of the run plan's refusal (st.plan: a warning with `blocks`), or null. Only with a
   *  usable port: the plan depends on it. */
  function planBlocker(st) {
    const lv = layerView(st.layerPath, st.det, st.detErr);
    if (!usableLayer(lv)) return null;
    const b = (Array.isArray(st.plan) ? st.plan : []).find((w) => w && w.blocks && w.text);
    return b ? b.text : null;
  }

  /** The preset's refusal known before Run (EffectiveSettings.runBlocker: the PortWatch checks for
   *  this port and desktop), or null. text: the full message with its steps, shown under the
   *  preset; short: its first clause, for the line by Run. Only with a usable port (the check
   *  depends on it). */
  /** The detected port name as the tool would print it: the identity's name and its release (a
   *  tag, a release from the commit subject, else the product/file version), as on the result card
   *  (bench_core::layerid::card_lines): "kilo-nvidia · landing13". */
  function detectedLayerName(id) {
    if (!id) return "";
    const name = (id.name || "").trim();
    const g = id.git || {};
    const rel = [g.release, id.product_version, id.file_version].map((x) => (x || "").trim()).find((x) => x) || "";
    if (!name) return rel;
    return rel && !name.toLowerCase().includes(rel.toLowerCase()) ? `${name} · ${rel}` : name;
  }

  /** The Port name field: the user's saved name for this exe's sha-256, else the detected name as
   *  the real value (autofilled, not saved). */
  function layerNameField(id, names) {
    if (!id || !id.sha256) return { shown: false, value: "", detected: "", saved: false };
    const detected = detectedLayerName(id);
    const own = ((names || {})[id.sha256.toLowerCase()] || "").trim();
    return { shown: true, value: own || detected, detected, saved: !!own };
  }

  /** What to remember for this exe after an edit: the edited name, or null (forget it, so the
   *  detected name fills in again) when it is empty or the detected name itself. */
  function layerNameToSave(value, detected) {
    const v = (value || "").trim();
    return v && v !== (detected || "").trim() ? v : null;
  }

  function presetBlocker(st) {
    const lv = layerView(st.layerPath, st.det, st.detErr);
    const text = st.eff && st.eff.runBlocker;
    if (!usableLayer(lv) || blank(text)) return null;
    const head = String(text).split("\n")[0];
    const cut = [head.indexOf(": "), head.indexOf(". ")].filter((i) => i > 0);
    const short = cut.length ? head.slice(0, Math.min(...cut)) : head.replace(/\.$/, "");
    return { text: String(text), short: short + " (see under the preset)" };
  }

  /** A closest-PortWatch preset (EffectiveSettings.notExact: this port can't run PortWatch
   *  exactly, so Bench runs the closest settings it supports): the amber "Not exact" badge next to
   *  the preset (title: the mismatches, one per line) and the warning under it. Null for an exact
   *  PortWatch, another preset, an unusable port or a refusal (the refusal says why instead). The
   *  run stays allowed. */
  function presetNotExact(st) {
    const lv = layerView(st.layerPath, st.det, st.detErr);
    return usableLayer(lv) && !presetBlocker(st) ? notExactBadge(st.eff) : null;
  }

  /** The "Not exact" badge of an EffectiveSettings or a RunResult (its notExact), or null. */
  function notExactBadge(x) {
    const n = x && x.notExact;
    if (!n) return null;
    return { label: n.badge || "Not exact", preset: n.label || "PortWatch (closest)", title: n.title || "", line: n.line || "", warning: n.warning || "", hint: n.exactHint || "", steps: n.steps || "" };
  }

  /** Request ids for one kind of question: begin() before asking, isLatest(id) when the answer
   *  arrives; an answer to a superseded question is dropped (a slow old answer never overwrites a
   *  newer one). */
  function latest() {
    let n = 0;
    return { begin: () => ++n, isLatest: (id) => id === n };
  }

  /** How long a check (port detection, the preset's settings, the shader cache) may take before
   *  the launcher gives up on it and says so, instead of an endless spinner (owner, 2026-12-04:
   *  "never completes the preset thing"). The service may still answer later: a late answer to the
   *  latest question is still used. */
  const CHECK_LIMIT_S = 90;
  /** After this many seconds a check's line says what it is reading. */
  const STILL_AFTER_S = 2;

  /** The answer of `p` ({ok} or {err}), or `onTimeout()`'s {err} after `ms`; never rejects. */
  function timed(p, ms, onTimeout) {
    let t = null;
    const late = new Promise((resolve) => { t = setTimeout(() => resolve({ err: onTimeout() }), ms); });
    const safe = Promise.resolve(p).then((r) => r, (e) => ({ err: { code: "error", message: (e && e.message) || String(e) } }));
    return Promise.race([safe, late]).finally(() => clearTimeout(t));
  }

  /** A check's busy line: "Loading the preset…", then after STILL_AFTER_S "Still loading the
   *  preset… 12 s (reading target/release/victory.exe (21 MB))". activity: {what, seconds} or null. */
  function busyText(base, elapsedS, activity) {
    if (!(elapsedS >= STILL_AFTER_S)) return `${base}…`;
    const what = activity && activity.what ? ` (${activity.what})` : "";
    return `Still ${base.charAt(0).toLowerCase()}${base.slice(1)}… ${Math.floor(elapsedS)} s${what}`;
  }

  /** The error a check that took too long ends with. */
  function timeoutError(what, limitS, activity) {
    const last = activity && activity.what ? ` (last step: ${activity.what})` : "";
    return { code: "timeout", message: `${what} took more than ${limitS} s${last}. Pick it again to retry.` };
  }

  /** The line under the preset: the busy text while it loads, the error if it failed, else the
   *  settings summary. */
  function presetLine(st, elapsedS) {
    if (st.settingsBusy) return { busy: true, error: false, text: busyText("Loading the preset", elapsedS, st.activity) };
    if (st.effErr && !st.eff) return { busy: false, error: true, text: st.effErr.message || String(st.effErr) };
    return { busy: false, error: false, text: settingsLine(st.eff).line };
  }

  /** The choices the launcher starts with: the saved ones, but never a port (owner,
   *  2026-12-04: "no port should be filled in by default"). The saved port stays in the
   *  config file (the CLI uses it) until the user picks one here: keptLayer. */
  function startupConfig(saved, start) {
    const cfg = Object.assign({ layerPath: "", gamePath: "", presetId: "", overrides: {}, outputDir: "", overlay: true, video: false, evidenceScreenshot: true, shortRun: false, advanced: {} }, saved || {});
    let keptLayer = cfg.layerPath || "";
    cfg.layerPath = "";
    // an elevated relaunch carries the launcher's layer, preset and game on its command line
    // (app_info.elevatedStart): they are filled in, so the window opens on the same choices
    if (start) {
      if (start.layer) { cfg.layerPath = start.layer; keptLayer = start.layer; }
      if (start.preset) cfg.presetId = start.preset;
      if (start.game) cfg.gamePath = start.game;
    }
    return { cfg, keptLayer };
  }

  /** Which checks the first screen runs: a filled-in layer (elevated relaunch) goes through the
   *  same detect path as a typed or pasted one (checkLayer, which also checks the preset); only an
   *  empty port field leaves the preset check on its own. */
  function startupChecks(cfg) {
    const layer = !!(cfg && cfg.layerPath && String(cfg.layerPath).trim());
    return { layer, settings: !layer, game: !!(cfg && cfg.gamePath) };
  }

  /** The arguments of the relaunch_elevated command: the launcher's current choices. */
  function elevateArgs(cfg) {
    return { layer: cfg.layerPath || null, preset: cfg.presetId || null, game: cfg.gamePath || null };
  }

  /** The bottom bar's "Run with elevated privileges" button and its one short line. Shown under
   *  the service's rule (lv.elevate: this account may not capture, the port logs no frames, the
   *  layer isn't unsupported); a message from a declined or failed relaunch replaces the line. */
  const ELEVATE_TEXT = "Windows only lets programs running as administrator read the game's frame presentation. Without it, this run writes no frame-time CSV (frame-time-log.csv, PresentMon format), and this port gives 5-second averages only: no per-frame times and no stutter figures.";
  // the soft offer: the port logs its own frames (the service sends the marker "more-data")
  const ELEVATE_TITLE = "Not running as administrator: no frame-time CSV, no per-frame times";
  const ELEVATE_SOFT = "more-data";
  const ELEVATE_SOFT_TITLE = "Not running as administrator: no frame-time CSV";
  const ELEVATE_SOFT_TEXT = "Windows only lets programs running as administrator read the game's frame presentation, so this run won't write the frame-time CSV (frame-time-log.csv, PresentMon format) or count displayed and dropped frames. Frame times still come from the port's own log. Restart as administrator to get them.";
  function elevateButton(lv, msg, hideSoft) {
    if (!lv || !lv.elevate) return { shown: false, soft: false, title: "", note: "" };
    if (lv.elevate === ELEVATE_SOFT) {
      // "Don't show again" (advanced.hideElevateOffer) hides only this one; the strong banner stays
      if (hideSoft) return { shown: false, soft: true, title: "", note: "" };
      return { shown: true, soft: true, title: ELEVATE_SOFT_TITLE, note: msg || ELEVATE_SOFT_TEXT };
    }
    return { shown: true, soft: false, title: ELEVATE_TITLE, note: msg || ELEVATE_TEXT };
  }

  /** What save_config writes: the launcher's choices, with the kept port while the field is empty
   *  and untouched. */
  function configToSave(cfg, keptLayer) {
    return keptLayer && !cfg.layerPath ? Object.assign({}, cfg, { layerPath: keptLayer }) : cfg;
  }

  /** "1 min 31 s", "4 min 16 s", "45 s". */
  function minSec(s) {
    s = Math.max(0, Math.round(s || 0));
    const m = Math.floor(s / 60), r = s % 60;
    return m ? (r ? `${m} min ${r} s` : `${m} min`) : `${r} s`;
  }

  /** The "Short run" checkbox (owner, 2026-12-05: "a 'short run' checkbox in the menu that clearly
   *  indicates it tests only 4 scenes and not 10"), from the service's shot sets (shot_sets): its
   *  label, the hint under it (the scenes, that it compares only with other short runs, and the
   *  scenes' length against the full run's) and whether the path has a short set at all. */
  function shortRunView(sets) {
    const s = (sets || []).find((x) => x && x.id === "short");
    if (!s) return { available: false, label: "", hint: "", shots: [] };
    const n = (s.shots || []).length;
    const label = s.label || `Short run: ${n} of the ${s.of} scenes`;
    const timing = s.timelineS > 0 && s.fullTimelineS > 0
      ? ` The scenes take ${minSec(s.timelineS)} instead of ${minSec(s.fullTimelineS)}; loading and any warm-up come on top.` : "";
    return { available: true, label, hint: `${s.hint || ""}${timing}`.trim(), shots: s.shots || [] };
  }

  /** The shots a run measures: the short set's when "Short run" is ticked, else every shot. */
  function runShots(all, sets, shortRun) {
    const v = shortRunView(sets);
    if (!shortRun || !v.available) return all || [];
    return (all || []).filter((s) => v.shots.includes(s.id));
  }

  /** "Warm shaders and run" button (footer): shown with a usable port; usable when Run would be
   *  and nothing is running. Clicking it is runDecision(st, "warm-then-measure").
   *  owner, 2026-12-04: hidden while the shader cache is warm (nothing to warm). While the check
   *  runs (st.cache null) the last known state (st.lastCacheState) stands, so the button does not
   *  flash; with no known state yet it stays hidden until the first result. A failed or unknown
   *  check shows it. */
  function warmRunButton(st) {
    const lv = layerView(st.layerPath, st.det, st.detErr);
    const gv = gameView(st.gamePath, st.game, st.gameErr);
    const rs = runState(st);
    const known = st.cache ? st.cache.state : (st.lastCacheState || null);
    const waiting = !known && shouldCheckCache(lv, gv) && !st.effErr;
    const shown = (usableLayer(lv) || lv.state === "checking") && known !== "warm" && !waiting;
    return { shown, enabled: rs.enabled && !st.running };
  }

  /** What the launcher says while the run's warnings are worked out (Service::plan_warnings). */
  const PLAN_CHECKING = "Bench is still checking what this run would start with.";
  /** The confirm when Run would start with warnings (owner, 2026-12-05: "camera not pinned? ...
   *  why didn't it tell me before the run"). */
  const CONFIRM_TITLE = "Run with these warnings?";
  const CONFIRM_TEXT = "Bench knows these before the game starts:";
  /** The warnings the launcher shows in other places, by code: the shader cache in its notice and
   *  in WARM_DIALOG, the closest PortWatch under the preset; the frame times in the administrator
   *  banner while it shows. */
  const SHOWN_ELSEWHERE = ["CACHE_NOT_WARM", "PORTWATCH_CLOSEST"];
  const FRAME_TIME_CODES = ["NO_FRAME_TIMES", "NO_FRAME_TIME_LOG"];

  /** The run's warnings as the service planned them (st.plan: [{code, text}], in the run's order),
   *  less the codes in `except`. */
  function planTexts(st, except) {
    return (Array.isArray(st.plan) ? st.plan : []).filter((w) => w && w.text && !w.blocks && !(except || []).includes(w.code)).map((w) => w.text);
  }

  /** The "Before you run" box in the launcher, shown as soon as the port and the preset are picked:
   *  every warning the run would start with that the launcher does not already show elsewhere
   *  (`elevateShown`: the administrator banner is up). {shown, busy, items}. */
  function beforeRunBox(st, elevateShown) {
    const lv = layerView(st.layerPath, st.det, st.detErr);
    if (!usableLayer(lv) || presetBlocker(st)) return { shown: false, busy: false, items: [] };
    if (st.planBusy && !Array.isArray(st.plan)) return { shown: true, busy: true, items: [PLAN_CHECKING] };
    const items = planTexts(st, SHOWN_ELSEWHERE.concat(elevateShown ? FRAME_TIME_CODES : []));
    return { shown: items.length > 0, busy: false, items };
  }

  /** Run (choice null), Warm shaders and run (choice "warm-then-measure") or the warning's Run
   *  anyway ("anyway") clicked: list what is missing, ask, or start. Run never warms shaders by
   *  itself (owner, 2026-12-04): with a cache that is not warm, Run asks (WARM_DIALOG); only Warm
   *  shaders and run warms, in the same game process as the measured pass. Every warning the run
   *  would start with is on that question, or on a confirm of its own when the cache is warm
   *  (owner, 2026-12-05); `confirmed`: the answer to one of them, which starts. */
  function runDecision(st, choice, confirmed) {
    const rs = runState(st);
    if (!rs.enabled) return { action: "blocked", reason: rs.reason };
    const m = missing(st);
    if (m.length) return { action: "missing", items: m };
    const lv = layerView(st.layerPath, st.det, st.detErr);
    const gv = gameView(st.gamePath, st.game, st.gameErr);
    if (shouldCheckCache(lv, gv) && !st.cache) return { action: "missing", items: ["The shader cache is still being checked."] };
    // the warnings are said before the run, never after it started
    if (st.planBusy && !Array.isArray(st.plan)) return { action: "missing", items: [PLAN_CHECKING] };
    const notWarm = !!st.cache && st.cache.state !== "warm";
    // the play cache first (once per click: a failed copy falls through); copying is not warming,
    // and Run anyway measures the cache as it is
    if (notWarm && st.cache.play && !st.seedTried && choice !== "anyway") return { action: "seed" };
    // every warning but the cache's (the question below is about it)
    const items = planTexts(st, ["CACHE_NOT_WARM"]);
    const start = (warmup) => (confirmed || !items.length ? { action: "start", warmup }
      : { action: "ask", title: CONFIRM_TITLE, message: CONFIRM_TEXT, items,
          buttons: [{ label: warmup === "warm-then-measure" ? "Warm shaders and run" : "Run", value: warmup, primary: true }, { label: "Cancel", value: null }] });
    if (choice === "warm-then-measure") return start("warm-then-measure");
    if (!notWarm) return start("proceed");
    if (choice === "anyway") return { action: "start", warmup: "anyway" };
    return { action: "ask", title: WARM_DIALOG.title, message: WARM_DIALOG.text, items, buttons: WARM_DIALOG.buttons };
  }

  /** "Run now" on a warm-up's end card, once the shader cache has been checked again (st.cache set):
   *  stay on the run screen and start (stay: true, warmup) when Run would start straight away;
   *  anything the launcher must show first (a question, the play-cache copy, something missing)
   *  goes back to it (stay: false). Never decided while the cache is still being checked: that
   *  dropped the owner back to the launcher with "still being checked" (2026-12-04). */
  function runNowPlan(st) {
    if (!st.cache) return { stay: false, reason: "checking" };
    const d = runDecision(st, null);
    return d.action === "start" ? { stay: true, warmup: d.warmup } : { stay: false, reason: d.action };
  }

  /** Should a progress event bring the run screen up? Yes while the launcher is shown (running
   *  false) for a run that has not finished: the run screen stays up while a run is active. */
  function progressAttaches(running, finishedIds, runId) {
    return !running && !!runId && !finishedIds.has(runId);
  }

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
    confidence(c) { return { high: "high confidence", medium: "medium confidence", low: "low confidence" }[c] || ""; },
  };

  /** The shot that result line i describes when the user's input reached the game in it
   *  (USER_INPUT_DURING_SHOT, a warning: the line gets a small INPUT badge), else null. */
  function inputShotAt(r, i) {
    const s = r.shots && r.shots.length && i >= 1 && i <= r.shots.length ? r.shots[i - 1] : null;
    return s && (s.flags || []).includes("USER_INPUT_DURING_SHOT") ? s : null;
  }

  /** The shot that result line i describes when its world had not finished streaming in
   *  (STREAM_NOT_SETTLED, a warning: the line gets a small STREAMING badge), else null. */
  function streamShotAt(r, i) {
    const s = r.shots && r.shots.length && i >= 1 && i <= r.shots.length ? r.shots[i - 1] : null;
    return s && (s.flags || []).includes("STREAM_NOT_SETTLED") ? s : null;
  }

  /** The small amber warning badges of result line i (owner, 2026-12-04): "input" when the user's
   *  input reached the game, "streaming" when the world had not finished streaming in
   *  (STREAM_NOT_SETTLED), "stall" for LONG_STALL. Never HUD_VISIBLE (owner: "no HUD badge") or the idle camera. */
  function shotBadgesAt(r, i) {
    const s = r.shots && r.shots.length && i >= 1 && i <= r.shots.length ? r.shots[i - 1] : null;
    if (!s) return [];
    const f = s.flags || [];
    const out = [];
    if (f.includes("USER_INPUT_DURING_SHOT")) out.push({ label: "input", title: "Your input reached the game during this shot" });
    if (f.includes("STREAM_NOT_SETTLED")) out.push({ label: "streaming", title: "The world had not finished streaming in when this shot began" });
    if (f.includes("LONG_STALL")) out.push({ label: "stall", title: "A frame of 2 s or more fell in this shot: a real stall, counted in its statistics" });
    return out;
  }

  /** The run screen's per-shot bars (owner, 2026-12-04): one small bar per shot, as wide as the shot's
   *  planned length, with its average fps under it. A done shot is full and keeps its final fps for
   *  the rest of the run, the current one fills as it plays (live fps), upcoming ones are empty with
   *  "–". `prev` (the bars of the last event) keeps a finished shot's value if an event misses it.
   *  A value from the port's 5 s averages only (shotFpsApprox, no per-frame times) reads "≈ 59.3".
   *  p: {shotIndex, phase, shotFps[], shotFpsApprox[], shotLenS[], shotProgress}; finished: the run ended (ok: all full). */
  function shotBars(count, p, names, prev, finished) {
    const fps = (p && p.shotFps) || [];
    const approx = (p && p.shotFpsApprox) || [];
    const lens = (p && p.shotLenS) || [];
    const closing = finished === "ok" || (p && ["closing", "reporting"].includes(p.phase));
    const measuring = !!p && p.phase === "measuring" && p.shotIndex !== null && p.shotIndex !== undefined;
    const out = [];
    for (let i = 0; i < count; i++) {
      const state = closing || (measuring && i < p.shotIndex) ? "done" : measuring && i === p.shotIndex ? "now" : "next";
      const live = typeof fps[i] === "number" && fps[i] > 0 ? fps[i] : null;
      const kept = prev && prev[i] && prev[i].fps !== null ? prev[i] : null;
      const v = live !== null ? live : state === "next" || !kept ? null : kept.fps;
      const ap = live !== null ? approx[i] === true : !!(kept && v !== null && kept.approx);
      const fill = state === "done" ? 1 : state === "now" ? Math.max(0, Math.min(1, (p && p.shotProgress) || 0)) : 0;
      const len = lens[i] > 0 ? lens[i] : 1;
      const name = (names && names[i]) || `Shot ${i + 1}`;
      const at = shotCell(i);
      const shown = v === null ? "–" : (ap ? "≈ " : "") + v.toFixed(1);
      const what = v === null ? "no average fps yet" : ap ? `about ${v.toFixed(1)} fps (from the port's 5 s averages)` : v.toFixed(1) + " fps";
      out.push({ state, fill, len, fps: v, approx: ap, label: shown, title: `${name}: ${what} (avg fps)`,
        name, row: at.row, col: at.col });
    }
    return out;
  }

  // The run screen's shot bars as a grid (owner, 2026-12-04: on one line, 11 shots cut their names
  // to "Outdo…"): SHOTS_PER_ROW cells per row, each the same width, the full name (wrapping to two
  // lines when needed, never cut), the average fps under each bar.
  const SHOTS_PER_ROW = 5;
  /** Shot i's place in the grid, 0-based: { row, col }. */
  function shotCell(i) {
    return { row: Math.floor(i / SHOTS_PER_ROW), col: i % SHOTS_PER_ROW };
  }
  /** How many shots each row holds: 11 -> [5, 5, 1]. */
  function shotRows(count) {
    const rows = [];
    for (let left = Math.max(0, count); left > 0; left -= SHOTS_PER_ROW) rows.push(Math.min(SHOTS_PER_ROW, left));
    return rows;
  }

  /** A number the report has, else "not measured" (1.0.19: a missing one was shown as 0.0). */
  const msOrNot = (v) => (typeof v === "number" && isFinite(v) ? `${v.toFixed(1)} ms` : "not measured");
  /** One shot's result line: its frame times, or "not measured" when it has none. */
  function shotLine(s) {
    const vals = [s.frameTimeMedianMs, s.frameTimeP95Ms, s.frameTimeP99Ms];
    if (vals.every((v) => typeof v !== "number")) return `${s.name}: not measured (no frame times in its window)`;
    return `${s.name}: median ${msOrNot(s.frameTimeMedianMs)}, p95 ${msOrNot(s.frameTimeP95Ms)}, p99 ${msOrNot(s.frameTimeP99Ms)}`;
  }
  /** Every warning with its reason, one per line ("Warning: CODE: detail"); the bare codes of an older result. */
  function warningLines(r) {
    return ((r.flagDetails && r.flagDetails.length ? r.flagDetails : r.flags) || []).map((f) => `Warning: ${f}`);
  }

  /** Result summary lines for the finished run. */
  function resultLines(r) {
    const lines = [];
    if (r.shots && r.shots.length) {
      const measured = r.shots.filter((s) => s.valid).length;
      lines.push(`${measured}/${r.shots.length} shots measured`);
      for (const s of r.shots) lines.push(shotLine(s));
    }
    if (r.loading && r.loading.length) {
      // loading, apart from the shots: load times compare only between equal shader cache states
      lines.push(`Loading (shader cache ${r.loadingCache || "unknown"} at launch)`);
      for (const p of r.loading) {
        if (p.seconds === null || p.seconds === undefined) lines.push(`${p.label}: ${p.detail || "not measured"}`);
        else lines.push(`${p.label}: ${p.seconds.toFixed(1)} s${p.detail ? " (" + p.detail + ")" : ""}`);
      }
    }
    if (r.privateCommitPeakGib !== null && r.privateCommitPeakGib !== undefined) {
      lines.push(`Peak private commit ${fmt.gib(r.privateCommitPeakGib)}, peak working set ${fmt.gib(r.workingSetPeakGib)}`);
    }
    // every flag with its reason, one per line (owner, 2026-12-05: no stealth invalidation)
    lines.push(...warningLines(r));
    if (r.message) lines.push(r.message);
    return lines;
  }

  /**
   * The card a warm-up-only job (Warm up shaders) ends on, on the run screen: success is one good line
   * ("Shaders warmed · 563 shaders · 9 min 24 s", the runner's message) with Run now; a failure or a
   * cancel is the reason in one line. The page stays until the user leaves.
   */
  // A warm-up-only run has no results to open: Back, plus "Copy error details" on a failure.
  // The details are the failure reason (a crash names its log) and the run folder.
  function errorDetails(r) {
    const msg = String((r && r.message) || "").trim();
    const parts = [msg || "The warm-up did not complete."];
    if (r && r.runFolder) parts.push(`Run folder: ${r.runFolder}`);
    return parts.join("\n");
  }
  function warmCard(r, ok) {
    const msg = String((r && r.message) || "").split(/\r?\n/)[0].trim();
    if (ok) return { title: msg || "Shaders warmed", phase: "Shaders warmed", runNow: true, openResults: false, copyError: false };
    const cancelled = r && r.status === "cancelled";
    return { title: msg || (cancelled ? "The warm-up was cancelled" : "The warm-up did not complete"), phase: cancelled ? "Cancelled" : "Stopped", runNow: false, openResults: false, copyError: !cancelled, errorText: errorDetails(r) };
  }

  // With the result image shown, the screen keeps above it: why a run did not complete (one short
  // line), then every warning with its reason (1.0.19: the image replaced them; owner, 2026-12-05:
  // every warning is shown with its reason in the app, no stealth). The image holds the score,
  // parts, RAM and shots.
  function resultNote(r) {
    const out = [];
    if (r.status !== "completed") {
      const why = r.message || (r.status === "cancelled" ? "The test was cancelled." : "");
      if (why) out.push(String(why).split("\n")[0]);
    }
    return out.concat(warningLines(r));
  }

  // "Copy results image" exists only when the image was actually read back (the file is there):
  // no image rendered, a failed render or a missing file hide the button, never just disable it.
  function copyImageVisible(imageResult) {
    return !!(imageResult && typeof imageResult.ok === "string" && imageResult.ok.startsWith("data:image/"));
  }

  const api = { copyImageVisible, LABELS, valueLabel, layerView, gameView, shouldCheckCache, cacheBanner, seedText, settingsLine, checkPresetName, suggestPresetName,
    presetGroups, presetRow, missing, runDecision, fmt, resultLines, resultNote, shotLine, warningLines, inputShotAt, streamShotAt, shotBadgesAt, shotBars };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  else root.BenchLogic = api;
  // The "Hands off the game" card is for a Run (its own warm-up pass included): a warm-up-only job
  // (the Warm up shaders button) has no shots to flag input on, so it never shows it.
  function handsOffShown(warmOnly) { return !warmOnly; }
  // The shot card's "Test ends in" line. A warm-up pass (warmupFraction set) is not the test: it shows
  // the warm-up's own time left, and nothing once that is 0, instead of "Test ends in 0:00".
  function endsLine(s, measuring) {
    if (!measuring || s.endsInS === null || s.endsInS === undefined) return "";
    if (s.overallFraction !== null && s.overallFraction !== undefined) return s.endsInS > 0 ? `Test ends in about ${fmt.clock(s.endsInS)}` : "";
    if (s.warmupFraction !== null && s.warmupFraction !== undefined) return s.endsInS > 0 ? `Warm-up ends in about ${fmt.clock(s.endsInS)}` : "";
    return `Test ends in ${fmt.clock(s.endsInS)}`;
  }
  /** The run screen's bar: "Warm shaders and run" has one overall bar (overallFraction, 0..1) from
   *  the start to the end; a warm-up its warm-up fraction; a measured run its timeline progress
   *  while measuring. {width: "37.0%" | "", indeterminate}. */
  function runBar(s) {
    const has = (v) => v !== null && v !== undefined;
    if (has(s.overallFraction)) return { width: `${(s.overallFraction * 100).toFixed(1)}%`, indeterminate: false };
    if (has(s.warmupFraction)) return { width: `${(s.warmupFraction * 100).toFixed(1)}%`, indeterminate: false };
    const measuring = s.phase === "measuring";
    return { width: measuring && has(s.progress) ? `${(s.progress * 100).toFixed(1)}%` : "", indeterminate: !measuring };
  }
  /** The run screen's detail lines (the overlay's, after its header): without the "Warning: …"
   *  lines the warnings list under the bar already shows as amber bullets (the 2026-12-04 16:45
   *  run showed the PortWatch closest warning twice, once red). The in-game overlay, which has no
   *  list, keeps them. */
  function detailLines(lines, warnings) {
    const listed = new Set((warnings || []).map((w) => `Warning: ${w}`));
    const shown = (warnings || []).length > 0;
    return (lines || []).filter((l) => !(l.style === "warn" && (listed.has(l.text) || (shown && /^\(and \d+ more warnings? in the launcher\)$/.test(l.text)))));
  }
  Object.assign(api, { detailLines });
  // the Run button's state and the launcher's start (kept off the line above so branches that add
  // to it merge cleanly); api is the exported object itself
  Object.assign(api, { runBar, warmRunButton, WARM_DIALOG, SHOTS_PER_ROW, shotCell, shotRows });
  // the warnings before Run (owner, 2026-12-05)
  Object.assign(api, { beforeRunBox, planBlocker, usableLayer, PLAN_CHECKING, CONFIRM_TITLE, CONFIRM_TEXT });
  Object.assign(api, { runState, presetBlocker, presetNotExact, notExactBadge, playOfferText, seedingText, mb, latest, startupConfig, startupChecks, elevateArgs, elevateButton, configToSave, shortRunView, runShots, minSec, detectedLayerName, layerNameField, layerNameToSave, handsOffShown, endsLine, warmCard, errorDetails, cacheText, runNowPlan, progressAttaches,
    CHECK_LIMIT_S, STILL_AFTER_S, timed, busyText, timeoutError, presetLine });
  /** The settings' "Old shader caches" list (docs/DESIGN.md, "Disk use"): one row per cache folder
   *  the service offers (idle for [retention] cache_days), biggest first, with its size and how long
   *  it has not been used. Rows: {name, size, idle, text}. `list` null: not read yet. */
  function oldCacheRows(list) {
    const size = (b) => b >= 1e9 ? `${(b / 1e9).toFixed(1)} GB` : mb(b);
    const days = (d) => { const n = Math.floor(d || 0); return n === 1 ? "1 day" : `${n} days`; };
    return (list || []).slice().sort((a, b) => (b.bytes || 0) - (a.bytes || 0) || String(a.name).localeCompare(String(b.name)))
      .map((c) => ({ name: c.name, size: size(c.bytes || 0), idle: `not used for ${days(c.idleDays)}`,
                     text: `${c.name} (${size(c.bytes || 0)}, not used for ${days(c.idleDays)})` }));
  }
  /** The line under the list: what it holds, or why it is empty. */
  function oldCacheNote(list, err) {
    if (err) return `The cache folders could not be read: ${err.message || err}`;
    if (list === null || list === undefined) return "Reading the cache folders…";
    if (!list.length) return "No shader cache has gone unused long enough to offer its removal.";
    const total = list.reduce((s, c) => s + (c.bytes || 0), 0);
    return `${list.length} cache folder${list.length === 1 ? "" : "s"} not used recently, ${(total / 1e9).toFixed(1)} GB in all. Removing one only costs a slower first run with that port or settings.`;
  }
  Object.assign(api, { oldCacheRows, oldCacheNote });

  // ---- the run screen ticks by itself (owner, 2026-12-05: "Elapsed 0:19" stood still for
  // minutes while the port preloaded and the runner sent nothing): every second the last status
  // is redrawn as it reads now. The next status from the runner replaces it (the countdown's own
  // correction). Same rules as bench_core::status::tick_lines.
  const HOLD_FLOOR_S = 5;
  /** m:ss (h:mm:ss from an hour), rounded up, as the runner writes them. */
  function tickClock(s) {
    const t = isFinite(s) ? Math.ceil(Math.max(0, s)) : 0;
    const p2 = (n) => String(n).padStart(2, "0");
    return t >= 3600 ? `${Math.floor(t / 3600)}:${p2(Math.floor(t / 60) % 60)}:${p2(t % 60)}` : `${Math.floor(t / 60)}:${p2(t % 60)}`;
  }
  const parseClock = (c) => c.split(":").reduce((t, x) => t * 60 + Number(x), 0);
  /** One line `dtS` seconds on: TOTAL TIME LEFT down (held at 0:05 at the least), every
   *  "M:SS so far", "M:SS elapsed" and "nothing new for M:SS" up. Whole seconds only. */
  function tickText(text, dtS) {
    const dt = isFinite(dtS) ? Math.floor(Math.max(0, dtS)) : 0;
    if (dt < 1 || typeof text !== "string") return text;
    const C = String.raw`(\d+(?::\d\d){1,2})`;
    return text
      .replace(new RegExp(`^(TOTAL TIME LEFT: (?:about )?)${C}`), (_, pre, c) => {
        const v = parseClock(c);
        return pre + tickClock(Math.max(v - dt, Math.min(v, HOLD_FLOOR_S)));
      })
      .replace(new RegExp(`${C}( so far| elapsed)|(nothing new for )${C}`, "g"), (m, c1, what, pre, c2) =>
        c1 !== undefined ? tickClock(parseClock(c1) + dt) + what : pre + tickClock(parseClock(c2) + dt));
  }
  /** The status lines (objects {text, style}) `dtS` seconds after they came. */
  function tickLines(lines, dtS) {
    return (lines || []).map((l) => ({ ...l, text: tickText(l.text, dtS) }));
  }
  /** The run screen's "Elapsed" `dtS` seconds after the status that said `elapsedS`. */
  function elapsedText(elapsedS, dtS) {
    const dt = isFinite(dtS) ? Math.max(0, dtS) : 0;
    return `Elapsed ${fmt.clock(Math.floor((elapsedS || 0) + dt))}`;
  }
  Object.assign(api, { tickText, tickLines, tickClock, elapsedText, HOLD_FLOOR_S });
})(typeof self !== "undefined" ? self : this);
