param(
    [string]$Wheel = $env:RIKKA_TUI_PYWEZTERM_WHEEL,
    [string]$Lab = "",
    [switch]$Verbose
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Venv = Join-Path $env:TEMP "agent-tui-e2e-venv"

if (-not $Wheel) {
    $Built = Get-ChildItem (Join-Path $Root "reference\pywezterm-main\target\wheels\pywezterm-*.whl") -File -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1
    if ($Built) {
        $Wheel = $Built.FullName
    }
}
if (-not $Wheel) {
    throw "set RIKKA_TUI_PYWEZTERM_WHEEL to the pywezterm wheel path, or pass -Wheel"
}

$Python = (Get-Command python -ErrorAction SilentlyContinue).Source
if (-not $Python) {
    throw "python is not on PATH"
}

if (-not (Test-Path (Join-Path $Venv "Scripts\python.exe"))) {
    & $Python -m venv $Venv
}
& (Join-Path $Venv "Scripts\python.exe") -m pip install --disable-pip-version-check --no-input --force-reinstall $Wheel | Out-Null

$Cargo = (Get-Command cargo -ErrorAction SilentlyContinue).Source
if (-not $Cargo) {
    $Cargo = Join-Path $HOME ".cargo\bin\cargo.exe"
}

Push-Location $Root
try {
    & $Cargo build -p tui-terminal --bin terminal-lab
    if (-not $Lab) {
        $Lab = Join-Path $Root "target\debug\terminal-lab.exe"
    }
    $RunArgs = @((Join-Path $PSScriptRoot "terminal_e2e.py"), "--lab", $Lab)
    if ($Verbose) {
        $RunArgs += "--verbose"
    }
    & (Join-Path $Venv "Scripts\python.exe") @RunArgs
    exit $LASTEXITCODE
}
finally {
    Pop-Location
}
