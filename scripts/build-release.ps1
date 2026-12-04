# SPDX-License-Identifier: GPL-3.0-or-later
# Release build of dist\GTAVI-Bench.exe without build-machine paths inside it.
#   .\scripts\build-release.ps1 [-Jobs 4]
# Runs the same way on a developer machine and on a GitHub Actions windows runner (pwsh or
# Windows PowerShell 5.1).
# Remaps the repository root, the cargo home (registry, git checkouts), the rustup toolchain and the
# user profile to neutral prefixes (--remap-path-prefix), computed from the environment at build
# time. Builds into cargo's own target directory (CARGO_TARGET_DIR or .cargo config when set, else
# the workspace's target\ folder, as `cargo metadata` reports it), deletes the old exe there first and
# refuses an exe older than the build start, copies the exe to dist\, prints its SHA-256
# and fails if the exe still contains one of those build-machine paths (ASCII or UTF-16, either
# slash form, either letter case: Windows paths ignore case). It also writes dist\SHA256SUMS
# ("<sha256>  <name>", LF line ends: the format the exe's self-update reads) and checks that the
# exe reports the version in Cargo.toml. Builds with --locked, so Cargo.lock must be current.
param([int]$Jobs = 0)
$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
$userProfile = $env:USERPROFILE
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $userProfile ".cargo" }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $userProfile ".rustup" }
$sysroot = (& rustc --print sysroot).Trim()
if ($LASTEXITCODE) { throw "rustc --print sysroot failed" }

# Longest prefixes last: rustc applies the last matching mapping, so order from general to specific.
$maps = New-Object System.Collections.Generic.List[string]
function Add-Map([string]$from, [string]$to) {
    if (-not $from) { return }
    foreach ($f in @($from, $from.Replace('\', '/'))) {
        $maps.Add("--remap-path-prefix=$f=$to")
    }
}
Add-Map $userProfile "/user"
Add-Map $rustupHome "/rustup"
Add-Map $sysroot "/rustc"
Add-Map $cargoHome "/cargo"
Add-Map $repo "/src"

# Flags join with the unit separator in CARGO_ENCODED_RUSTFLAGS (safe for paths with spaces).
$existing = @()
if ($env:CARGO_ENCODED_RUSTFLAGS) { $existing = $env:CARGO_ENCODED_RUSTFLAGS -split [char]0x1f }
elseif ($env:RUSTFLAGS) { $existing = $env:RUSTFLAGS -split ' ' | Where-Object { $_ } }
$env:CARGO_ENCODED_RUSTFLAGS = (($existing + $maps) -join [char]0x1f)
Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue

Push-Location $repo
try {
    # The exe comes from the target directory cargo actually builds into, never from a guessed
    # <repo>\target: with CARGO_TARGET_DIR set, <repo>\target\release can hold a stale exe.
    $meta = & cargo metadata --format-version 1 --no-deps
    if ($LASTEXITCODE) { throw "cargo metadata failed" }
    $targetDir = ($meta | Out-String | ConvertFrom-Json).target_directory
    if (-not $targetDir) { throw "cargo metadata gave no target_directory" }
    $src = Join-Path $targetDir "release\GTAVI-Bench.exe"
    Write-Host "target directory: $targetDir"
    # Remove the old exe first so cargo must link a new one, and remember when the build started.
    if (Test-Path -LiteralPath $src) { Remove-Item -Force -LiteralPath $src }
    $buildStart = (Get-Date).ToUniversalTime()
    $cargoArgs = @("build", "--release", "--locked", "-p", "gtavi-bench-app")
    if ($Jobs -gt 0) { $cargoArgs += @("-j", "$Jobs") }
    & cargo @cargoArgs
    if ($LASTEXITCODE) { throw "cargo build --release failed" }
} finally { Pop-Location }

if (-not (Test-Path -LiteralPath $src)) { throw "built exe not found: $src (check the package's binary name)" }
$written = (Get-Item -LiteralPath $src).LastWriteTimeUtc
if ($written -lt $buildStart) {
    throw "STALE EXE: $src was written at $($written.ToString('o')), before this build started at $($buildStart.ToString('o')); refusing to copy it"
}
$dist = Join-Path $repo "dist"
New-Item -ItemType Directory -Force $dist | Out-Null
$dst = Join-Path $dist "GTAVI-Bench.exe"
Copy-Item -Force $src $dst

$bytes = [System.IO.File]::ReadAllBytes($dst)
function Test-Contains([byte[]]$hay, [byte[]]$needle) {
    $first = $needle[0]; $n = $needle.Length; $limit = $hay.Length - $n
    $i = [Array]::IndexOf($hay, $first, 0)
    while ($i -ge 0 -and $i -le $limit) {
        $k = 1
        while ($k -lt $n -and $hay[$i + $k] -eq $needle[$k]) { $k++ }
        if ($k -eq $n) { return $true }
        if ($i + 1 -gt $limit) { break }
        $i = [Array]::IndexOf($hay, $first, $i + 1)
    }
    return $false
}
$leaks = @()
$checked = New-Object System.Collections.Generic.List[string]
foreach ($base in @($userProfile, $cargoHome, $rustupHome, $repo)) {
    if (-not $base -or $base.Length -lt 8) { continue }
    $lower = $base.ToLowerInvariant()
    foreach ($form in @($base, $base.Replace('\', '/'), $lower, $lower.Replace('\', '/'))) {
        if ($checked.Contains($form)) { continue }
        $checked.Add($form)
        foreach ($enc in @([System.Text.Encoding]::UTF8, [System.Text.Encoding]::Unicode)) {
            if (Test-Contains $bytes $enc.GetBytes($form)) { $leaks += "$form ($($enc.WebName))" }
        }
    }
}
$hash = (Get-FileHash -Algorithm SHA256 $dst).Hash.ToLower()
"{0}  GTAVI-Bench.exe  ({1} bytes)" -f $hash, $bytes.Length
if ($leaks.Count) { throw "exe still contains a build-machine path: $($leaks -join '; ')" }
Write-Host "scrub check: no user-profile, cargo, rustup or repository path found (UTF-8 and UTF-16, both slash forms, either case)"

# SHA256SUMS in the self-update's format; LF only, no byte-order mark.
$sums = Join-Path $dist "SHA256SUMS"
[System.IO.File]::WriteAllText($sums, "$hash  GTAVI-Bench.exe`n", (New-Object System.Text.UTF8Encoding($false)))

# The exe must report the version in Cargo.toml (the single source of truth). It is a windowed
# program, so its output is asked for through a file.
$manifest = Get-Content -Raw (Join-Path $repo "Cargo.toml")
if ($manifest -notmatch '(?ms)\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') { throw "no workspace version in Cargo.toml" }
$want = $Matches[1]
$probe = Join-Path ([System.IO.Path]::GetTempPath()) ("gtavi-bench-version-" + [guid]::NewGuid().ToString("N") + ".txt")
try {
    $p = Start-Process -FilePath $dst -ArgumentList "--version" -Wait -NoNewWindow -PassThru -RedirectStandardOutput $probe
    $said = Get-Content -Raw $probe
    if ($p.ExitCode -ne 0 -or $said -notmatch [regex]::Escape($want)) { throw "the exe does not report version ${want}: $said" }
    Write-Host "version check: $($said.Trim())"
} finally { Remove-Item -Force $probe -ErrorAction SilentlyContinue }
Write-Host "wrote $dst and $sums"

# Every release build ends by pruning the shared test build folder (and the folder it built into)
# down to their cap (scripts\prune-target.ps1; nothing is done while cargo runs or under the cap).
$prune = Join-Path $PSScriptRoot "prune-target.ps1"
$targets = @((Join-Path $env:LOCALAPPDATA "GTAVI-bench\target-test"), $targetDir) |
    Where-Object { $_ -and (Test-Path -LiteralPath $_) } | ForEach-Object { (Resolve-Path -LiteralPath $_).Path } | Select-Object -Unique
foreach ($t in $targets) {
    try { & $prune -TargetDir $t } catch { Write-Host "prune-target failed for ${t}: $($_.Exception.Message)" }
}
