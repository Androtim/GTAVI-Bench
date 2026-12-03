# SPDX-License-Identifier: GPL-3.0-or-later
# Release build of dist\GTAVI-Bench.exe without build-machine paths inside it.
#   .\scripts\build-release.ps1
# Remaps the repository root, the cargo home (registry, git checkouts), the rustup toolchain and the
# user profile to neutral prefixes (--remap-path-prefix), computed from the environment at build
# time. Builds into the workspace's own target\ folder, copies the exe to dist\, prints its SHA-256
# and fails if the exe still contains the user-profile path (ASCII, either slash form, or UTF-16).
$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
$userProfile = $env:USERPROFILE
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $userProfile ".cargo" }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $userProfile ".rustup" }
$sysroot = (& rustc --print sysroot).Trim()
if ($LASTEXITCODE) { throw "rustc --print sysroot failed" }

# Longest prefixes first: rustc applies the last matching mapping, so order from general to specific.
$maps = New-Object System.Collections.Generic.List[string]
function Add-Map([string]$from, [string]$to) {
    if (-not $from) { return }
    foreach ($f in @($from, $from.Replace('\','/'))) {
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
    & cargo build --release
    if ($LASTEXITCODE) { throw "cargo build --release failed" }
} finally { Pop-Location }

$src = Join-Path $repo "target\release\GTAVI-Bench.exe"
if (-not (Test-Path $src)) { throw "built exe not found: $src (check the package's binary name)" }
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
foreach ($form in @($userProfile, $userProfile.Replace('\','/'))) {
    foreach ($enc in @([System.Text.Encoding]::UTF8, [System.Text.Encoding]::Unicode)) {
        if (Test-Contains $bytes $enc.GetBytes($form)) { $leaks += "$form ($($enc.WebName))" }
    }
}
$hash = (Get-FileHash -Algorithm SHA256 $dst).Hash.ToLower()
"{0}  GTAVI-Bench.exe  ({1} bytes)" -f $hash, $bytes.Length
if ($leaks.Count) { throw "exe still contains the user-profile path: $($leaks -join '; ')" }
Write-Host "scrub check: no user-profile path found (UTF-8 and UTF-16, both slash forms)"
