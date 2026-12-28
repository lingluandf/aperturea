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

Push-Location $root
try {
    Write-Host "==> [1/4] Checking crate layer boundaries..." -ForegroundColor Cyan
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'check-layers.ps1')
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "==> [2/4] Running workspace tests..." -ForegroundColor Cyan
    & $cargo test --workspace --locked
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "==> [3/4] Running Clippy (-D warnings)..." -ForegroundColor Cyan
    & $cargo clippy --workspace --all-targets --locked -- -D warnings
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "==> [4/4] Building Release binary..." -ForegroundColor Cyan
    & $cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "`nALL CHECKS PASSED. Release binary: target\release\lumaview.exe" -ForegroundColor Green
} finally {
    Pop-Location
}
