param(
    [switch]$Offline
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

$cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
if ($cargoCmd) {
    $cargo = $cargoCmd.Source
} else {
    $cargo = Join-Path $HOME '.cargo\bin\cargo.exe'
}
if (-not (Test-Path $cargo)) {
    throw "cargo not found in PATH or $cargo"
}

$extraFlags = @('--locked')
if ($Offline) { $extraFlags += '--offline' }

Push-Location $root
try {
    Write-Host "==> [1/5] Checking crate layer boundaries..." -ForegroundColor Cyan
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'check-layers.ps1')
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "==> [2/5] Running workspace tests..." -ForegroundColor Cyan
    & $cargo test --workspace @extraFlags
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "==> [3/5] Running Clippy (-D warnings)..." -ForegroundColor Cyan
    & $cargo clippy --workspace --all-targets @extraFlags -- -D warnings
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "==> [4/5] Checking whitespace and conflict markers (git diff --check)..." -ForegroundColor Cyan
    & git diff --check
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "==> [5/5] Building Release binary..." -ForegroundColor Cyan
    & $cargo build --release @extraFlags
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "`nALL CHECKS PASSED. Release binary: target\release\lumaview.exe" -ForegroundColor Green
} finally {
    Pop-Location
}
