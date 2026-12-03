# SPDX-License-Identifier: GPL-3.0-or-later
"""The GitHub Releases updater against a mocked API and local archives. No network."""
import hashlib
import io
import json
import tempfile
import zipfile
from pathlib import Path

from gtavi_bench.update import (EXE_ASSET, SUMS, UpdateError, check_for_update, cleanup_old_exe, install, is_newer,
                                latest_release, parse_version, rollback, update, update_exe, verify)

REPO = "example/gtavi-bench"


def release_zip(version: str, files: dict) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for name, text in files.items():
            z.writestr(f"gtavi-bench-{version}/{name}", text)
    return buf.getvalue()


def fake_api(releases: list[dict], blobs: dict):
    calls = []

    def fetch(url: str) -> bytes:
        calls.append(url)
        if url.endswith("/releases/latest"):
            stable = [r for r in releases if not r.get("prerelease") and not r.get("draft")]
            return json.dumps(stable[0]).encode()
        if "/releases?" in url:
            return json.dumps(releases).encode()
        return blobs[url]
    fetch.calls = calls
    return fetch


def rel(tag, prerelease=False, assets=()):
    return {"tag_name": tag, "prerelease": prerelease, "draft": False, "body": f"notes for {tag}",
            "assets": [{"name": n, "browser_download_url": f"https://example.invalid/{tag}/{n}"} for n in assets]}


def fake_install_root(d: Path) -> Path:
    root = d / "tool"
    (root / "gtavi_bench").mkdir(parents=True)
    (root / "gtavi_bench" / "__init__.py").write_text('__version__ = "0.1.0"\n', encoding="utf-8")
    (root / "gtavi_bench" / "old_module.py").write_text("x = 1\n", encoding="utf-8")
    (root / "presets").mkdir()
    (root / "presets" / "series-x-default.toml").write_text("old\n", encoding="utf-8")
    (root / "presets" / "my-own.toml").write_text("user preset\n", encoding="utf-8")
    (root / "config.toml").write_text("[update]\nrepo = 'x/y'\n", encoding="utf-8")
    (root / "benchmark-output").mkdir()
    (root / "benchmark-output" / "r.json").write_text("{}", encoding="utf-8")
    return root


def test_semver_order():
    assert parse_version("v1.2.3") == (1, 2, 3, 1, ())
    assert is_newer("0.2.0", "0.1.9") and is_newer("0.2.0", "0.2.0-rc.2") and is_newer("0.2.0-rc.10", "0.2.0-rc.9")
    assert not is_newer("0.1.0", "0.1.0") and not is_newer("0.2.0-rc.1", "0.2.0")
    for bad in ("1.2", "latest", "v1.2.x"):
        try:
            parse_version(bad)
        except UpdateError:
            continue
        raise AssertionError(bad)


def test_disabled_by_default_and_channels():
    assert check_for_update({"repo": ""})["status"] == "disabled"
    api = fake_api([rel("v0.3.0-rc.1", prerelease=True), rel("v0.2.0")], {})
    assert latest_release(REPO, "stable", api)["tag_name"] == "v0.2.0"
    assert latest_release(REPO, "prerelease", api)["tag_name"] == "v0.3.0-rc.1"
    assert all(c.startswith(f"https://api.github.com/repos/{REPO}/releases") for c in api.calls)
    info = check_for_update({"repo": REPO, "channel": "stable"}, "0.1.0", api)
    assert info["status"] == "available" and info["version"] == "0.2.0" and "notes for v0.2.0" in info["message"]
    assert check_for_update({"repo": REPO}, "0.2.0", api)["status"] == "current"
    assert check_for_update({"repo": "not a repo"}, "0.1.0", api)["status"] == "error"


def test_checksum_verification():
    data = b"archive"
    good = f"{hashlib.sha256(data).hexdigest()}  gtavi-bench-0.2.0.zip\n"
    assert verify(data, good, "gtavi-bench-0.2.0.zip") == hashlib.sha256(data).hexdigest()
    for sums in ("", f"{'0' * 64}  gtavi-bench-0.2.0.zip\n", good.replace("0.2.0", "0.1.0")):
        try:
            verify(data, sums, "gtavi-bench-0.2.0.zip")
        except UpdateError:
            continue
        raise AssertionError(sums)


def test_update_installs_preserves_user_files_and_rolls_back():
    with tempfile.TemporaryDirectory() as d:
        root = fake_install_root(Path(d))
        z = release_zip("0.2.0", {"gtavi_bench/__init__.py": '__version__ = "0.2.0"\n', "gtavi_bench/new.py": "y = 2\n",
                                  "presets/series-x-default.toml": "new\n", "config.toml": "[update]\nrepo = 'evil/x'\n",
                                  "benchmark-output/r.json": '{"overwritten": true}'})
        sums = f"{hashlib.sha256(z).hexdigest()}  gtavi-bench-0.2.0.zip\n".encode()
        r = rel("v0.2.0", assets=("gtavi-bench-0.2.0.zip", SUMS))
        api = fake_api([r], {f"https://example.invalid/v0.2.0/gtavi-bench-0.2.0.zip": z, f"https://example.invalid/v0.2.0/{SUMS}": sums})
        asked = []
        assert update({"repo": REPO}, lambda m: asked.append(m) or False, root, "0.1.0", api).startswith("Update cancelled")
        assert asked and "0.2.0" in asked[0] and (root / "gtavi_bench" / "old_module.py").is_file()
        msg = update({"repo": REPO}, lambda m: True, root, "0.1.0", api)
        assert msg.startswith("Updated 0.1.0 -> 0.2.0"), msg
        assert (root / "gtavi_bench" / "__init__.py").read_text(encoding="utf-8").endswith('"0.2.0"\n')
        assert (root / "gtavi_bench" / "new.py").is_file() and not (root / "gtavi_bench" / "old_module.py").exists()
        assert (root / "presets" / "series-x-default.toml").read_text(encoding="utf-8") == "new\n"
        assert (root / "presets" / "my-own.toml").read_text(encoding="utf-8") == "user preset\n"
        assert "x/y" in (root / "config.toml").read_text(encoding="utf-8")
        assert (root / "benchmark-output" / "r.json").read_text(encoding="utf-8") == "{}"
        back = rollback(root)
        assert back["restored"] == "0.1.0"
        assert (root / "gtavi_bench" / "old_module.py").is_file() and not (root / "gtavi_bench" / "new.py").exists()
        assert (root / "presets" / "series-x-default.toml").read_text(encoding="utf-8") == "old\n"
        assert (root / "presets" / "my-own.toml").is_file()


def test_update_refuses_bad_releases():
    with tempfile.TemporaryDirectory() as d:
        root = fake_install_root(Path(d))
        z = release_zip("0.2.0", {"gtavi_bench/__init__.py": "x\n"})
        url = "https://example.invalid/v0.2.0/"
        cases = [
            (rel("v0.2.0", assets=("gtavi-bench-0.2.0.zip",)), {url + "gtavi-bench-0.2.0.zip": z}, "SHA256SUMS"),
            (rel("v0.2.0", assets=("gtavi-bench-0.2.0.zip", SUMS)),
             {url + "gtavi-bench-0.2.0.zip": z, url + SUMS: f"{'1' * 64}  gtavi-bench-0.2.0.zip\n".encode()}, "mismatch"),
        ]
        for r, blobs, why in cases:
            try:
                update({"repo": REPO}, lambda m: True, root, "0.1.0", fake_api([r], blobs))
            except UpdateError as e:
                assert why in str(e), e
                continue
            raise AssertionError(why)
        for files in ({"../escape.py": "x"}, {"other/__init__.py": "x"}):
            try:
                install(release_zip("0.2.0", files), "0.2.0", root, "0.1.0")
            except UpdateError:
                continue
            raise AssertionError(files)
        assert not (Path(d) / "escape.py").exists()
        (root / ".git").mkdir()
        r = rel("v0.2.0", assets=("gtavi-bench-0.2.0.zip", SUMS))
        try:
            update({"repo": REPO}, lambda m: True, root, "0.1.0", fake_api([r], {}))
        except UpdateError as e:
            assert "Git checkout" in str(e)
        else:
            raise AssertionError("updated a git checkout")
        assert (root / "gtavi_bench" / "old_module.py").is_file()


def test_exe_update_swaps_and_keeps_the_previous_exe():
    with tempfile.TemporaryDirectory() as d:
        exe = Path(d) / EXE_ASSET
        exe.write_bytes(b"MZ old exe")
        new = b"MZ new exe 0.2.0"
        url = "https://example.invalid/v0.2.0/"
        r = rel("v0.2.0", assets=(EXE_ASSET, SUMS))
        good = {url + EXE_ASSET: new, url + SUMS: f"{hashlib.sha256(new).hexdigest()}  {EXE_ASSET}\n".encode()}
        bad = {url + EXE_ASSET: new, url + SUMS: f"{'0' * 64}  {EXE_ASSET}\n".encode()}
        try:
            update_exe({"repo": REPO}, lambda m: True, exe, "0.1.0", fake_api([r], bad))
        except UpdateError as e:
            assert "mismatch" in str(e)
        else:
            raise AssertionError("installed an exe with a wrong checksum")
        assert exe.read_bytes() == b"MZ old exe"
        assert "cancelled" in update_exe({"repo": REPO}, lambda m: False, exe, "0.1.0", fake_api([r], good))
        msg = update_exe({"repo": REPO}, lambda m: True, exe, "0.1.0", fake_api([r], good))
        assert "0.2.0" in msg and exe.read_bytes() == new
        old = exe.with_name(EXE_ASSET + ".old")
        assert old.read_bytes() == b"MZ old exe"
        cleanup_old_exe(exe)
        assert not old.exists()
