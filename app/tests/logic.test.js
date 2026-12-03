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
  assert.deepEqual(L.layerView(s.layerPath, null, null), { state: "empty", hint: "Pick your compat layer to start" });
  assert.deepEqual(L.gameView("", null, null), { state: "empty" });
  assert.equal(L.cacheBanner(L.layerView("", null, null), L.gameView("", null, null), { state: "cold" }, "ask"), null);
  assert.deepEqual(L.runDecision(s).items, ["Pick your compat layer.", "Pick the game folder."]);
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

test("no cache banner until a usable layer, a valid game folder and a finished check", () => {
  const ok = L.layerView("x", det("supported"), null);
  const bad = L.layerView("x", det("unsupported"), null);
  const g = L.gameView("F:\g", { ok: true, message: "found" }, null);
  const gBad = L.gameView("F:\g", { ok: false, message: "No game" }, null);
  assert.equal(L.shouldCheckCache(ok, L.gameView("", null, null)), false);
  assert.equal(L.shouldCheckCache(bad, g), false);
  assert.equal(L.shouldCheckCache(ok, gBad), false);
  assert.equal(L.shouldCheckCache(ok, g), true);
  assert.equal(L.cacheBanner(ok, g, null, "ask"), null, "check not run yet");
  assert.equal(L.cacheBanner(ok, g, { state: "warm", message: "" }, "ask"), null);
  for (const state of ["cold", "stale", "unknown"]) {
    const b = L.cacheBanner(ok, g, { state, message: "m" }, "ask");
    assert.equal(b.state, state);
    assert.match(b.choiceText, /asked/);
  }
  assert.ok(L.cacheBanner(L.layerView("x", det("partial"), null), g, { state: "cold", message: "" }, "warm"));
});

test("game folder message only after it is set", () => {
  assert.equal(L.gameView("  ", { ok: false, message: "x" }, null).state, "empty");
  assert.deepEqual(L.gameView("F:\g", { ok: false, message: "No game_scarlett_master.exe in this folder." }, null),
    { state: "error", message: "No game_scarlett_master.exe in this folder." });
});

test("Run explains what is missing, asks about warm-up, then starts", () => {
  const s = base();
  s.layerPath = "C:\v\victory.exe"; s.det = det("unsupported");
  assert.deepEqual(L.runDecision(s).items, ["The compat layer can't be used: reason one", "Pick the game folder."]);
  s.det = det("supported"); s.gamePath = "F:\g"; s.game = { ok: false, message: "No game here." };
  assert.deepEqual(L.runDecision(s).items, ["No game here."]);
  s.game = { ok: true, message: "found" };
  assert.deepEqual(L.runDecision(s).items, ["The shader cache is still being checked."]);
  s.cache = { state: "warm", message: "" };
  assert.deepEqual(L.runDecision(s), { action: "start", warmup: "proceed" });
  s.cache = { state: "cold", message: "" };
  assert.equal(L.runDecision(s).action, "ask");
  assert.deepEqual(L.runDecision(s, "warm"), { action: "start", warmup: "warm" });
  s.warmup = "proceed";
  assert.deepEqual(L.runDecision(s), { action: "start", warmup: "proceed" });
  s.effErr = { code: "bad-setting", message: "Frame cap must be a whole number." };
  assert.deepEqual(L.runDecision(s).items, ["Frame cap must be a whole number."]);
});

test("settings line and custom badge", () => {
  assert.deepEqual(L.settingsLine(eff(false)), { custom: false, line: "Preset settings" });
  assert.deepEqual(L.settingsLine(eff(true)), { custom: true, line: "Custom: Upscaler mode Balanced" });
  assert.equal(L.valueLabel("frame_cap_fps", "0"), "Uncapped");
  assert.equal(L.valueLabel("frame_generation", "2x"), "On (2x)");
  assert.equal(L.valueLabel("output_resolution", "2560x1440"), "2560 x 1440");
});

test("formatting", () => {
  assert.equal(L.fmt.clock(125.4), "2:05");
  assert.equal(L.fmt.clock(null), "");
  assert.equal(L.fmt.shot(1, 4, { area: "indoor", camera: "moving" }), "Shot 2 of 4 · Indoor, moving camera");
  assert.equal(L.fmt.ms(null), "–");
  const lines = L.resultLines({ shots: [{ name: "a", valid: true, frameTimeMedianMs: 10, frameTimeP95Ms: 13, frameTimeP99Ms: 17 }],
    privateCommitPeakGib: 20.5, workingSetPeakGib: 12, flags: ["X"], message: "done" });
  assert.deepEqual(lines, ["1/1 shots valid", "a: median 10.0 ms, p95 13.0 ms, p99 17.0 ms", "Peak private commit 20.50 GiB, peak working set 12.00 GiB", "Flags: X", "done"]);
});
