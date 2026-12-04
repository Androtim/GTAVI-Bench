# SPDX-License-Identifier: GPL-3.0-or-later
# Keep a cargo target folder under a size cap (owner, 2026-12-04: C: kept filling up with build output).
#   .\scripts\prune-target.ps1 [-TargetDir <dir>] [-CapGB 30] [-Days 2] [-DryRun]
# Default folder: $env:GTAVI_PRUNE_TARGET, else %LOCALAPPDATA%\GTAVI-bench\target-test (the shared test
# build folder). Does nothing while any cargo.exe or rustc.exe runs (a build may be writing there), and
# nothing while the folder is under the cap. Above the cap, in order, until it is under:
#   1. every incremental\ folder (rebuilt on demand; only the next build of a changed crate is slower);
#   2. older copies of test and build executables (same name, older hash), with their .pdb: every
#      worktree builds its own copy of each test exe, a few hundred MB with debug info;
#   3. build units not written for -Days days (cargo rebuilds what is missing): <profile>\build\<crate>\<hash>
#      folders (cargo 1.9x build-dir layout) and deps\, build\ and .fingerprint\ entries (older layout);
#   4. above twice the cap: the whole folder's contents (a cargo clean; the next build is a full one).
# Every removal step is logged in <TargetDir>\prune-log.txt. Windows PowerShell 5.1 and pwsh.
param(
    [string]$TargetDir = "",
    [double]$CapGB = 30,
    [double]$Days = 2,
    [switch]$DryRun
)
$ErrorActionPreference = "Stop"
if (-not $TargetDir) {
    $TargetDir = if ($env:GTAVI_PRUNE_TARGET) { $env:GTAVI_PRUNE_TARGET } else { Join-Path $env:LOCALAPPDATA "GTAVI-bench\target-test" }
}
if (-not (Test-Path -LiteralPath $TargetDir -PathType Container)) { Write-Host "prune-target: $TargetDir does not exist"; return }
$TargetDir = (Resolve-Path -LiteralPath $TargetDir).Path
# never a drive root or a folder that is not a cargo target (cargo writes CACHEDIR.TAG)
if ($TargetDir.TrimEnd('\').Length -le 3 -or -not (Test-Path -LiteralPath (Join-Path $TargetDir "CACHEDIR.TAG"))) {
    Write-Host "prune-target: $TargetDir is not a cargo target folder (no CACHEDIR.TAG); nothing done"; return
}
$busy = @(Get-Process -Name cargo, rustc -ErrorAction SilentlyContinue)
if ($busy.Count) { Write-Host "prune-target: cargo or rustc is running (pid $($busy.Id -join ', ')); nothing done"; return }

$cap = [int64]($CapGB * 1GB)
$log = Join-Path $TargetDir "prune-log.txt"
function Get-Size([string]$p) {
    $s = (Get-ChildItem -LiteralPath $p -Recurse -File -Force -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
    if ($s) { [int64]$s } else { [int64]0 }
}
function Write-Log([string]$line) {
    $stamp = Get-Date -Format "yyyy-MM-dd HH:mm:ss"
    Add-Content -LiteralPath $log -Value "$stamp $line" -Encoding UTF8
    Write-Host "prune-target: $line"
}
function Remove-Entry($item, [string]$why) {
    $bytes = if ($item.PSIsContainer) { Get-Size $item.FullName } else { [int64]$item.Length }
    if ($DryRun) { Write-Host ("would remove {0} ({1:N1} MB, {2})" -f $item.FullName, ($bytes / 1MB), $why); return $bytes }
    try {
        Remove-Item -LiteralPath $item.FullName -Recurse -Force -ErrorAction Stop
        return $bytes
    } catch { Write-Host "prune-target: $($item.FullName) not removed: $($_.Exception.Message)"; return [int64]0 }
}
# newest write time of a folder and its direct children (a build unit's out\ and fingerprint\)
function Get-Touched($dir) {
    $t = $dir.LastWriteTime
    foreach ($c in (Get-ChildItem -LiteralPath $dir.FullName -Force -ErrorAction SilentlyContinue)) { if ($c.LastWriteTime -gt $t) { $t = $c.LastWriteTime } }
    $t
}

$size = Get-Size $TargetDir
$start = $size
if ($size -le $cap) { Write-Host ("prune-target: {0} is {1:N1} GB, under the {2} GB cap; nothing done" -f $TargetDir, ($size / 1GB), $CapGB); return }
Write-Log ("{0} is {1:N1} GB, over the {2} GB cap{3}" -f $TargetDir, ($size / 1GB), $CapGB, $(if ($DryRun) { " (dry run)" } else { "" }))

# the profile folders: <target>\<profile> and <target>\<triple>\<profile> (those holding deps\ or build\)
function Test-Profile($d) { (Test-Path -LiteralPath (Join-Path $d.FullName "deps")) -or (Test-Path -LiteralPath (Join-Path $d.FullName "build")) }
$profiles = @(Get-ChildItem -LiteralPath $TargetDir -Directory -Force | ForEach-Object {
    if (Test-Profile $_) { $_ }
    else { Get-ChildItem -LiteralPath $_.FullName -Directory -Force -ErrorAction SilentlyContinue | Where-Object { Test-Profile $_ } }
})

# 1. incremental\
$freed = [int64]0
foreach ($p in $profiles) {
    $inc = Get-Item -LiteralPath (Join-Path $p.FullName "incremental") -ErrorAction SilentlyContinue
    if ($inc) { $freed += Remove-Entry $inc "incremental" }
}
if ($freed) { Write-Log ("step 1: incremental folders, {0:N1} GB" -f ($freed / 1GB)) }
$size = $start - $freed

# 2. older copies of executables (<name>-<16 hex>.exe in deps\ or build\<crate>\<hash>\out\): newest per name kept
if ($size -gt $cap) {
    $freed = [int64]0
    foreach ($p in $profiles) {
        $exes = @()
        $deps = Join-Path $p.FullName "deps"
        if (Test-Path -LiteralPath $deps) { $exes += @(Get-ChildItem -LiteralPath $deps -File -Filter "*.exe" -Force -ErrorAction SilentlyContinue) }
        $build = Join-Path $p.FullName "build"
        if (Test-Path -LiteralPath $build) {
            foreach ($unit in (Get-ChildItem -LiteralPath $build -Directory -Force -ErrorAction SilentlyContinue | ForEach-Object { Get-ChildItem -LiteralPath $_.FullName -Directory -Force -ErrorAction SilentlyContinue })) {
                $out = Join-Path $unit.FullName "out"
                if (Test-Path -LiteralPath $out) { $exes += @(Get-ChildItem -LiteralPath $out -File -Filter "*.exe" -Force -ErrorAction SilentlyContinue) }
            }
        }
        $exes = $exes | Where-Object { $_.BaseName -match '^(.+)-[0-9a-f]{16}$' }
        foreach ($g in ($exes | Group-Object { $_.BaseName -replace '-[0-9a-f]{16}$', '' })) {
            foreach ($old in ($g.Group | Sort-Object LastWriteTime -Descending | Select-Object -Skip 1)) {
                $freed += Remove-Entry $old "older copy of $($g.Name)"
                $pdb = Get-Item -LiteralPath ([System.IO.Path]::ChangeExtension($old.FullName, ".pdb")) -ErrorAction SilentlyContinue
                if ($pdb) { $freed += Remove-Entry $pdb "older copy of $($g.Name)" }
            }
        }
    }
    if ($freed) { Write-Log ("step 2: older executable copies, {0:N1} GB" -f ($freed / 1GB)) }
    $size -= $freed
}

# 3. build units not written for -Days days
if ($size -gt $cap) {
    $freed = [int64]0
    $limit = (Get-Date).AddDays(-$Days)
    foreach ($p in $profiles) {
        $build = Join-Path $p.FullName "build"
        if (Test-Path -LiteralPath $build) {
            foreach ($crate in (Get-ChildItem -LiteralPath $build -Directory -Force -ErrorAction SilentlyContinue)) {
                $units = @(Get-ChildItem -LiteralPath $crate.FullName -Directory -Force -ErrorAction SilentlyContinue)
                # the older layout's build\<crate>-<hash>\ (build-script output) is itself the unit
                if (-not $units.Count -or $crate.Name -match '-[0-9a-f]{16}$') { $units = @($crate) }
                foreach ($u in $units) { if ((Get-Touched $u) -lt $limit) { $freed += Remove-Entry $u "not written for $Days days" } }
            }
        }
        foreach ($sub in "deps", ".fingerprint") {
            $d = Join-Path $p.FullName $sub
            if (-not (Test-Path -LiteralPath $d)) { continue }
            foreach ($e in (Get-ChildItem -LiteralPath $d -Force -ErrorAction SilentlyContinue | Where-Object { $_.LastWriteTime -lt $limit })) {
                $freed += Remove-Entry $e "not written for $Days days"
            }
        }
    }
    if ($freed) { Write-Log ("step 3: build units older than {0} days, {1:N1} GB" -f $Days, ($freed / 1GB)) }
    $size -= $freed
}

# 4. far over the cap: everything (cargo clean)
if ($size -gt 2 * $cap) {
    $freed = [int64]0
    foreach ($e in (Get-ChildItem -LiteralPath $TargetDir -Force | Where-Object { $_.Name -notin "CACHEDIR.TAG", "prune-log.txt" })) {
        $freed += Remove-Entry $e "still over twice the cap"
    }
    Write-Log ("step 4: still over twice the cap, whole folder cleaned, {0:N1} GB" -f ($freed / 1GB))
    $size -= $freed
}
Write-Log ("done: {0:N1} GB -> about {1:N1} GB{2}" -f ($start / 1GB), ($size / 1GB), $(if ($size -gt $cap) { " (still over the cap)" } else { "" }))
