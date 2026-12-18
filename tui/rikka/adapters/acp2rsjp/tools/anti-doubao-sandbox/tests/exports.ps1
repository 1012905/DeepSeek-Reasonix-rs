param(
    [string]$Dist = (Join-Path $PSScriptRoot '..\dist'),
    [string]$Objdump
)

$ErrorActionPreference = 'Stop'

if (-not $Objdump) {
    $cmd = Get-Command objdump -ErrorAction SilentlyContinue
    if ($cmd) {
        $Objdump = $cmd.Source
    }
}
if (-not $Objdump) {
    $gcc = Get-Command gcc -ErrorAction SilentlyContinue
    if ($gcc) {
        $candidate = (& $gcc.Source -print-prog-name=objdump 2>$null |
                      Select-Object -First 1)
        if ($candidate) {
            $candidate = $candidate.Trim()
            if (Test-Path -LiteralPath $candidate) {
                $Objdump = $candidate
            }
        }
    }
}
if (-not $Objdump) {
    Write-Error "objdump not found; install MinGW-w64, add it to PATH, or pass -Objdump <path>"
}
if (-not (Test-Path -LiteralPath $Objdump)) {
    Write-Error "objdump not found at: $Objdump"
}

$expected = @{
    'anti-doubao-sandbox.dll' = @(
        'AntiDoubaoStart',
        'AntiDoubaoStartPropagate'
    )
}

$failed = $false
foreach ($name in $expected.Keys) {
    $path = Join-Path $Dist $name
    if (-not (Test-Path -LiteralPath $path)) {
        Write-Host "MISSING  $name"
        $failed = $true
        continue
    }

    $dump = & $objdump -p $path
    foreach ($entry in $expected[$name]) {
        if ($dump -match [regex]::Escape($entry)) {
            Write-Host "OK       $name  $entry"
        } else {
            Write-Host "MISSING  $name  $entry"
            $failed = $true
        }
    }
}

$injector = Join-Path $Dist 'doubao-injector.exe'
if (Test-Path -LiteralPath $injector) {
    Write-Host "OK       doubao-injector.exe"
} else {
    Write-Host "MISSING  doubao-injector.exe"
    $failed = $true
}

if ($failed) { exit 1 }
Write-Host "ALL EXPORTS OK"
