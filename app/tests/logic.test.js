// SPDX-License-Identifier: GPL-3.0-or-later
// State-aware message logic (app/ui/logic.js). Plain Node, no packages: node --test app/tests
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const L = require("../ui/logic.js");

const det = (level, extra = {}) => ({
  kind: "build", profileId: "victory", profileTitle: "VIctory", family: "VIctory", profileStatus: "ready", confidence: "high",
  support: { level, reasons: level === "supported" ? [] : ["reason one", "reason two"], suggestion: null },
  capabilities: [{ name: "Frame log", state: "works", note: "per-frame times" }], facts: [], evidence: [], ...extra,
});
const eff = (overridden = false) => ({
  presetId: "series-x-default", custom: overridden, summary: "",
  settings: [
    { key: "upscaler_mode", label: "Upscaler mode", presetValue: "quality", value: overridden ? "balanced" : "quality", overridden, supportedByLayer: true },
    { key: "frame_cap_fps", label: "Frame cap (fps)", presetValue: "0", value: "0", overridden: false, supportedByLayer: true },
  ],
});
const base = () => ({ layerPath: "", det: null, detErr: null, gamePath: "", game: null, gameErr: null, eff: eff(), effErr: null, cache: null, warmup: "ask" });

test("empty form: one friendly prompt, nothing about the other fields", () => {
  const s = base();
  assert.deepEqual(L.layerView(s.layerPath, null, null), { state: "empty", hint: "Pick your port to start" });
  assert.deepEqual(L.gameView("", null, null), { state: "empty" });
  assert.equal(L.cacheBanner(L.layerView("", null, null), L.gameView("", null, null), { state: "cold" }, "ask"), null);
  assert.deepEqual(L.runDecision(s).items, ["Pick your port.", "Pick the game folder."]);
});

test("layer pill words and colours", () => {
  assert.equal(L.layerView("x", det("supported"), null).label, "Supported");
  assert.equal(L.layerView("x", det("supported"), null).color, "green");
  assert.equal(L.layerView("x", det("partial"), null).color, "amber");
  const src = L.layerView("x", det("unsupported", { kind: "source", support: { level: "unsupported", reasons: ["Source code, not a build."], suggestion: "C:\t\victory.exe" } }), null);
  assert.equal(src.label, "Source code, not a build");
  assert.equal(src.color, "red");
  assert.equal(src.suggestion, "C:\t\victory.exe");
  assert.equal(L.layerView("x", det("unsupported"), null).label, "Unsupported");
  assert.equal(L.layerView("x", null, null).state, "checking");
  assert.equal(L.layerView("x", null, { code: "io", message: "boom" }).message, "boom");
});

test("no cache banner until a usable port, a valid game folder and a finished check", () => {
  const ok = L.layerView("x", det("supported"), null);
  const bad = L.layerView("x", det("unsupported"), null);
  const g = L.gameView("F:\g", { ok: true, message: "found" }, null);
  const gBad = L.gameView("F:\g", { ok: false, message: "No game" }, null);
  assert.equal(L.shouldCheckCache(ok, L.gameView("", null, null)), true, "the cache check does not need the game folder");
  assert.equal(L.shouldCheckCache(bad, g), false);
  assert.equal(L.shouldCheckCache(ok, gBad), true);
  assert.equal(L.shouldCheckCache(ok, g), true);
  assert.equal(L.cacheBanner(ok, g, null, "ask"), null, "check not run yet");
  assert.equal(L.cacheBanner(ok, g, { state: "warm", message: "" }, "ask"), null);
  for (const state of ["cold", "stale"]) {
    const b = L.cacheBanner(ok, g, { state, message: "m" }, "proceed");
    assert.equal(b.state, state);
    assert.equal(b.forced, false, "Run never warms by itself: nothing is forced");
    assert.equal(b.choice, "ask");
    assert.equal(b.choiceText, "Use Warm shaders and run (not measured warm-up first, can take 10+ minutes). Run asks first.");
    assert.doesNotMatch(b.choiceText, /Warm up shaders/, "the notice never offers the warm-up alone");
  }
  assert.match(L.cacheBanner(ok, g, { state: "stale", message: "m" }, "ask").message, /rebuilt by this build/);
  assert.equal(L.cacheBanner(ok, g, { state: "warm", message: "" }, "ask", true).message, "Shaders warmed up", "green after a warm-up");
  assert.equal(L.cacheBanner(ok, g, { state: "warm", message: "" }, "ask", true).ok, true);
  const pb = L.cacheBanner(ok, g, { state: "partial", message: "Shaders partly warmed (about 40 %). The last warm-up was cancelled." }, "ask");
  assert.equal(pb.forced, false, "a partly warmed cache: Run asks, it never warms by itself");
  assert.match(pb.message, /partly warmed \(about 40 %\)\. The last warm-up was cancelled\./);
  assert.ok(!/Run would warm|Warm up shaders/.test(pb.message), "the main line does not repeat the grey line");
  assert.doesNotMatch(pb.choiceText, /partly|long time/);
  const u = L.cacheBanner(ok, g, { state: "unknown", message: "m" }, "ask");
  assert.equal(u.forced, false);
  assert.equal(u.choice, "ask");
  assert.ok(L.cacheBanner(L.layerView("x", det("partial"), null), g, { state: "cold", message: "" }, "warm"));
  // 1.0.17: the seed from another Bench cache is said before Run, with its size and the step it enables
  const seed = { from: "C:\Users\Alex\Documents\GTAVI-Bench\cache\standard-hitman-v7", files: 25774, bytes: 1245349162, then: "`warm --used`" };
  const sb = L.cacheBanner(ok, g, { state: "cold", message: "m", seed }, "ask");
  assert.equal(sb.choiceText, "Use Warm shaders and run (not measured warm-up first, can take 10+ minutes). Run asks first. " +
    "Warm shaders and run first copies 25,774 files (1.25 GB) from another GTAVI-Bench cache of this port " +
    "(C:\Users\Alex\Documents\GTAVI-Bench\cache\standard-hitman-v7), then runs `warm --used` before the game.");
  assert.equal(L.seedText({ from: "D", files: 12, bytes: 3e6, then: null }), "Warm shaders and run first copies 12 files (3 MB) from another GTAVI-Bench cache of this port (D).");
});

test("cache notice shows with a usable port and an empty or invalid game folder", () => {
  const ok = L.layerView("x", det("supported"), null);
  const none = L.gameView("", null, null), bad = L.gameView("F:\g", { ok: false, message: "No game" }, null);
  for (const gv of [none, bad]) {
    for (const state of ["cold", "stale", "partial"]) {
      const b = L.cacheBanner(ok, gv, { state, message: "m" }, "ask");
      assert.ok(b, `${state} notice shown without a valid game folder`);
      assert.equal(b.ok, false);
    }
    assert.equal(L.cacheBanner(ok, gv, { state: "warm", message: "" }, "ask"), null);
  }
  assert.equal(L.cacheBanner(L.layerView("", null, null), none, { state: "cold", message: "" }, "ask"), null, "no port, no notice");
  assert.equal(L.cacheBanner(L.layerView("x", det("unsupported"), null), none, { state: "cold", message: "" }, "ask"), null);
});

test("game folder message only after it is set", () => {
  assert.equal(L.gameView("  ", { ok: false, message: "x" }, null).state, "empty");
  assert.deepEqual(L.gameView("F:\g", { ok: false, message: "No game_scarlett_master.exe in this folder." }, null),
    { state: "error", message: "No game_scarlett_master.exe in this folder." });
});

test("Run explains what is missing, never warms by itself: a cache that is not warm asks first", () => {
  const s = base();
  s.layerPath = "C:\v\victory.exe"; s.det = det("unsupported");
  assert.deepEqual(L.runDecision(s), { action: "blocked", reason: "Can't run: reason one" }, "unsupported: Run is greyed out");
  s.det = det("supported");
  assert.deepEqual(L.runDecision(s).items, ["Pick the game folder."]);
  s.gamePath = "F:\g"; s.game = { ok: false, message: "No game here." };
  assert.deepEqual(L.runDecision(s).items, ["No game here."]);
  s.game = { ok: true, message: "found" };
  assert.deepEqual(L.runDecision(s).items, ["The shader cache is still being checked."]);
  s.cache = { state: "warm", message: "" };
  assert.deepEqual(L.runDecision(s), { action: "start", warmup: "proceed" });
  assert.deepEqual(L.runDecision(s, "warm-then-measure"), { action: "start", warmup: "warm-then-measure" }, "a warm cache can still be warmed and run");
  for (const state of ["cold", "stale", "partial", "unknown"]) {
    s.cache = { state, message: "" };
    const d = L.runDecision(s);
    assert.equal(d.action, "ask", `${state}: Run asks, it never starts a warm-up`);
    assert.equal(d.title, "Shaders aren't warmed for this port");
    assert.equal(d.message, L.WARM_DIALOG.text);
    assert.deepEqual(d.buttons.map((b) => [b.label, b.value]), [["Warm shaders and run", "warm-then-measure"], ["Run anyway", "anyway"], ["Cancel", null]]);
    assert.deepEqual(L.runDecision(s, "warm-then-measure"), { action: "start", warmup: "warm-then-measure" });
    assert.deepEqual(L.runDecision(s, "anyway"), { action: "start", warmup: "anyway" }, "Run anyway measures with no warm-up");
    // the saved setting no longer decides: no auto or forced warm-up
    for (const saved of ["warm", "proceed", "ask"]) assert.equal(L.runDecision(Object.assign({}, s, { warmup: saved })).action, "ask");
  }
  s.effErr = { code: "bad-setting", message: "Frame cap must be a whole number." };
  assert.deepEqual(L.runDecision(s).items, ["Frame cap must be a whole number."]);
});

test("settings line and custom badge", () => {
  assert.deepEqual(L.settingsLine(eff(false)), { custom: false, locked: true, line: "Base preset, locked" });
  const c = { ...eff(true), kind: "custom", basedOn: { name: "series-x-default", version: "1.0.0", settingsHash: "ab" } };
  assert.deepEqual(L.settingsLine(c), { custom: true, locked: false, line: "Custom, from series-x-default 1.0.0: Upscaler mode Balanced" });
  assert.equal(L.settingsLine({ ...eff(false), kind: "custom", basedOn: c.basedOn }).line, "Custom, from series-x-default 1.0.0: same settings");
  assert.deepEqual(L.settingsLine(null), { custom: false, locked: false, line: "" });
  assert.equal(L.valueLabel("frame_cap_fps", "0"), "Uncapped");
  assert.equal(L.valueLabel("framegen", "2x"), "On (2x)");
  assert.equal(L.valueLabel("output_resolution", "2560x1440"), "2560 x 1440");
  assert.equal(L.valueLabel("upscaler", "xess"), "XeSS");
  assert.equal(L.valueLabel("upscaler_mode", "ultraquality"), "Ultra quality");
});

test("formatting", () => {
  assert.equal(L.fmt.clock(125.4), "2:05");
  assert.equal(L.fmt.clock(null), "");
  assert.equal(L.fmt.shot(1, 4, { area: "indoor", camera: "moving" }), "Shot 2 of 4 · Indoor, moving camera");
  assert.equal(L.fmt.ms(null), "–");
  const lines = L.resultLines({ shots: [{ name: "a", valid: true, frameTimeMedianMs: 10, frameTimeP95Ms: 13, frameTimeP99Ms: 17 }],
    privateCommitPeakGib: 20.5, workingSetPeakGib: 12, flags: ["X"], message: "done" });
  assert.deepEqual(lines, ["1/1 shots measured", "a: median 10.0 ms, p95 13.0 ms, p99 17.0 ms", "Peak private commit 20.50 GiB, peak working set 12.00 GiB", "Warning: X", "done"]);
  // input during a shot: a warning badge on that shot's line, never "invalid"
  const r = { shots: [{ name: "a", valid: true, flags: [] }, { name: "b", valid: true, flags: ["USER_INPUT_DURING_SHOT"] }] };
  assert.equal(L.inputShotAt(r, 0), null, "the tally line");
  assert.equal(L.inputShotAt(r, 1), null);
  assert.equal(L.inputShotAt(r, 2).name, "b");
  assert.equal(L.inputShotAt({ shots: [] }, 1), null);
  // a world not streamed in when the shot began: a STREAMING badge, a warning too
  const rs = { shots: [{ name: "a", valid: true, flags: ["STREAM_NOT_SETTLED"] }, { name: "b", valid: true, flags: ["USER_INPUT_DURING_SHOT"] }] };
  assert.equal(L.streamShotAt(rs, 0), null, "the tally line");
  assert.equal(L.streamShotAt(rs, 1).name, "a");
  assert.equal(L.streamShotAt(rs, 2), null);
  assert.equal(L.inputShotAt(rs, 1), null);
  // HUD in the picture: no badge (owner, 2026-12-04: "no HUD badge"); the idle camera never gets one either
  const h = { shots: [{ name: "a", valid: true, flags: ["HUD_VISIBLE", "USER_INPUT_DURING_SHOT"] }, { name: "b", valid: true, flags: ["IDLE_CAMERA_ACTIVE"] }] };
  assert.deepEqual(L.shotBadgesAt(h, 1).map((b) => b.label), ["input"], "no HUD badge (owner, 2026-12-04)");
  assert.deepEqual(L.shotBadgesAt(h, 2), []);
  assert.deepEqual(L.shotBadgesAt(h, 0), []);
  // a stall (LONG_STALL) gets a chip; the idle camera's not-active flag never does
  const st = { shots: [{ name: "c", valid: true, flags: ["LONG_STALL", "IDLE_CAMERA_NOT_ACTIVE"] }] };
  assert.deepEqual(L.shotBadgesAt(st, 1).map((b) => b.label), ["stall"]);
  // loading: its own block after the shots; a phase not measured says so
  const withLoading = L.resultLines({ shots: [], loadingCache: "stale", flags: [],
    loading: [{ label: "Launch to game window", seconds: 4.764, detail: "" },
              { label: "Game window to title screen shown", seconds: null, detail: "not measured: no title_detected event" }] });
  assert.deepEqual(withLoading, ["Loading (shader cache stale at launch)", "Launch to game window: 4.8 s",
    "Game window to title screen shown: not measured: no title_detected event"]);
});

const PRESETS = [
  { id: "series-x-default", version: "1.0.0", title: "Series X default", kind: "base", locked: true },
  { id: "series-s", version: "1.0.0", title: "Series S", kind: "base", locked: true },
  { id: "My-FG", version: "3", title: "Custom", kind: "custom", locked: false, basedOn: { name: "series-x-default", version: "1.0.0", settingsHash: "ab" } },
];

test("custom preset names: silent while blank, unique ignoring case, never a base name", () => {
  assert.equal(L.checkPresetName("", PRESETS), null);
  assert.equal(L.checkPresetName("   ", PRESETS), null);
  assert.equal(L.checkPresetName("fg-test", PRESETS), null);
  assert.match(L.checkPresetName("SERIES-S", PRESETS), /base preset/);
  assert.match(L.checkPresetName("my-fg", PRESETS), /already exists/);
  assert.equal(L.checkPresetName("my-fg", PRESETS, "My-FG"), null);
  assert.match(L.checkPresetName("bad name", PRESETS), /letters, digits/);
  assert.match(L.checkPresetName("-x", PRESETS), /starting with/);
  assert.match(L.checkPresetName("a".repeat(41), PRESETS), /40/);
  assert.equal(L.suggestPresetName("series-s", PRESETS), "series-s-custom");
  assert.equal(L.suggestPresetName("series-s", [...PRESETS, { id: "series-s-custom", kind: "custom" }]), "series-s-custom-2");
});

test("preset list: base presets locked and first, custom ones editable", () => {
  const g = L.presetGroups(PRESETS);
  assert.deepEqual(g.map((x) => x.kind), ["base", "custom"]);
  assert.ok(g[0].items.every((i) => i.locked));
  assert.equal(g[1].items[0].text, "My-FG (custom, from series-x-default)");
  const base = L.presetRow(PRESETS[0]);
  assert.deepEqual([base.locked, base.editable, base.actions], [true, false, ["duplicate"]]);
  assert.match(base.sub, /locked/);
  const cust = L.presetRow(PRESETS[2]);
  assert.deepEqual([cust.locked, cust.editable, cust.actions], [false, true, ["rename", "delete"]]);
  assert.equal(cust.sub, "Custom · revision 3 · from series-x-default 1.0.0");
});

test("runState: greyed out while checking and for an unsupported port; clickable otherwise", () => {
  const s = base();
  assert.deepEqual(L.runState(s), { enabled: true, loading: false, reason: null }, "nothing picked: Run stays clickable and lists what is missing");
  assert.equal(L.runDecision(s).action, "missing");
  s.layerPath = "C:/v/victory.exe"; s.layerBusy = true;
  assert.deepEqual(L.runState(s), { enabled: false, loading: true, reason: "Checking the port…" });
  assert.equal(L.runDecision(s).action, "blocked");
  s.layerBusy = false;
  assert.equal(L.runState(s).loading, true, "a set path without an answer yet is still being checked");
  s.det = det("supported"); s.settingsBusy = true;
  assert.deepEqual(L.runState(s), { enabled: false, loading: true, reason: "Loading the preset…" });
  s.settingsBusy = false;
  assert.deepEqual(L.runState(s), { enabled: true, loading: false, reason: null });
  s.det = det("partial");
  assert.equal(L.runState(s).enabled, true, "partial support can run");
  s.det = det("unsupported");
  assert.deepEqual(L.runState(s), { enabled: false, loading: false, reason: "Can't run: reason one" });
  s.det = det("unsupported", { support: { level: "unsupported", reasons: [], suggestion: null } });
  assert.deepEqual(L.runState(s), { enabled: false, loading: false, reason: "Can't run: Unsupported" }, "no reason given: the label");
  s.det = null; s.detErr = { code: "io", message: "denied" };
  assert.equal(L.runState(s).enabled, true, "a detection error keeps Run clickable (the click lists it)");
  s.layerPath = ""; s.detErr = null; s.gamePath = "F:/g";
  assert.equal(L.runState(s).enabled, true, "no port yet: clickable");
});

test("latest(): answers to superseded questions are dropped", async () => {
  const req = L.latest();
  const shown = [];
  const ask = (value, delay) => { const id = req.begin(); return new Promise((r) => setTimeout(r, delay)).then(() => { if (req.isLatest(id)) shown.push(value); }); };
  await Promise.all([ask("old (slow)", 30), ask("new (fast)", 5)]);
  assert.deepEqual(shown, ["new (fast)"]);
  const a = req.begin(), b = req.begin();
  assert.equal(req.isLatest(a), false);
  assert.equal(req.isLatest(b), true);
  const other = L.latest();
  assert.equal(other.isLatest(other.begin()), true, "each kind of question has its own ids");
});

test("startup: a saved port is not filled in, but stays in the config file until one is picked", () => {
  const saved = { layerPath: "C:/v/victory.exe", gamePath: "F:/GTAVI-Game", presetId: "series-s", overrides: {}, outputDir: "", overlay: true, video: false, advanced: { warmup: "ask" } };
  const { cfg, keptLayer } = L.startupConfig(saved);
  assert.equal(cfg.layerPath, "", "the port field starts empty");
  assert.equal(cfg.gamePath, "F:/GTAVI-Game", "the game folder is kept");
  assert.equal(cfg.presetId, "series-s", "the preset is kept");
  assert.equal(saved.layerPath, "C:/v/victory.exe", "the loaded object is not changed");
  assert.equal(L.configToSave(cfg, keptLayer).layerPath, "C:/v/victory.exe", "saving before a pick keeps the saved port for the CLI");
  cfg.layerPath = "D:/other/victory.exe";
  assert.equal(L.configToSave(cfg, keptLayer).layerPath, "D:/other/victory.exe");
  assert.equal(L.startupConfig(null).cfg.layerPath, "");
  assert.equal(L.startupConfig(undefined).keptLayer, "");
});

test("startup: \"Produce evidence screenshot\" is on by default and a saved choice is kept", () => {
  assert.equal(L.startupConfig(null).cfg.evidenceScreenshot, true, "a fresh config has it on");
  assert.equal(L.startupConfig({ overlay: true }).cfg.evidenceScreenshot, true, "an older saved config (no such key) has it on");
  assert.equal(L.startupConfig({ evidenceScreenshot: false }).cfg.evidenceScreenshot, false, "the user's off is kept");
  assert.equal(L.configToSave(L.startupConfig(null).cfg, "").evidenceScreenshot, true, "it is saved with the config");
});

// the service's shot_sets for the standard path (ShotSetInfo::of, paths/standard.shot-sets.toml)
const SHORT_SET = { id: "short", title: "Short run", label: "Short run: 4 of the 10 scenes",
  hint: "Measures only Kitchen, House yard, Busy road (streaming) and Swamp village. Its results compare only with other short runs.",
  shots: ["kitchen-dolly", "house-yard-wide", "busy-road-streaming", "swamp-village-wide"], of: 10, timelineS: 91, fullTimelineS: 256 };

test("startup: \"Short run\" is off by default and a saved choice is kept", () => {
  assert.equal(L.startupConfig(null).cfg.shortRun, false, "a fresh config has it off");
  assert.equal(L.startupConfig({ overlay: true }).cfg.shortRun, false, "an older saved config (no such key) has it off");
  assert.equal(L.startupConfig({ shortRun: true }).cfg.shortRun, true, "the user's tick is kept");
  assert.equal(L.configToSave(L.startupConfig({ shortRun: true }).cfg, "").shortRun, true, "it is saved with the config");
  assert.equal(L.configToSave(L.startupConfig(null).cfg, "").shortRun, false);
});

test("short run checkbox: says it tests 4 of the 10 scenes, names them, and that it compares only with short runs", () => {
  const v = L.shortRunView([SHORT_SET]);
  assert.equal(v.available, true);
  assert.equal(v.label, "Short run: 4 of the 10 scenes");
  assert.equal(v.hint, "Measures only Kitchen, House yard, Busy road (streaming) and Swamp village. Its results compare only with other short runs. "
    + "The scenes take 1 min 31 s instead of 4 min 16 s; loading and any warm-up come on top.");
  // no set from the service (an older path): no checkbox
  assert.equal(L.shortRunView([]).available, false);
  assert.equal(L.shortRunView(null).available, false);
  // a set without its own label still says how many of how many
  assert.equal(L.shortRunView([{ ...SHORT_SET, label: "" }]).label, "Short run: 4 of the 10 scenes");
  assert.equal(L.minSec(91), "1 min 31 s");
  assert.equal(L.minSec(45), "45 s");
  assert.equal(L.minSec(120), "2 min");
});

test("short run: the run screen's shot bars are the short set's 4 shots, in order", () => {
  const all = ["kitchen-dolly", "house-yard-wide", "busy-road-overhead", "busy-road-streaming", "flyover-m1-m10", "city-road-streaming",
    "city-centre-intersection", "city-night-aerial", "swamp-aerial", "swamp-village-wide"].map((id) => ({ id, area: "outdoor", camera: "static" }));
  assert.deepEqual(L.runShots(all, [SHORT_SET], true).map((s) => s.id), SHORT_SET.shots);
  assert.equal(L.runShots(all, [SHORT_SET], false).length, 10, "unticked: every shot");
  assert.equal(L.runShots(all, [], true).length, 10, "no short set: every shot");
});

test("short run checkbox in the launcher: unticked in the page, its label and hint say 4 of 10 and name the scenes", () => {
  const html = require("node:fs").readFileSync(require("node:path").join(__dirname, "../ui/index.html"), "utf8");
  const box = html.match(/<input id="short-run"[^>]*>/);
  assert.ok(box, "the checkbox is in the main menu");
  assert.ok(!/checked/.test(box[0]), "off by default");
  assert.match(html, /<span id="short-run-label">Short run: 4 of the 10 scenes<\/span>/);
  assert.match(html, /id="short-run-hint"[^>]*>Measures only Kitchen, House yard, Busy road \(streaming\) and Swamp village\. Its results compare only with other short runs\./);
});

test("PortWatch refusal before Run: shown under the preset, Run greyed out", () => {
  const s = base();
  const msg = "PortWatch needs a 3840x2160 desktop: the Windows desktop is 2560x1440, and this port draws at the desktop's size. GTAVI-Bench never changes Windows' display settings; to run PortWatch:\n1. In the NVIDIA Control Panel, turn on DSR.\n2. Set the display resolution to 3840x2160.\n3. Click Run.";
  s.layerPath = "C:/v/victory.exe"; s.det = det("supported"); s.gamePath = "F:/g"; s.game = { ok: true, message: "found" };
  s.eff = { ...eff(), presetId: "portwatch", runBlocker: msg };
  const pb = L.presetBlocker(s);
  assert.equal(pb.text, msg, "the full message with its steps goes under the preset");
  assert.equal(pb.short, "PortWatch needs a 3840x2160 desktop (see under the preset)");
  assert.deepEqual(L.runState(s), { enabled: false, loading: false, reason: "Can't run: PortWatch needs a 3840x2160 desktop (see under the preset)" });
  assert.equal(L.runDecision(s).action, "blocked");
  s.eff = { ...eff(), presetId: "portwatch", runBlocker: null };
  assert.equal(L.presetBlocker(s), null);
  assert.equal(L.runState(s).enabled, true);
  s.eff = { ...eff(), runBlocker: "PortWatch picks the upscaler by the graphics card's maker, and the tool could not tell which one this computer has." };
  assert.equal(L.presetBlocker(s).short, "PortWatch picks the upscaler by the graphics card's maker, and the tool could not tell which one this computer has (see under the preset)");
  s.det = det("unsupported");
  assert.equal(L.presetBlocker(s), null, "an unsupported port says its own reason");
  assert.equal(L.runState(s).reason, "Can't run: reason one");
});

test("closest PortWatch: the Not exact badge and warning by the preset, Run stays allowed", () => {
  const s = base();
  s.layerPath = "C:/v/revictory.exe"; s.det = det("supported"); s.gamePath = "F:/g"; s.game = { ok: true, message: "found" };
  const notExact = { label: "PortWatch (closest)", badge: "Not exact", title: "The settings don't exactly match PortWatch:\nFSR Quality instead of DLSS Quality (this port has no DLSS)",
    line: "FSR Quality instead of DLSS Quality (this port has no DLSS)", warning: "Not exact PortWatch: FSR Quality instead of DLSS Quality (this port has no DLSS).",
    exactHint: "set your desktop to 3840x2160 (NVIDIA DSR 2.25x, then Windows display settings), then run.", steps: "1. In the NVIDIA Control Panel ...", mismatches: [] };
  s.eff = { ...eff(), presetId: "portwatch", runBlocker: null, notExact };
  const ne = L.presetNotExact(s);
  assert.equal(ne.label, "Not exact", "plain words in the chip");
  assert.match(ne.title, /FSR Quality instead of DLSS Quality/, "the hover lists the mismatches");
  assert.equal(ne.warning, notExact.warning, "the warning goes under the preset");
  assert.match(ne.hint, /^set your desktop to 3840x2160/, "one line on running it exactly");
  assert.equal(ne.steps, notExact.steps, "the long steps are kept for the How? toggle");
  assert.doesNotMatch(ne.warning, /PORTWATCH_CLOSEST|never ranked|20\d\d-/, "no flag codes, dates or evidence");
  assert.equal(L.presetBlocker(s), null, "not a refusal");
  assert.equal(L.runState(s).enabled, true, "the run is allowed");
  assert.notEqual(L.runDecision(s).action, "blocked");
  // the results screen: the same badge from the run's result
  const r = L.notExactBadge({ status: "completed", notExact });
  assert.equal(r.label, "Not exact");
  assert.equal(r.preset, "PortWatch (closest)");
  assert.equal(r.line, "FSR Quality instead of DLSS Quality (this port has no DLSS)");
  // the exact PortWatch: no badge anywhere
  s.eff = { ...eff(), presetId: "portwatch", runBlocker: null, notExact: null };
  assert.equal(L.presetNotExact(s), null);
  assert.equal(L.notExactBadge({ status: "completed" }), null);
  assert.equal(L.notExactBadge({ status: "completed", notExact: null }), null);
  // a refusal wins over the badge, and an unusable port shows neither
  s.eff = { ...eff(), presetId: "portwatch", runBlocker: "This port can't run PortWatch even with the closest settings: x.", notExact };
  assert.equal(L.presetNotExact(s), null);
  s.eff = { ...eff(), presetId: "portwatch", runBlocker: null, notExact };
  s.det = det("unsupported");
  assert.equal(L.presetNotExact(s), null);
});

test("the shader notice has no action buttons: only informational text, the footer runs", () => {
  const fs = require("node:fs");
  const html = fs.readFileSync(require("node:path").join(__dirname, "..", "ui", "index.html"), "utf8");
  const m = html.match(/<div id="cache-banner"[\s\S]*?<div id="elevate-banner"/);
  assert.ok(m, "the notice is in the page");
  assert.equal(/<button/.test(m[0]), false, "no button inside the shader notice");
  assert.equal(L.warmButton, undefined);
  assert.equal(L.seedButton, undefined);
  const s = base();
  s.layerPath = "C:/v/victory.exe"; s.det = det("supported"); s.gamePath = "F:/g"; s.game = { ok: true, message: "found" };
  const lv = L.layerView(s.layerPath, s.det, null), gv = L.gameView(s.gamePath, s.game, null);
  const b = L.cacheBanner(lv, gv, { state: "cold", message: "" }, "ask");
  assert.equal("canSeed" in b || "canWarm" in b, false);
});

test("Port name: the detected name is the field's value; an edit for this exe wins; clearing brings the detected name back", () => {
  const sha = "AB" + "0".repeat(62), key = sha.toLowerCase();
  const id = { name: "kilo-nvidia", name_source: "folder_name", sha256: sha, git: { release: "landing13" } };
  assert.equal(L.detectedLayerName(id), "kilo-nvidia \u00b7 landing13");
  assert.equal(L.detectedLayerName({ name: "jaxe-amd", product_version: "v2026.12.03.1" }), "jaxe-amd \u00b7 v2026.12.03.1");
  assert.equal(L.detectedLayerName({ name: "darner" }), "darner", "no release: the name alone");
  assert.equal(L.detectedLayerName({ name: "landing13-build", git: { release: "landing13" } }), "landing13-build", "a release already in the name is not repeated");
  assert.equal(L.detectedLayerName(null), "");
  // autofilled as the real value, not saved
  assert.deepEqual(L.layerNameField(id, {}), { shown: true, value: "kilo-nvidia \u00b7 landing13", detected: "kilo-nvidia \u00b7 landing13", saved: false });
  // the user's name for this sha wins
  assert.deepEqual(L.layerNameField(id, { [key]: "my build" }), { shown: true, value: "my build", detected: "kilo-nvidia \u00b7 landing13", saved: true });
  // another port: its own detected name unless a name is saved for its sha
  const other = { name: "darner", sha256: "cd" + "0".repeat(62) };
  assert.equal(L.layerNameField(other, { [key]: "my build" }).value, "darner");
  assert.equal(L.layerNameField({ name: "x" }, {}).shown, false, "no sha: no field");
  // saving: an edit is kept; empty or the detected name itself forgets it
  assert.equal(L.layerNameToSave("  my build ", "kilo-nvidia \u00b7 landing13"), "my build");
  assert.equal(L.layerNameToSave("", "kilo-nvidia \u00b7 landing13"), null);
  assert.equal(L.layerNameToSave("kilo-nvidia \u00b7 landing13", "kilo-nvidia \u00b7 landing13"), null);
});

test("the hands-off card is for a Run, never for a warm-up-only job", () => {
  assert.equal(L.handsOffShown(false), true);   // Run (with or without its own warm-up pass)
  assert.equal(L.handsOffShown(true), false);   // the Warm up shaders button
});

test("the shot card's end line: the test's, or the warm-up's own, never 'Test ends in 0:00' in a warm-up", () => {
  assert.equal(L.endsLine({ endsInS: 98, warmupFraction: null }, true), "Test ends in 1:38");
  assert.equal(L.endsLine({ endsInS: 98, warmupFraction: 0.5 }, true), "Warm-up ends in about 1:38");
  assert.equal(L.endsLine({ endsInS: 0, warmupFraction: 0.99 }, true), "");
  assert.equal(L.endsLine({ endsInS: null, warmupFraction: null }, true), "");
  assert.equal(L.endsLine({ endsInS: 98, warmupFraction: null }, false), "");
  // Warm shaders and run: one overall test, warm-up included
  assert.equal(L.endsLine({ endsInS: 760, warmupFraction: null, overallFraction: 0.3 }, true), "Test ends in about 12:40");
  assert.equal(L.endsLine({ endsInS: 0, warmupFraction: null, overallFraction: 0.99 }, true), "");
});

test("Warm shaders and run is hidden while the cache is warm (owner, 2026-12-04)", () => {
  const s = base();
  s.layerPath = "C:/v/victory.exe"; s.det = det("supported"); s.gamePath = "F:/g"; s.game = { ok: true, message: "found" };
  s.cache = { state: "warm", message: "" };
  assert.equal(L.warmRunButton(s).shown, false, "warm: hidden");
  for (const state of ["cold", "stale", "partial", "unknown"]) {
    s.cache = { state, message: "" };
    assert.equal(L.warmRunButton(s).shown, true, state + ": shown");
  }
  s.cache = { state: "cold", play: { bytes: 5 }, message: "" };
  assert.equal(L.warmRunButton(s).shown, true, "play offer: shown");
  // checking (cache null): the last known state stands
  s.cache = null; s.lastCacheState = "warm";
  assert.equal(L.warmRunButton(s).shown, false, "checking after warm: still hidden");
  s.lastCacheState = "cold";
  assert.equal(L.warmRunButton(s).shown, true, "checking after cold: still shown");
  s.lastCacheState = null;
  assert.equal(L.warmRunButton(s).shown, false, "checking, nothing known yet: hidden until the first result");
});

test("Warm shaders and run: the footer button, the dialog's order, one overall bar that never jumps back", () => {
  const s = base();
  s.layerPath = "C:/v/victory.exe"; s.det = det("supported"); s.gamePath = "F:/g"; s.game = { ok: true, message: "found" };
  s.cache = { state: "cold", message: "" };
  assert.deepEqual(L.warmRunButton(s), { shown: true, enabled: true });
  s.running = true;
  assert.deepEqual(L.warmRunButton(s), { shown: true, enabled: false }, "not while a run goes");
  s.running = false; s.det = det("unsupported");
  assert.equal(L.warmRunButton(s).enabled, false);
  assert.equal(L.warmRunButton(Object.assign(base(), { layerPath: "" })).shown, false, "no port: hidden like Run's notice");
  // the dialog: Warm shaders and run first and primary, then Run anyway, then Cancel
  assert.deepEqual(L.WARM_DIALOG.buttons.map((b) => b.label), ["Warm shaders and run", "Run anyway", "Cancel"]);
  assert.equal(L.WARM_DIALOG.buttons[0].primary, true);
  assert.match(L.WARM_DIALOG.text, /^Shaders aren't warmed for this port\. The run will stutter while shaders compile, and the frame times and score will be wrong\./);
  // the bar: overall fraction wins over the warm-up's and the timeline's
  assert.deepEqual(L.runBar({ overallFraction: 0.5, warmupFraction: 0.9, phase: "warmup", progress: 0.1 }), { width: "50.0%", indeterminate: false });
  assert.deepEqual(L.runBar({ overallFraction: null, warmupFraction: 0.42, phase: "warmup" }), { width: "42.0%", indeterminate: false });
  assert.deepEqual(L.runBar({ phase: "measuring", progress: 0.25 }), { width: "25.0%", indeterminate: false });
  assert.deepEqual(L.runBar({ phase: "loading" }), { width: "", indeterminate: true });
});

// ---------------------------------------------------------------- presethang: bounded checks
test("a check's answer, failure or silence always ends: timed never hangs and never rejects", async () => {
  assert.deepEqual(await L.timed(Promise.resolve({ ok: 1 }), 50, () => ({ code: "timeout", message: "t" })), { ok: 1 });
  const never = new Promise(() => {});
  assert.deepEqual(await L.timed(never, 20, () => ({ code: "timeout", message: "late" })), { err: { code: "timeout", message: "late" } });
  const r = await L.timed(Promise.reject(new Error("boom")), 50, () => ({}));
  assert.equal(r.err.code, "error");
  assert.match(r.err.message, /boom/);
});

test("busy lines say what is being read once a check takes a while", () => {
  assert.equal(L.busyText("Loading the preset", 0.5, null), "Loading the preset…");
  assert.equal(L.busyText("Loading the preset", 12.7, { what: "reading target/release/victory.exe (21 MB)", seconds: 3 }),
    "Still loading the preset… 12 s (reading target/release/victory.exe (21 MB))");
  assert.equal(L.busyText("Checking the port", 5, null), "Still checking the port… 5 s");
  assert.ok(L.CHECK_LIMIT_S >= 30 && L.CHECK_LIMIT_S <= 180, "bounded, but long enough for a cold hard disk");
  const e = L.timeoutError("Loading the preset", 90, { what: "hashing victory.exe" });
  assert.equal(e.code, "timeout");
  assert.equal(e.message, "Loading the preset took more than 90 s (last step: hashing victory.exe). Pick it again to retry.");
});

test("the preset line: busy text, then the error or the summary", () => {
  const eff = { kind: "base", settings: [] };
  assert.deepEqual(L.presetLine({ settingsBusy: true, activity: null }, 0), { busy: true, error: false, text: "Loading the preset…" });
  const err = L.presetLine({ settingsBusy: false, eff: null, effErr: { code: "timeout", message: "Loading the preset took more than 90 s." } }, 99);
  assert.deepEqual(err, { busy: false, error: true, text: "Loading the preset took more than 90 s." }, "an error is shown, not an empty line");
  assert.deepEqual(L.presetLine({ settingsBusy: false, eff, effErr: null }, 0), { busy: false, error: false, text: "Base preset, locked" });
});

// The launcher's checkSettings pattern (app.js): request ids, a bounded call, and the busy state
// ended in `finally` by the latest request only.
function settingsChecker(callFor, limitMs) {
  const st = { settingsBusy: false, eff: null, effErr: null };
  const req = L.latest();
  async function check(answer, renderThrows) {
    const my = req.begin();
    st.settingsBusy = true;
    try {
      const r = await L.timed(callFor(answer), limitMs, () => L.timeoutError("Loading the preset", limitMs / 1000, null));
      if (!req.isLatest(my)) return;
      st.eff = r.ok || null; st.effErr = r.err || null;
      if (renderThrows) throw new Error("render failed");
    } catch (e) {
      if (req.isLatest(my)) st.effErr = { code: "error", message: String(e.message) };
    } finally {
      if (req.isLatest(my)) st.settingsBusy = false;
    }
  }
  return { st, check };
}

test("the preset's busy state clears on an answer, an error, a hung service and a superseded check", async () => {
  const delay = (ms, v) => new Promise((res) => setTimeout(() => res(v), ms));
  // a service that never answers (the 0.5.7 hang): the check ends with a time-out message
  let c = settingsChecker(() => new Promise(() => {}), 30);
  await c.check("x");
  assert.equal(c.st.settingsBusy, false);
  assert.equal(c.st.effErr.code, "timeout");
  // a failing step after the answer (a drawing error): still cleared, with the error
  c = settingsChecker((a) => Promise.resolve({ ok: a }), 1000);
  await c.check("x", true);
  assert.equal(c.st.settingsBusy, false);
  assert.match(c.st.effErr.message, /render failed/);
  // the preset changed while the first check was still running: the older answer is dropped,
  // the newer one ends the busy state
  c = settingsChecker((a) => delay(a === "old" ? 60 : 10, { ok: a }), 1000);
  const first = c.check("old"), second = c.check("new");
  await second;
  assert.equal(c.st.settingsBusy, false);
  assert.equal(c.st.eff, "new");
  await first;
  assert.equal(c.st.eff, "new", "a slow old answer never overwrites the newer one");
  assert.equal(c.st.settingsBusy, false);
});

test("play cache: a not-warm notice offers the copy (short words), Run copies first, progress while copying", () => {
  const s = base();
  s.layerPath = "C:/v/victory.exe"; s.det = det("supported"); s.gamePath = "F:/g"; s.game = { ok: true, message: "found" };
  const lv = L.layerView(s.layerPath, s.det, null), gv = L.gameView(s.gamePath, s.game, null);
  const play = { source: "C:/U/AppData/Local/victory/cache", files: 25000, bytes: 1480e6, sameBuild: true, what: "all" };
  s.cache = { state: "cold", message: "m", play };
  const b = L.cacheBanner(lv, gv, s.cache, "ask");
  assert.equal(b.message, "Shaders aren't warmed for this port yet. Run copies them from your play cache first (1480 MB, a few seconds).");
  assert.deepEqual(L.runDecision(s), { action: "seed" }, "Run copies before deciding on a warm-up");
  assert.equal(L.runDecision(Object.assign({}, s, { seedTried: true })).action, "ask", "after the copy: the usual decision (Run asks)");
  assert.deepEqual(L.runDecision(s, "anyway"), { action: "start", warmup: "anyway" }, "Run anyway measures the cache as it is, no copy");
  // another port build: said so
  const other = L.cacheBanner(lv, gv, { state: "stale", message: "m", play: Object.assign({}, play, { sameBuild: false, bytes: 12e6 }) }, "ask");
  assert.equal(other.message, "Shaders aren't warmed for this build yet. Run copies them from your play cache first (12 MB, a few seconds). Another port build made them, so this one recompiles them.");
  assert.match(L.cacheBanner(lv, gv, { state: "partial", message: "m", play }, "ask").message, /^Shaders are only partly warmed for this port. Run copies them/);
  // copying: progress in the notice, Run and the buttons greyed out
  s.seeding = { done: 740e6, total: 1480e6 };
  const c = L.cacheBanner(lv, gv, s.cache, "ask", false, s.seeding);
  assert.equal(c.message, "Copying shaders from your play cache\u2026 50 %");
  assert.equal(c.choiceText, "740 MB of 1480 MB");
  assert.equal(L.runState(s).enabled, false);
  assert.equal(L.runDecision(s).action, "blocked");
  assert.equal(L.seedingText({ done: 1480e6, total: 1480e6 }).message, "Copying shaders from your play cache\u2026 99 %", "never 100 % before it is done");
  s.seeding = null;
  // copied and warm: green, no buttons; without an offer the notice is as before
  const g = L.cacheBanner(lv, gv, { state: "warm", message: "Shaders copied from your play cache.", fromPlay: true }, "ask");
  assert.equal(g.message, "Shaders copied from your play cache");
  assert.equal(g.ok, true);
  assert.equal(L.cacheBanner(lv, gv, { state: "warm", message: "" }, "ask"), null);
  const none = L.cacheBanner(lv, gv, { state: "cold", message: "m" }, "ask");
  assert.equal(none.message, "Shaders are not warmed up for this port yet. The first run would compile them while measuring.");
  assert.equal(L.runDecision(Object.assign({}, s, { cache: { state: "cold", message: "m" } })).action, "ask");
});

test("Run with a play cache available copies first, then runs: warm goes straight to measuring, partial asks", () => {
  const s = base();
  s.layerPath = "C:/v/victory.exe"; s.det = det("supported"); s.gamePath = "F:/g"; s.game = { ok: true, message: "found" };
  s.cache = { state: "cold", message: "m", play: { bytes: 249e6, sameBuild: true, files: 1, source: "x", what: "all" } };
  assert.deepEqual(L.runDecision(s), { action: "seed" });
  // the copy gave a warm cache: no dialog
  const warm = Object.assign({}, s, { seedTried: true, cache: { state: "warm", message: "", fromPlay: true } });
  assert.deepEqual(L.runDecision(warm), { action: "start", warmup: "proceed" });
  // partial coverage: the existing cold/partial-cache dialog
  const part = Object.assign({}, s, { seedTried: true, cache: { state: "partial", message: "m" } });
  const d = L.runDecision(part);
  assert.equal(d.action, "ask");
  assert.deepEqual(d.buttons.map((x) => x.label), ["Warm shaders and run", "Run anyway", "Cancel"]);
});

test("the end of a warm-up-only job is a short card that stays: good line and Run now, or the reason", () => {
  const ok = L.warmCard({ status: "completed", message: "Shaders warmed · 563 shaders · 9 min 24 s" }, true);
  assert.equal(ok.title, "Shaders warmed · 563 shaders · 9 min 24 s");
  assert.equal(ok.phase, "Shaders warmed");
  assert.equal(ok.runNow, true);
  assert.equal(L.warmCard({ status: "completed", message: "" }, true).title, "Shaders warmed");
  const failed = L.warmCard({ status: "failed", message: "The warm-up pass failed: the world was not reached.\nmore" }, false);
  assert.equal(failed.title, "The warm-up pass failed: the world was not reached.");
  assert.equal(failed.runNow, false);
  assert.equal(failed.phase, "Stopped");
  const cancelled = L.warmCard({ status: "cancelled", message: "" }, false);
  assert.equal(cancelled.title, "The warm-up was cancelled");
  assert.equal(cancelled.phase, "Cancelled");
});

test("a warm-up job offers no results folder; a failure offers Copy error details with the reason and the folder", () => {
  const crash = "The game crashed while loading (exception 0x80000003 at victory-image-b99f876b74d4a77f.dll+0x2219650, 9 s after its window opened). This is a crash in the port or game, not in Bench. Crash log: C:\run\stdout.txt";
  assert.equal(L.warmCard({ status: "completed", message: "ok", runFolder: "C:\run" }, true).openResults, false);
  const f = L.warmCard({ status: "failed", message: crash, runFolder: "C:\run" }, false);
  assert.equal(f.openResults, false);
  assert.equal(f.copyError, true);
  assert.ok(f.errorText.includes("0x80000003") && f.errorText.includes("stdout.txt") && f.errorText.includes("Run folder: C:\run"));
  assert.equal(L.warmCard({ status: "cancelled", message: "" }, false).copyError, false);
});

test("resultNote: a clean run shows nothing above the result image; a failed run keeps one line", () => {
  assert.deepEqual(L.resultNote({ status: "completed", message: "ok" }), []);
  assert.deepEqual(L.resultNote({ status: "failed", message: "The game closed.\nmore" }), ["The game closed."]);
  assert.deepEqual(L.resultNote({ status: "failed" }), []);
  assert.deepEqual(L.resultNote({ status: "cancelled" }), ["The test was cancelled."]);
});

test("resultNote (1.0.19): every warning keeps its reason next to the result image", () => {
  const r = { status: "completed", message: "ok", flags: ["HOST_LOAD", "FRAMES_FROM_SUMMARY"],
    flagDetails: ["HOST_LOAD: whole-machine CPU median 91%", "FRAMES_FROM_SUMMARY: the port's per-frame log has no frame in these shots"] };
  assert.deepEqual(L.resultNote(r), ["Warning: HOST_LOAD: whole-machine CPU median 91%", "Warning: FRAMES_FROM_SUMMARY: the port's per-frame log has no frame in these shots"]);
  // a failed run: its reason first, then the warnings
  const failed = L.resultNote({ ...r, status: "failed", message: "The game closed." });
  assert.equal(failed[0], "The game closed.");
  assert.equal(failed.length, 3);
  // an older result without details: the codes
  assert.deepEqual(L.resultNote({ status: "completed", flags: ["HOST_LOAD"] }), ["Warning: HOST_LOAD"]);
});

test("shotLine (1.0.19): a shot without frame times is not measured, never 0.0 ms or not valid", () => {
  assert.equal(L.shotLine({ name: "a", valid: false, frameTimeMedianMs: null, frameTimeP95Ms: null, frameTimeP99Ms: null }),
    "a: not measured (no frame times in its window)");
  assert.equal(L.shotLine({ name: "a", valid: true }), "a: not measured (no frame times in its window)");
  assert.equal(L.shotLine({ name: "a", valid: true, frameTimeMedianMs: 10, frameTimeP95Ms: 13, frameTimeP99Ms: null }),
    "a: median 10.0 ms, p95 13.0 ms, p99 not measured");
  const lines = L.resultLines({ shots: [{ name: "a", valid: false, frameTimeMedianMs: null, frameTimeP95Ms: null, frameTimeP99Ms: null }] });
  assert.ok(!lines.some((l) => /0\.0 ms|not valid|invalid/i.test(l)), lines.join("\n"));
});

test("shot bars: done full with final fps, current partial and live, upcoming empty with a dash; finals survive a missed event", () => {
  const p = { phase: "measuring", shotIndex: 1, shotFps: [96.24, 71.4, null, null], shotLenS: [55, 60, 55, 70], shotProgress: 0.25 };
  const b = L.shotBars(4, p, ["A", "B", "C", "D"], null, null);
  assert.deepEqual(b.map((x) => x.state), ["done", "now", "next", "next"]);
  assert.deepEqual(b.map((x) => x.fill), [1, 0.25, 0, 0]);
  assert.deepEqual(b.map((x) => x.label), ["96.2", "71.4", "–", "–"]);
  assert.deepEqual(b.map((x) => x.len), [55, 60, 55, 70]);
  assert.match(b[0].title, /A: 96\.2 fps \(avg fps\)/);
  assert.match(b[2].title, /no average fps yet/);
  // the next event comes without the finished shot's value (missed): the last shown one is kept
  const p2 = { phase: "measuring", shotIndex: 2, shotFps: [null, 70.0, 50, null], shotLenS: [], shotProgress: null };
  const b2 = L.shotBars(4, p2, [], b, null);
  assert.deepEqual(b2.map((x) => x.label), ["96.2", "70.0", "50.0", "–"]);
  assert.equal(b2[1].fill, 1); assert.equal(b2[2].fill, 0);
  assert.equal(b2[0].len, 1, "no planned lengths: equal widths");
  // closing and a good end: everything full, finals kept; a warm-up pass (no fps) shows dashes
  assert.deepEqual(L.shotBars(4, { phase: "closing", shotIndex: null, shotFps: [] }, [], b2, null).map((x) => x.state), ["done", "done", "done", "done"]);
  assert.deepEqual(L.shotBars(4, null, [], b2, "ok").map((x) => x.label), ["96.2", "70.0", "50.0", "–"]);
  assert.deepEqual(L.shotBars(2, { phase: "warmup", shotIndex: null, shotFps: [] }, [], null, null).map((x) => x.label), ["–", "–"]);
});

test("shot bars: a value from the port's 5 s averages reads ≈, and a finished shot keeps it (and the mark) through the run", () => {
  // longroad (no per-frame log, no present capture): Warm shaders and run, the measured pass at shot 7 of 10
  const fps = [61.2, 58.04, 70, 66.6, 40.1, 55.5, 52, null, null, null];
  const approx = [true, true, true, true, true, true, true, false, false, false];
  const p = { phase: "measuring", shotIndex: 6, shotFps: fps, shotFpsApprox: approx, shotLenS: [], shotProgress: 0.4 };
  const b = L.shotBars(10, p, [], null, null);
  assert.deepEqual(b.slice(0, 7).map((x) => x.state), ["done", "done", "done", "done", "done", "done", "now"]);
  assert.deepEqual(b.map((x) => x.label), ["≈ 61.2", "≈ 58.0", "≈ 70.0", "≈ 66.6", "≈ 40.1", "≈ 55.5", "≈ 52.0", "–", "–", "–"]);
  assert.ok(b.slice(0, 6).every((x) => x.state === "done" && x.label !== "–"), "no finished shot shows a dash");
  assert.match(b[0].title, /about 61\.2 fps \(from the port's 5 s averages\)/);
  // an event that misses the finals keeps them, mark included; exact values have no mark
  const b2 = L.shotBars(10, { phase: "measuring", shotIndex: 7, shotFps: [null, 59, null, null, null, null, null, 80.25], shotFpsApprox: [false, false, false, false, false, false, false, false], shotLenS: [], shotProgress: 0.1 }, [], b, null);
  assert.equal(b2[0].label, "≈ 61.2");
  assert.equal(b2[1].label, "59.0");
  assert.equal(b2[6].label, "≈ 52.0");
  assert.equal(b2[7].label, "80.3");
  assert.deepEqual(L.shotBars(10, null, [], b2, "ok").slice(0, 8).map((x) => x.label), ["≈ 61.2", "59.0", "≈ 70.0", "≈ 66.6", "≈ 40.1", "≈ 55.5", "≈ 52.0", "80.3"]);
  // an older service without the marks: plain values
  assert.equal(L.shotBars(1, { phase: "measuring", shotIndex: 0, shotFps: [33.33] }, [], null, null)[0].label, "33.3");
});

test("the elevation button follows the service's offer, never for an unsupported port", () => {
  const withOffer = (level, elevate) => L.layerView("x", { ...det(level), support: { ...det(level).support, elevate } }, null).elevate;
  assert.equal(withOffer("partial", "needed to measure frame times for this port"), "needed to measure frame times for this port");
  assert.equal(withOffer("supported", "needed to measure frame times for this port"), "needed to measure frame times for this port");
  assert.equal(withOffer("unsupported", "needed to measure frame times for this port"), null);
  assert.equal(withOffer("partial", null), null);
  assert.equal(L.layerView("x", det("partial"), null).elevate, null, "no offer from the service: no button");
});

test("the elevated button lives in a banner under the shader notice, never in the footer", () => {
  const fs = require("node:fs");
  const html = fs.readFileSync(require("node:path").join(__dirname, "..", "ui", "index.html"), "utf8");
  const foot = html.match(/<footer class="bottom">[\s\S]*?<\/footer>/)[0];
  assert.ok(!/elevate/i.test(foot), "no elevated button or note in the footer");
  const banner = html.match(/<div id="elevate-banner"[\s\S]*?<div id="missing"/)[0];
  assert.match(banner, /hidden/, "hidden until the service's rule shows it");
  assert.match(banner, /<svg/, "shield icon");
  assert.match(banner, /id="elevate"[^>]*>Restart GTAVI-Bench as administrator/);
  assert.match(banner, /Not running as administrator: no frame-time CSV, no per-frame times/);
  assert.ok(banner.indexOf('id="elevate-note"') < banner.indexOf('id="elevate"'), "button on the right of the text");
  assert.ok(html.indexOf('id="cache-banner"') < html.indexOf('id="elevate-banner"') && html.indexOf('id="elevate-banner"') < html.indexOf('id="missing"'), "directly under the shader notice");
  const lv = L.layerView("x", { ...det("partial"), support: { ...det("partial").support, elevate: "needed to measure frame times for this port" } }, null);
  const text = "Windows only lets programs running as administrator read the game's frame presentation. Without it, this run writes no frame-time CSV (frame-time-log.csv, PresentMon format), and this port gives 5-second averages only: no per-frame times and no stutter figures.";
  assert.deepEqual(L.elevateButton(lv, ""), { shown: true, soft: false, title: "Not running as administrator: no frame-time CSV, no per-frame times", note: text });
  assert.equal(L.elevateButton(lv, "Not elevated: frame times will be 5 s averages").note, "Not elevated: frame times will be 5 s averages");
  assert.deepEqual(L.elevateButton(L.layerView("x", det("unsupported"), null), ""), { shown: false, soft: false, title: "", note: "" });
  assert.deepEqual(L.elevateButton(L.layerView("x", det("partial"), null), ""), { shown: false, soft: false, title: "", note: "" });
  // the strong banner can't be hidden, even with the preference set
  assert.equal(L.elevateButton(lv, "", true).shown, true);
  // the port section does not repeat it
  const dup = "Bench can't measure frame times for this port: Windows only lets elevated programs read present events (frame times will be 5 s averages)";
  const withDup = (elevate) => L.layerView("x", { ...det("partial"), support: { ...det("partial").support, reasons: [dup, "other"], elevate } }, null).reasons;
  assert.deepEqual(withDup("x"), ["other"]);
  assert.deepEqual(withDup(null), [dup, "other"]);
});

test("a port with its own frame log gets the soft 'more data' banner, which can be hidden", () => {
  const fs = require("node:fs");
  const html = fs.readFileSync(require("node:path").join(__dirname, "..", "ui", "index.html"), "utf8");
  const css = fs.readFileSync(require("node:path").join(__dirname, "..", "ui", "app.css"), "utf8");
  const soft = L.layerView("x", { ...det("supported"), support: { ...det("supported").support, elevate: "more-data" } }, null);
  const b = L.elevateButton(soft, "", false);
  assert.equal(b.shown, true);
  assert.equal(b.soft, true);
  assert.equal(b.title, "Not running as administrator: no frame-time CSV");
  assert.equal(b.note, "Windows only lets programs running as administrator read the game's frame presentation, so this run won't write the frame-time CSV (frame-time-log.csv, PresentMon format) or count displayed and dropped frames. Frame times still come from the port's own log. Restart as administrator to get them.");
  // the same button as the strong banner, a "Don't show again" link only for the soft one
  assert.match(html, /id="elevate-hide"[^>]*hidden>Don't show again/);
  assert.match(css, /\.elevate-banner\.soft \{[^}]*#3b82f6/, "info colours, not the warning orange");
  // hidden through advanced.hideElevateOffer
  assert.deepEqual(L.elevateButton(soft, "", true), { shown: false, soft: true, title: "", note: "" });
  // a partial port (no log) with the strong marker is never soft
  const strong = L.layerView("x", { ...det("partial"), support: { ...det("partial").support, elevate: "needed to measure frame times for this port" } }, null);
  assert.equal(L.elevateButton(strong, "", true).soft, false);
  // not shown for an unsupported port or when the service offers nothing (elevated / has rights)
  assert.equal(L.elevateButton(L.layerView("x", { ...det("unsupported"), support: { ...det("unsupported").support, elevate: "more-data" } }, null), "").shown, false);
  assert.equal(L.elevateButton(L.layerView("x", det("supported"), null), "").shown, false);
});

test("an elevated relaunch's layer, preset and game round-trip into the launcher state", () => {
  const cfg = { layerPath: "C:/Layers/longroad", presetId: "series-x", gamePath: "F:/GTAVI-Game" };
  const args = L.elevateArgs(cfg);
  assert.deepEqual(args, { layer: "C:/Layers/longroad", preset: "series-x", game: "F:/GTAVI-Game" });
  // what the elevated instance's app_info carries back (elevatedStart) fills the fields in,
  // even though the saved config's layer is normally not filled in at start
  const r = L.startupConfig({ layerPath: "", gamePath: "", presetId: "" }, { layer: args.layer, preset: args.preset, game: args.game });
  assert.equal(r.cfg.layerPath, "C:/Layers/longroad");
  assert.equal(r.cfg.presetId, "series-x");
  assert.equal(r.cfg.gamePath, "F:/GTAVI-Game");
  assert.equal(r.keptLayer, "C:/Layers/longroad");
  // a normal start still has no port filled in
  assert.equal(L.startupConfig({ layerPath: "C:/L" }, null).cfg.layerPath, "");
  assert.deepEqual(L.elevateArgs({ layerPath: "", presetId: "", gamePath: "" }), { layer: null, preset: null, game: null });
});

test("a stale cache's notice names what differs", () => {
  const ok = L.layerView("x", det("supported"), null);
  const g = L.gameView("F:\g", { ok: true, message: "found" }, null);
  const m = "Warmed with upscaler fsr, this run uses dlss: the shaders must be rebuilt by this build.";
  assert.equal(L.cacheBanner(ok, g, { state: "stale", message: m }, "ask").message, m);
  assert.match(L.cacheBanner(ok, g, { state: "stale", message: "m" }, "ask").message, /different build or with other settings/, "no detail: the general sentence");
});

test("Run now after a warm-up stays on the run screen and starts once the cache is checked again", () => {
  const s = base();
  s.layerPath = "C:\v\revictory.exe"; s.det = det("supported");
  s.gamePath = "F:\g"; s.game = { ok: true, message: "found" };
  // the bug (2026-12-04): Run now left the run screen and asked Run while the cache check it had
  // just restarted was going, so Run answered "still being checked" over a launcher
  assert.deepEqual(L.runNowPlan(s), { stay: false, reason: "checking" }, "never decided while the cache is being checked");
  s.cache = { state: "warm", message: "" };
  assert.deepEqual(L.runNowPlan(s), { stay: true, warmup: "proceed" }, "warm after the warm-up: the run starts from the run screen");
  s.cache = { state: "stale", message: "" };
  assert.deepEqual(L.runNowPlan(s), { stay: false, reason: "ask" }, "still not warm: Run never warms (owner, 2026-12-04), the launcher asks");
  s.cache = { state: "unknown", message: "" };
  assert.deepEqual(L.runNowPlan(s), { stay: false, reason: "ask" }, "a question goes back to the launcher");
});

test("a progress event brings the run screen back while a run is going", () => {
  const done = new Set(["old"]);
  assert.equal(L.progressAttaches(false, done, "new"), true, "launcher shown, run going: the run screen comes back");
  assert.equal(L.progressAttaches(true, done, "new"), false, "already on the run screen");
  assert.equal(L.progressAttaches(false, done, "old"), false, "a late event of a finished run never does");
  assert.equal(L.progressAttaches(false, done, ""), false);
});

test("shot bars: a grid of 5 per row (5 / 5 / 1 for 11 shots), full names kept", () => {
  assert.equal(L.SHOTS_PER_ROW, 5);
  assert.deepEqual(L.shotRows(11), [5, 5, 1]);
  assert.deepEqual(L.shotRows(10), [5, 5]);
  assert.deepEqual(L.shotRows(3), [3]);
  assert.deepEqual(L.shotRows(0), []);
  assert.deepEqual(L.shotCell(0), { row: 0, col: 0 });
  assert.deepEqual(L.shotCell(4), { row: 0, col: 4 });
  assert.deepEqual(L.shotCell(5), { row: 1, col: 0 });
  assert.deepEqual(L.shotCell(10), { row: 2, col: 0 });
  const names = ["Outdoor static downtown at noon", "Outdoor moving beach", "Indoor static", "D", "E", "F", "G", "H", "I", "J", "K"];
  const b = L.shotBars(11, { phase: "measuring", shotIndex: 0, shotFps: [], shotLenS: [], shotProgress: 0.1 }, names, null, null);
  assert.deepEqual(b.map((x) => [x.row, x.col]), names.map((_, i) => [Math.floor(i / 5), i % 5]));
  const perRow = [0, 1, 2].map((r) => b.filter((x) => x.row === r).length);
  assert.deepEqual(perRow, [5, 5, 1]);
  assert.equal(b[0].name, "Outdoor static downtown at noon", "the full name, never cut");
  assert.ok(b.every((x) => !/\u2026/.test(x.name)));
});

test("Copy results image is hidden unless the image file was read back", () => {
  assert.equal(L.copyImageVisible({ ok: "data:image/png;base64,AAAA" }), true);
  assert.equal(L.copyImageVisible({ err: { message: "no image: nothing was recorded in full" } }), false);
  assert.equal(L.copyImageVisible({ err: "missing file" }), false);
  assert.equal(L.copyImageVisible({ ok: "" }), false);
  assert.equal(L.copyImageVisible(null), false);
});

test("a port prefilled by the elevated relaunch runs detection, and the status leaves checking", () => {
  const { cfg } = L.startupConfig({ layerPath: "", gamePath: "", presetId: "" }, { layer: "C:/Layers/longroad", preset: "series-x", game: "F:/g" });
  assert.deepEqual(L.startupChecks(cfg), { layer: true, settings: false, game: true });
  assert.deepEqual(L.startupChecks({ layerPath: "  ", gamePath: "" }), { layer: false, settings: true, game: false });
  assert.equal(L.layerView(cfg.layerPath, null, null).state, "checking", "before detection: checking");
  assert.notEqual(L.layerView(cfg.layerPath, det("supported"), null).state, "checking", "after detection: done");
});

test("a lost first detect does not block a later one, and a stuck one times out", async () => {
  const r = L.latest();
  const first = r.begin(), second = r.begin();
  assert.equal(r.isLatest(first), false);
  assert.equal(r.isLatest(second), true);
  const out = await L.timed(new Promise(() => {}), 10, () => ({ code: "timeout", message: "late" }));
  assert.equal(out.err.code, "timeout");
});

test("a warning shows once on the run screen: the amber bullet, not also a red line", () => {
  // the 2026-12-04 16:45 PortWatch run: the closest warning in the overlay lines and the list
  const w = "Not exact PortWatch:\n- output 3840x2160 → 2560x1440 (desktop) (your desktop is 2560x1440)\nThe run is allowed and marked \"not exact\".";
  const lines = [
    { text: "TOTAL TIME LEFT: about 13:42", style: "big" },
    { text: "Progress: 12 %", style: "normal" },
    { text: `Warning: ${w}`, style: "warn" },
  ];
  const out = L.detailLines(lines, [w]);
  assert.deepEqual(out.map((l) => l.text), ["TOTAL TIME LEFT: about 13:42", "Progress: 12 %"]);
  assert.equal(out.filter((l) => l.style === "warn").length, 0);
  // a warning line not in the list stays, and so does everything without a list
  assert.equal(L.detailLines(lines, []).length, 3);
  assert.equal(L.detailLines([{ text: "Warning: other", style: "warn" }], [w]).length, 1);
  // the overlay's "(and N more …)" line goes with the list it points to
  const many = ["a", "b", "c"];
  const ml = [{ text: "Warning: a", style: "warn" }, { text: "Warning: b", style: "warn" }, { text: "(and 1 more warnings in the launcher)", style: "warn" }];
  assert.deepEqual(L.detailLines(ml, many), []);
});

test("old shader caches: biggest first, plain sizes and idle days, a note for each state", () => {
  const list = [
    { name: "standard-darner", bytes: 2.5e9, idleDays: 20.7, inUse: false },
    { name: "standard-mandy", bytes: 300e6, idleDays: 1, inUse: false },
    { name: "home-longroad", bytes: 4.2e9, idleDays: 15.2, inUse: false },
  ];
  const rows = L.oldCacheRows(list);
  assert.deepEqual(rows.map((r) => r.name), ["home-longroad", "standard-darner", "standard-mandy"]);
  assert.equal(rows[0].text, "home-longroad (4.2 GB, not used for 15 days)");
  assert.equal(rows[2].size, "300 MB");
  assert.equal(rows[2].idle, "not used for 1 day");
  assert.equal(list[0].name, "standard-darner", "the service's list is not reordered in place");
  assert.deepEqual(L.oldCacheRows(null), []);
  assert.equal(L.oldCacheNote(null, null), "Reading the cache folders…");
  assert.match(L.oldCacheNote([], null), /No shader cache/);
  assert.match(L.oldCacheNote(list, null), /^3 cache folders not used recently, 7\.0 GB in all\./);
  assert.match(L.oldCacheNote([list[1]], null), /^1 cache folder not used/);
  assert.match(L.oldCacheNote(null, { message: "denied" }), /could not be read: denied/);
});

test("the run screen ticks by itself between statuses (Elapsed, TOTAL TIME LEFT, so far)", () => {
  const lines = [
    { text: "GTAVI-Bench  STARTING", style: "header" },
    { text: "TOTAL TIME LEFT: about 13:42 - Precompiling…", style: "big" },
    { text: "Starting the game, waiting for its window: 0:19 so far (gives up at 10:00)", style: "normal" },
    { text: "Making pipelines (part 2 of 3) · 59:58 so far · about 40 min left", style: "normal" },
    { text: "The port has printed nothing new for 0:42", style: "normal" },
    { text: "Time of day: 12:00 held", style: "normal" },
  ];
  assert.deepEqual(L.tickLines(lines, 0.9), lines, "under a second nothing changes");
  assert.deepEqual(L.tickLines(lines, 5.4).map((l) => l.text), [
    "GTAVI-Bench  STARTING",
    "TOTAL TIME LEFT: about 13:37 - Precompiling…",
    "Starting the game, waiting for its window: 0:24 so far (gives up at 10:00)",
    "Making pipelines (part 2 of 3) · 1:00:03 so far · about 40 min left",
    "The port has printed nothing new for 0:47",
    "Time of day: 12:00 held",
  ]);
  assert.equal(L.tickLines(lines, 5)[1].style, "big", "the style stays");
  assert.equal(L.tickText("TOTAL TIME LEFT: 0:30", 600), "TOTAL TIME LEFT: 0:05", "held at the countdown's floor");
  assert.equal(L.tickText("TOTAL TIME LEFT: 0:03", 10), "TOTAL TIME LEFT: 0:03");
  // Elapsed counts on every second whatever the runner sends (the frozen "Elapsed 0:19")
  assert.equal(L.elapsedText(18.6, 0), "Elapsed 0:18");
  assert.equal(L.elapsedText(18.6, 1), "Elapsed 0:19");
  assert.equal(L.elapsedText(18.6, 300.2), "Elapsed 5:18");
  assert.equal(L.tickClock(3600), "1:00:00");
});

// owner, 2026-12-05: "camera not pinned? that's pretty damn dogshit why didn't it tell me before the run"
const planned = [
  { code: "PORTWATCH_CLOSEST", text: "Not exact PortWatch: output 2560x1440 instead of 3840x2160 (your desktop is 2560x1440)." },
  { code: "SETTINGS_SKIPPED", text: "This port cannot apply: the Series S profile's picture is 1920x1080. The run goes ahead without it (the port's own default)." },
  { code: "PRESS_A_YOURSELF", text: "Press A on the title screen yourself: Bench cannot press it (this port takes no key file)" },
  { code: "NO_FRAME_TIMES", text: "No per-frame times: this port logs none, and Bench needs administrator rights to time every frame itself." },
  { code: "CACHE_NOT_WARM", text: "Shaders aren't warmed for this port: they compile while the test measures." },
];
const ready = () => Object.assign(base(), { layerPath: "C:/v/victory-fps.exe", det: det("supported"), gamePath: "F:/g", game: { ok: true, message: "found" },
  cache: { state: "warm", message: "" } });

test("the run's warnings show in the launcher before Run, as soon as the port and preset are picked", () => {
  const s = ready();
  assert.deepEqual(L.beforeRunBox(s, false), { shown: false, busy: false, items: [] }, "nothing planned yet, nothing to say");
  s.planBusy = true;
  assert.deepEqual(L.beforeRunBox(s, false), { shown: true, busy: true, items: [L.PLAN_CHECKING] }, "a plain line while it is worked out");
  s.planBusy = false; s.plan = planned;
  const box = L.beforeRunBox(s, false);
  assert.equal(box.shown, true);
  // the cache (its own notice) and the closest PortWatch (under the preset) are not said twice
  assert.deepEqual(box.items, [planned[1].text, planned[2].text, planned[3].text], "in the run's order");
  assert.deepEqual(L.beforeRunBox(s, true).items, [planned[1].text, planned[2].text], "the administrator banner already says the frame times");
  for (const t of box.items) assert.doesNotMatch(t, /^[A-Z_]+$|\u2192/, "plain words, never bare codes or arrows");
  // no usable port: no box
  assert.equal(L.beforeRunBox(Object.assign({}, s, { det: det("unsupported") }), false).shown, false);
  assert.equal(L.beforeRunBox(Object.assign({}, s, { layerPath: "" }), false).shown, false);
});

test("Run waits for the run's warnings, then confirms them before starting", () => {
  const s = ready();
  s.planBusy = true;
  assert.deepEqual(L.runDecision(s), { action: "missing", items: [L.PLAN_CHECKING] }, "never started before its warnings are known");
  s.planBusy = false; s.plan = [];
  assert.deepEqual(L.runDecision(s), { action: "start", warmup: "proceed" }, "no warnings: Run starts");
  s.plan = planned;
  const d = L.runDecision(s);
  assert.equal(d.action, "ask");
  assert.equal(d.title, L.CONFIRM_TITLE);
  assert.equal(d.message, L.CONFIRM_TEXT);
  assert.deepEqual(d.items, planned.slice(0, 4).map((w) => w.text), "every warning, the closest PortWatch included, on the confirm");
  assert.deepEqual(d.buttons.map((b) => [b.label, b.value]), [["Run", "proceed"], ["Cancel", null]]);
  assert.deepEqual(L.runDecision(s, "proceed", true), { action: "start", warmup: "proceed" }, "the confirm's Run starts");
  // Warm shaders and run (the footer button) confirms too, with its own label
  const w = L.runDecision(s, "warm-then-measure");
  assert.equal(w.action, "ask");
  assert.deepEqual(w.buttons.map((b) => [b.label, b.value]), [["Warm shaders and run", "warm-then-measure"], ["Cancel", null]]);
  assert.deepEqual(L.runDecision(s, "warm-then-measure", true), { action: "start", warmup: "warm-then-measure" });
});

test("a cache that is not warm: one question, with the run's other warnings under it", () => {
  const s = Object.assign(ready(), { cache: { state: "cold", message: "" }, plan: planned });
  const d = L.runDecision(s);
  assert.equal(d.action, "ask");
  assert.equal(d.title, L.WARM_DIALOG.title);
  assert.equal(d.message, L.WARM_DIALOG.text);
  assert.deepEqual(d.items, planned.slice(0, 4).map((w) => w.text), "the cache's own warning is the question itself");
  // its answers start straight away: the warnings were on it
  assert.deepEqual(L.runDecision(s, "anyway", true), { action: "start", warmup: "anyway" });
  assert.deepEqual(L.runDecision(s, "warm-then-measure", true), { action: "start", warmup: "warm-then-measure" });
  // Run now on a warm-up's end card goes back to the launcher when there is something to confirm
  assert.deepEqual(L.runNowPlan(Object.assign({}, s, { cache: { state: "warm" } })), { stay: false, reason: "ask" });
  assert.deepEqual(L.runNowPlan(Object.assign({}, s, { cache: { state: "warm" }, plan: [] })), { stay: true, warmup: "proceed" });
});

// owner, 2026-12-05: "no, refuse such runs"
test("a camera that can't be pinned disables Run before it is pressed, with the plan's plain words", () => {
  const refusal = "Can't pin the camera for this port (no camera map for this game build), so the run can't be compared. Not started.";
  const s = Object.assign(ready(), { plan: [{ code: "CAMERA_NOT_PINNED", text: refusal, blocks: true }] });
  assert.equal(L.planBlocker(s), refusal);
  assert.deepEqual(L.runState(s), { enabled: false, loading: false, reason: refusal }, "Run greyed out, the reason by it");
  assert.deepEqual(L.runDecision(s), { action: "blocked", reason: refusal }, "a click starts nothing");
  assert.equal(L.warmRunButton(s).enabled, false, "Warm shaders and run is refused too");
  assert.equal(L.beforeRunBox(s, false).shown, false, "a refusal is not listed as a warning");
  // no usable port: the port's own state speaks, not an old plan
  assert.equal(L.planBlocker(Object.assign({}, s, { layerPath: "" })), null);
  // a plan without a refusal leaves Run alone
  assert.equal(L.runState(Object.assign({}, s, { plan: planned })).enabled, true);
});

test("short run: the pre-run warnings and the cache banner are asked for the same run (the list never contradicts the banner)", () => {
  const src = require("node:fs").readFileSync(require("node:path").join(__dirname, "../ui/app.js"), "utf8");
  for (const cmd of ["check_shader_cache", "plan_warnings"]) {
    const call = src.match(new RegExp(String.raw`callLimited\("${cmd}", \{[^}]*\}`));
    assert.ok(call, `${cmd} is called`);
    assert.match(call[0], /shortRun: !!cfg\.shortRun/, `${cmd} gets the short run`);
  }
  // ticking the box asks again (checkCache asks for the plan beside the cache)
  assert.match(src, /\$\("short-run"\)\.addEventListener\("change", async \(\) => \{[^}]*checkCache\(\)/);
  assert.match(src, /async function checkCache\(\) \{[^}]*checkPlan\(\)/);
});
