param(
    [string]$Target = (Join-Path ([System.IO.Path]::GetTempPath()) 'bad_sandbox_pid_test.txt'),
    [string]$Flag   = (Join-Path ([System.IO.Path]::GetTempPath()) 'bad_sandbox_pid_go.flag')
)

while (-not (Test-Path -LiteralPath $Flag)) {
    Start-Sleep -Milliseconds 200
}

[System.IO.File]::Delete($Target)
Start-Sleep -Seconds 2
