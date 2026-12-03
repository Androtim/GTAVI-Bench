# SPDX-License-Identifier: GPL-3.0-or-later
"""The launcher page and its view model, without any window."""
from __future__ import annotations

import shutil
import subprocess
import tempfile
from pathlib import Path

from gtavi_bench.livestatus import LiveStatus
from gtavi_bench.ui.app import WEB, selftest
from gtavi_bench.ui.api import Api


def test_page_and_view_model_headless():
    assert selftest() == []


def test_messages_wait_for_their_inputs():
    with tempfile.TemporaryDirectory() as t:
        a = Api(headless=True)
        a.state.update(layer="", game="")
        v = a.status()
        assert v["layer"] == {"state": "empty", "hint": "Pick your compat layer to start"} and v["cache"] is None
        a.state.update(game=t)
        v = a.status()
        assert v["game"]["state"] == "error" and v["cache"] is None          # no shader message without a layer
        assert "profile" not in a.get_state()                                # never a choice in the window


def test_live_status_timeline():
    s = LiveStatus()
    s.set("measuring", shots=[{"id": "a", "area": "indoor", "camera": "static"}, {"id": "b", "area": "outdoor", "camera": "moving"}],
          timeline=[{"start": 0, "end": 10, "shot": "a"}, {"start": 10, "end": 20, "shot": "b"}], t0=100.0)
    snap = s.snapshot(now=115.0)
    assert snap["shot_index"] == 1 and snap["ends_in_s"] == 5.0 and snap["progress"] == 0.75


def test_js_helpers_with_node_if_present():
    node = shutil.which("node")
    if not node:
        return
    code = ("const {fmt}=require(process.argv[1]);const a=require('assert');"
            "a.strictEqual(fmt.clock(125),'2:05');a.strictEqual(fmt.ms(16.421),'16.4 ms');"
            "a.strictEqual(fmt.shot(0,4,{area:'indoor',camera:'moving'}),'Shot 1 of 4 \u00b7 Indoor, moving camera');")
    r = subprocess.run([node, "-e", code, str(Path(WEB) / "app.js")], capture_output=True, text=True, timeout=60)
    assert r.returncode == 0, r.stderr
