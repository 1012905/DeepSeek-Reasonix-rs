# Measures the two JSONL session-load paths:
#   - bounded replay (`replay_jsonl_messages`, sink drops each message)
#   - strict full load (`load_session_messages_from_jsonl`, retains the whole history)
#
# For each path it reports wall-clock time, retained message count, payload
# bytes, and the child process peak WorkingSet64 (resident set on Windows).
# The benchmarks are `#[ignore]` tests in
# `Core/crates/state/src/sessionstore/session/load.rs`; this script builds the lib
# test binary once, then runs each benchmark in its own process so the RSS
# peak belongs to one path.
#
# Usage from the repository root:
#   pwsh Core/crates/state/scripts/measure_jsonl_load.ps1 -Lines 100000
#
# Environment:
#   RT_BENCH_LINES  transcript line count (defaults to the -Lines parameter)
#   CARGO_TARGET_DIR defaults to $env:TEMP\rt-shared-c; override if needed.

[CmdletBinding()]
param(
    [int]$Lines = 100000,
    [switch]$Release
)

$ErrorActionPreference = "Stop"
# Not a fixed ../.. walk: the script sits four levels below the kernel workspace,
# and a crate manifest sits two. Walk up to the manifest that declares
# [workspace], so moving this file or renaming a tree cannot aim cargo elsewhere.
$repoRoot = $PSScriptRoot
while ($repoRoot) {
    $manifest = Join-Path $repoRoot 'Cargo.toml'
    if ((Test-Path -LiteralPath $manifest) -and (Select-String -LiteralPath $manifest -Pattern '^\[workspace\]' -Quiet)) {
        break
    }
    $parent = Split-Path -Path $repoRoot -Parent
    if ($parent -eq $repoRoot) {
        throw "measure_jsonl_load.ps1: no [workspace] Cargo.toml found above $PSScriptRoot"
    }
    $repoRoot = $parent
}
if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path $env:TEMP "rt-shared-c"
}
$env:CARGO_INCREMENTAL = "0"
$env:RT_BENCH_LINES = "$Lines"

$profileFlag = if ($Release) { "--release" } else { "" }
Push-Location $repoRoot
try {
    cargo test -p reasonix-state --lib --no-run $profileFlag | Out-Null
} finally {
    Pop-Location
}

$depsDir = Join-Path $env:CARGO_TARGET_DIR $(if ($Release) { "release\deps" } else { "debug\deps" })
$bin = Get-ChildItem (Join-Path $depsDir "reasonix_state-*.exe") |
    Sort-Object LastWriteTime -Descending |
    Select-Object -First 1
if (-not $bin) { throw "state lib test binary not found under $depsDir" }

$benches = @(
    "sessionstore::session::load::tests::bench_jsonl_replay_bounded_holds_a_constant_resident_scratch",
    "sessionstore::session::load::tests::bench_jsonl_strict_full_load_retains_the_whole_history"
)

$outFile = Join-Path $env:TEMP "rt-bench-out.txt"
foreach ($bench in $benches) {
    $args = @("--ignored", "--exact", $bench, "--nocapture")
    $proc = Start-Process -FilePath $bin.FullName -ArgumentList $args `
        -PassThru -NoNewWindow -RedirectStandardOutput $outFile
    $peak = 0L
    while (-not $proc.HasExited) {
        $proc.Refresh()
        if ($proc.WorkingSet64 -gt $peak) { $peak = $proc.WorkingSet64 }
        Start-Sleep -Milliseconds 5
    }
    $proc.Refresh()
    if ($proc.WorkingSet64 -gt $peak) { $peak = $proc.WorkingSet64 }

    Write-Host "== $bench =="
    $out = if (Test-Path $outFile) { (Get-Content $outFile -Raw).Trim() } else { "" }
    Write-Host $out
    Write-Host ("peak_working_set_MB={0:N1}  exit_code={1}" -f ($peak / 1MB), $proc.ExitCode)
    Write-Host ""
}
