param(
    [Parameter(Mandatory = $true)]
    [string]$Model
)

$ErrorActionPreference = "Stop"

if (-not $env:AIVORA_BASE_URL) { throw "Chua set AIVORA_BASE_URL" }
if (-not $env:AIVORA_API_KEY)  { throw "Chua set AIVORA_API_KEY" }

rustc --version
cargo --version

Write-Host "== cargo check =="
cargo check
if ($LASTEXITCODE -ne 0) { throw "cargo check fail, gui log cho em" }

Write-Host "== cargo run (M0 REPL) =="
Write-Host "Test trong thu muc throwaway thoi. Gate se hoi truoc write/edit/bash."
cargo run -- --model $Model
