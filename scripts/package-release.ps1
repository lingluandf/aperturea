param(
    [switch]$SkipVerify,
    [switch]$AllowMissingInstaller
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$cargoToml = Join-Path $root 'Cargo.toml'

$tomlText = Get-Content -Path $cargoToml -Raw
$verMatch = [regex]::Match($tomlText, '(?ms)\[workspace\.package\].*?^\s*version\s*=\s*"([^"]+)"')
if (-not $verMatch.Success) {
    throw "Failed to parse [workspace.package] version from $cargoToml"
}
$version = $verMatch.Groups[1].Value
Write-Host "==> Packaging Aperturea v$version..." -ForegroundColor Cyan

if (-not $SkipVerify) {
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'verify-all.ps1')
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$exePath = Join-Path $root 'target\release\lumaview.exe'
if (-not (Test-Path $exePath)) {
    throw "Release binary not found: $exePath"
}

# Verify embedded PE ProductVersion matches Cargo.toml so -SkipVerify never packages a stale binary!
$exeVer = (Get-Item -Path $exePath).VersionInfo.ProductVersion
if (-not [string]::IsNullOrWhiteSpace($exeVer) -and -not $exeVer.StartsWith($version)) {
    throw "Release binary ProductVersion ($exeVer) does not match Cargo.toml version ($version). Rebuild release first."
}

$distDir = Join-Path $root 'target\release-dist'
if (Test-Path $distDir) {
    Remove-Item -Path $distDir -Recurse -Force
}
New-Item -ItemType Directory -Path $distDir -Force | Out-Null

# 1. Portable ZIP bundle
$portableStage = Join-Path $distDir "Aperturea-$version-Portable-x64"
New-Item -ItemType Directory -Path $portableStage -Force | Out-Null
Copy-Item -Path $exePath -Destination $portableStage
foreach ($doc in @('README.md', 'LICENSE', 'CHANGELOG.md')) {
    $docPath = Join-Path $root $doc
    if (Test-Path $docPath) {
        Copy-Item -Path $docPath -Destination $portableStage
    }
}
$portableZip = Join-Path $distDir "Aperturea-$version-Portable-x64.zip"
Compress-Archive -Path (Join-Path $portableStage '*') -DestinationPath $portableZip -Force
Remove-Item -Path $portableStage -Recurse -Force
Write-Host "Created portable bundle: $portableZip" -ForegroundColor Green

# 2. Inno Setup 6 Installer (if ISCC.exe is available)
$iscc = $null
$isccCmd = Get-Command iscc -ErrorAction SilentlyContinue
if ($isccCmd) {
    $iscc = $isccCmd.Source
} else {
    $candidates = @()
    if (-not [string]::IsNullOrWhiteSpace(${env:ProgramFiles(x86)})) {
        $candidates += Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'
    }
    if (-not [string]::IsNullOrWhiteSpace($env:ProgramFiles)) {
        $candidates += Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'
    }
    if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $candidates += Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'
    }
    foreach ($c in $candidates) {
        if (Test-Path $c) {
            $iscc = $c
            break
        }
    }
}

if ($iscc) {
    Write-Host "==> Compiling Inno Setup installer via $iscc..." -ForegroundColor Cyan
    $issPath = Join-Path $root 'installer\lumaview.iss'
    & $iscc "/DMyAppVersion=$version" $issPath
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $setupExe = Join-Path $root "target\installer\Aperturea-$version-Setup-x64.exe"
    if (-not (Test-Path $setupExe)) {
        throw "Expected installer not found: $setupExe"
    }
    Copy-Item -Path $setupExe -Destination $distDir
    Write-Host "Created installer: $(Join-Path $distDir (Split-Path -Leaf $setupExe))" -ForegroundColor Green
} else {
    if ($AllowMissingInstaller) {
        Write-Warning "Inno Setup 6 (ISCC.exe) not found; skipped installer .exe build (-AllowMissingInstaller)."
    } else {
        throw "Inno Setup 6 (ISCC.exe) not found. Install Inno Setup 6 or pass -AllowMissingInstaller to build Portable ZIP only."
    }
}

# 3. SHA256 checksums
$artifacts = Get-ChildItem -Path $distDir -File | Where-Object { $_.Extension -in @('.exe', '.zip') } | Sort-Object Name
$hashLines = foreach ($f in $artifacts) {
    $hash = (Get-FileHash -Path $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $($f.Name)"
}
$sumsPath = Join-Path $distDir 'SHA256SUMS.txt'
Set-Content -Path $sumsPath -Value $hashLines -Encoding ASCII
Write-Host "`nRelease artifacts ready in ${distDir}:" -ForegroundColor Green
Get-ChildItem -Path $distDir -File | ForEach-Object {
    Write-Host ("  - {0} ({1:N2} MB)" -f $_.Name, ($_.Length / 1MB))
}
