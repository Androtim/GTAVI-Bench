// SPDX-License-Identifier: GPL-3.0-or-later
// Off-screen preview only: when the page is opened outside the app (no Tauri bridge) with
// ?preview=<state>, answer the commands with canned data so a headless browser can render it.
// Inside the app window.__TAURI__ exists and this file does nothing.
"use strict";
(function () {
  if (window.__TAURI__) return;
  const q = new URLSearchParams(location.search);
  const mode = q.get("preview");
  if (!mode) return;
  // loading: the port check never answers (field locked, Run greyed out); source/unsupported: an
  // unsupported port (Run greyed out with "Can't run: ...")
  const layer = { empty: "", source: "C:\\layers\\my-layer\\src", unsupported: "C:\\layers\\my-layer\\src", cold: "C:\\layers\\victory\\victory.exe", partial: "C:\\layers\\victory-xmem\\victory.exe" }[mode]
    ?? "C:\\layers\\victory\\victory.exe";
  const game = mode === "empty" ? "" : "D:\\Games\\GTAVI";
  const det = (p) => {
    if (p.endsWith("src")) return { path: p, kind: "source", exe: null, profileId: "victory", profileTitle: "VIctory (play front-end, F1 settings menu)", family: "VIctory", confidence: "medium", score: 5, profileStatus: "ready",
      support: { level: "unsupported", reasons: ["This is source code, not a build: pick the built exe (usually target\\release\\victory.exe) or a release folder. To build it, see the port's README."], suggestion: null }, capabilities: [], facts: [], evidence: [] };
    const partial = p.includes("xmem");
    return { path: p, kind: "build", exe: p, profileId: partial ? "victory-xmem" : "victory", profileTitle: partial ? "VIctory-xmem (unified-memory build)" : "VIctory (play front-end, F1 settings menu)",
      family: "VIctory", confidence: partial ? "medium" : "high", score: 9, profileStatus: partial ? "partial" : "ready",
      support: partial ? { level: "partial", reasons: ["No frame log: frame times come from PresentMon only."], suggestion: null, elevate: "x" } : { level: "supported", reasons: [], suggestion: null, elevate: mode === "cold" ? "x" : null },
      capabilities: [{ name: "Launch with settings", state: "works", note: "all nine settings applied" }, { name: "Frame log", state: partial ? "missing" : "works", note: partial ? "flagged NO_FRAME_LOG" : "per-frame times from the play log" }],
      facts: ["Executable: victory.exe"], evidence: ["VICTORY_KEYS_FILE in the executable"] };
  };
  const specs = [["console_profile", "Console profile", ["series-x", "series-s"], "series-x"], ["output_resolution", "Resolution", ["1920x1080", "2560x1440", "3840x2160"], "2560x1440"],
    ["upscaler", "Upscaler", ["dlss", "title", "none"], "dlss"], ["upscaler_mode", "Upscaler mode", ["dlaa", "quality", "balanced", "performance", "ultraperformance", "native"], "quality"],
    ["framegen", "Framegen", ["off", "2x", "3x", "4x"], "off"], ["framegen_type", "Framegen type", ["auto", "dlss", "fsr", "fsr4"], "auto"],
    ["ray_tracing", "Ray tracing", ["off", "software", "hardware"], "off"], ["frame_cap_fps", "Frame cap (fps)", [], "0"], ["window_mode", "Window mode", ["windowed", "borderless"], "windowed"]];
  const overrides = {};
  // portwatch: the default preset; ?preview=portwatch shows its closest-PortWatch warning before Run
  // (a 2560x1440 desktop, a port with FSR only): the "Not exact" badge, and Run stays allowed
  const presetList = [{ id: "portwatch", version: "1.0.0", title: "PortWatch: 3840x2160 output, upscaler on Quality (DLSS / FSR Quality, XeSS Ultra Quality), no framegen", description: "", default: true, kind: "base", locked: true, settingsHash: "" },
    { id: "series-x-default", version: "1.0.0", title: "Series X profile, 2560x1440, DLSS quality, no framegen", description: "", default: false, kind: "base", locked: true, settingsHash: "" },
    { id: "series-s", version: "1.0.0", title: "Series S profile, 1920x1080", description: "", default: false, kind: "base", locked: true, settingsHash: "" },
    { id: "fg-2x-borderless", version: "3", title: "Custom", description: "", default: false, kind: "custom", locked: false, settingsHash: "",
      basedOn: { name: "series-x-default", version: "1.0.0", settingsHash: "" } }];
  const customValues = { framegen: "2x", window_mode: "borderless" };
  const startPreset = mode === "custom" || mode === "cold" ? "fg-2x-borderless" : mode === "portwatch" ? "portwatch" : "series-x-default";
  const portwatchNotExact = { label: "PortWatch (closest)", badge: "Not exact",
    title: "The settings don't exactly match PortWatch:\nFSR Quality instead of DLSS Quality (this port has no DLSS)\noutput 2560x1440 instead of 3840x2160 (your desktop is 2560x1440)",
    line: "FSR Quality instead of DLSS Quality (this port has no DLSS); output 2560x1440 instead of 3840x2160 (your desktop is 2560x1440)",
    warning: "Not exact PortWatch: FSR Quality instead of DLSS Quality (this port has no DLSS); output 2560x1440 instead of 3840x2160 (your desktop is 2560x1440).",
    exactHint: "set your desktop to 3840x2160 (NVIDIA DSR 2.25x, then Windows display settings), then run.",
    steps: "1. In the NVIDIA Control Panel, Manage 3D settings, turn on DSR - Factors (2.25x DL on a 2560x1440 screen), then Apply.\n2. In Windows Settings, System, Display, set the display resolution to 3840x2160.\n3. Click Run.\n4. When it has finished, set Windows' display resolution back.",
    mismatches: [] };
  const shots = [["indoor-static", "indoor", "static"], ["indoor-moving", "indoor", "moving"], ["outdoor-static", "outdoor", "static"], ["outdoor-moving", "outdoor", "moving"]]
    .map(([id, area, camera]) => ({ id, area, camera }));
  const listeners = {};
  const answers = {
    app_info: () => ({ version: "0.2.0", defaultOutputDir: "C:\\Users\\you\\Documents\\GTAVI-Bench", configPath: "", service: "preview" }),
    list_presets: () => presetList,
    create_custom_preset: (a) => { const p = { id: a.name, version: "1", title: "Custom", description: "", default: false, kind: "custom", locked: false, settingsHash: "",
      basedOn: { name: a.from, version: "1.0.0", settingsHash: "" } }; presetList.push(p); return p; },
    rename_custom_preset: (a) => { const p = presetList.find((x) => x.id === a.name); p.id = a.newName; return p; },
    delete_custom_preset: (a) => { presetList.splice(presetList.findIndex((x) => x.id === a.name), 1); return null; },
    edit_custom_preset: (a) => { const p = presetList.find((x) => x.id === a.name); Object.assign(customValues, a.changes); p.version = String(+p.version + 1); return p; },
    list_settings: () => specs.map(([key, label, choices]) => ({ key, label, help: "", kind: choices.length ? "choice" : "integer", choices })),
    shots: () => shots,
    load_config: () => ({ layerPath: layer, gamePath: game, presetId: startPreset, overrides, outputDir: "", overlay: true, video: false,
      advanced: { warmup: "ask", presentmonPath: "", overlayHideDuringMeasurement: false, soundAtEnd: false, updateRepo: "", readinessTimeoutS: 360, updateChannel: "stable",
        keepRaw: false, stillsMosaic: false, fullPreload: false, preloadJobs: 0, layerNames: {} } }),
    layer_identity: () => ({ name: "kilo-nvidia", name_source: "folder_name", git: { release: "landing13" }, sha256: "2899fece" + "0".repeat(56), sha8: "2899fece" }),
    result_image: () => "data:image/svg+xml," + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="960" height="760"><rect width="960" height="760" rx="22" fill="#13151d"/><text x="40" y="80" fill="#a4abbd" font-family="sans-serif" font-size="18">result image (preview stand-in)</text></svg>'),
    detect_layer: (a) => mode === "loading" ? new Promise(() => {}) : det(a.path),
    validate_game_folder: (a) => ({ path: a.path, ok: true, exe: a.path + "\\game_scarlett_master.exe", message: "game_scarlett_master.exe found (build 1.0.2.1)." }),
    effective_settings: (a) => {
      const settings = specs.map(([key, label, , pv]) => {
        const p = presetList.find((x) => x.id === a.presetId) || presetList[0];
        const value = p.kind === "custom" ? (customValues[key] ?? pv) : pv;
        return { key, label, presetValue: pv, value, overridden: value !== pv, supportedByLayer: true };
      });
      const p = presetList.find((x) => x.id === a.presetId) || presetList[0];
      return { presetId: p.id, presetVersion: p.version, settings, custom: p.kind !== "base", kind: p.kind, settingsHash: "", basedOn: p.basedOn || null, summary: "",
        runBlocker: null, notExact: mode === "portwatch" && p.id === "portwatch" && a.layer ? portwatchNotExact : null };
    },
    check_shader_cache: () => ["cold", "warmup", "warmed"].includes(mode) && !warmedNow
      ? { state: "stale", message: "warmed with other settings", notes: [] } : { state: "warm", message: "", notes: [] },
    // the warnings before Run (the real service's words): the closest PortWatch, and for a "locked"
    // port (an Arbor-mix locked build) no title press and 5-second frame times
    plan_warnings: (a) => [
      ...(mode === "portwatch" && a.presetId === "portwatch" ? [{ code: "PORTWATCH_CLOSEST", text: portwatchNotExact.warning }] : []),
      ...(/locked/i.test(a.layer || "") ? [
        { code: "PRESS_A_YOURSELF", text: "Press A on the title screen yourself: Bench cannot press it (this port takes no key file)" },
        { code: "NO_FRAME_TIMES", text: "No per-frame times: this port logs none, and Bench needs administrator rights to time every frame itself, " +
          "so frame times will be the port's 5-second averages, with no stutter figures and no frame-time log. Restart GTAVI-Bench as administrator to measure every frame." }] : []),
    ],
    start_run: () => ({ runId: "r1", runFolder: "C:\\out\\r1" }),
  };
  let warmedNow = false;                // "warmed": the warm-up-only pass has finished
  window.__TAURI__ = {
    core: { invoke: async (name, args) => (answers[name] ? answers[name](args || {}) : null) },
    event: { listen: async (name, cb) => { listeners[name] = cb; return () => {}; } },
  };
  // Drive the views the screenshot wants once the page is up.
  const until = () => new Promise((r) => { const t = setInterval(() => { if (window.__ready) { clearInterval(t); r(); } }, 20); });
  until().then(async () => {
    // The launcher starts with an empty port field (a saved port is not filled in): pick it the
    // way a user would, then wait for its check (and the preset's) unless it never answers.
    if (layer) {
      const input = document.getElementById("layer");
      input.value = layer;
      input.dispatchEvent(new Event("change"));
      const t0 = Date.now();
      while (mode !== "loading" && Date.now() - t0 < 2000 && (input.readOnly || document.getElementById("run").dataset.loading === "1")) {
        await new Promise((r) => setTimeout(r, 20));
      }
      await new Promise((r) => setTimeout(r, 20));
    }
    if (mode === "settings" || mode === "custom" || mode === "create") document.getElementById("open-settings").click();
    if (mode === "create") { await new Promise((r) => setTimeout(r, 50)); [...document.querySelectorAll("#preset-head button")].find((b) => b.textContent.startsWith("Create")).click(); }
    if (mode === "details") document.querySelector("#layer-status .link").click();
    if (mode === "missing") { document.getElementById("game").value = ""; }
    if (mode === "warmup" || mode === "warmed") {
      document.getElementById("warm-run").click();
      await new Promise((r) => setTimeout(r, 50));
      listeners["run-progress"]({ payload: { runId: "r1", phase: "warmup", phaseLabel: "Warming up shaders", detail: null, shotIndex: null, shotCount: 4,
        progress: null, endsInS: null, waitLeftS: null, elapsedS: 214, frameTimeMs: 31.2, privateCommitGib: 18.1, workingSetGib: 10.9, warnings: [],
        warmupFraction: null, overallFraction: 0.47, lines: [{ text: "GTAVI-Bench  WARMING UP SHADERS", style: "header" }, { text: "TOTAL TIME LEFT: about 12:40", style: "big" },
          { text: "Warming up shaders (warm-up, not measured): 47 % of the test (step 2 of 3: warm-up route)", style: "big" },
          { text: "Progress: ██████████░░░░░░░░░░ 47 %", style: "normal" },
          { text: "The measured pass follows in the same game, without closing it", style: "normal" }] } });
      if (mode === "warmed") {
        warmedNow = true;
        listeners["run-finished"]({ payload: { runId: "r1", status: "completed", message: "Shaders warmed - 9 min 24 s",
          runFolder: "C:\\out\\r1-warmup", reportPath: null, shots: [], flags: [], result: null } });
      }
    }
    if (mode === "run" || mode === "result") {
      document.getElementById("run").click();
      await new Promise((r) => setTimeout(r, 50));
      listeners["run-progress"]({ payload: { runId: "r1", phase: "measuring", phaseLabel: "Measuring", detail: null, shotIndex: 2, shotCount: 4, progress: 0.58,
        shotFps: [96.2, 71.4, 58.9, null], shotLenS: [55, 60, 55, 70], shotProgress: 0.31,
        endsInS: 98, waitLeftS: null, elapsedS: 301, frameTimeMs: 13.7, privateCommitGib: 19.42, workingSetGib: 11.86, warnings: [],
        lines: [{ text: "GTAVI-Bench  MEASURING", style: "header" }, { text: "TOTAL TIME LEFT: about 1:38 - Loading area\u2026", style: "big" },
          { text: "Shot 3 of 4: Outdoor, static camera", style: "normal" }, { text: "This shot: 0:38 left of 0:55 (measured: don't touch the game)", style: "normal" },
          { text: "Now: 73 fps, 14 ms per frame (last second)", style: "normal" }, { text: "Camera: pinned   Time of day: 12:00 held", style: "normal" }] } });
      if (mode === "result") listeners["run-finished"]({ payload: { runId: "r1", status: "completed", message: "Report written.", runFolder: "C:\\out\\r1", reportPath: null,
        shots: shots.map((s, i) => ({ name: s.id, valid: true, frameTimeMedianMs: 9.8 + 2.3 * i, frameTimeP95Ms: 13 + 3 * i, frameTimeP99Ms: 16.7 + 4 * i, fpsMean: 90 - 12 * i, flags: [] })),
        privateCommitPeakGib: 21.0, workingSetPeakGib: 12.5, flags: [],
        result: { htmlPath: "C:\out\r1\r1.html", imagePath: "C:\out\r1\r1.png", mosaicPath: null, rawKept: false,
          rawNote: "Raw files removed after the HTML was checked (keep them with Settings > Advanced > Raw data).", problems: [],
          display: { headline: "Score 546", qualifier: "(partial: streaming not measured)", total: 546, provisional: false, partial: true,
            playable: "Playable: 59.8 % (17.9 fps average)", playablePct: 59.8, keyNumbers: [], about: [], notes: [],
            parts: [["frame_rate", "Frame rate", 598, "POOR", "#f59e0b"], ["smoothness", "Smoothness (frame-time consistency)", 201, "BAD", "#ef4444"],
              ["memory", "Memory", 910, "MEH", "#eab308"], ["loading", "Loading", 779, "MEH", "#eab308"], ["streaming", "Streaming", null, null, null]]
              .map(([id, label, points, judge, judgeColour]) => ({ id, label, points, judge, judgeColour, text: "", weightPct: 0 })),
            gameRam: { value: "24.5 GiB", label: "RAM committed (game process, private commit median)", detail: "Private commit 24.5 / 25.0 GiB · in RAM now (working set) 16.1 / 16.4 GiB · private working set 6.6 / 6.8 GiB · dedicated VRAM 11.9 / 12.2 GiB (median / peak)" },
            pcRam: { low: true, text: "PC: 32 GB RAM · 16.6 GiB available at start · 0.5 GiB median available while measuring" },
            gpu: "RTX 5070 Ti 16 GB", bottleneck: { kind: "cpu", text: "CPU-bound: busiest core 94 %, GPU 68 %" },
            paging: { perS: 7.1, high: false, text: "paging 7.1 hard faults/s (game process, 1575 total)" } } } } });
    }
    // progress is drawn on the next animation frame (app.js merges events per frame)
    await new Promise((r) => requestAnimationFrame(() => setTimeout(r, 0)));
    window.__shot = true;
  });
})();
