# Inspect declared dependencies, including optional and target-specific edges.
$ErrorActionPreference = 'Stop'
$manifest = Join-Path (Split-Path $PSScriptRoot -Parent) 'Cargo.toml'
$cargo = Get-Command cargo -ErrorAction SilentlyContinue
if ($cargo) { $exe = $cargo.Source } else { $exe = Join-Path $HOME '.cargo/bin/cargo.exe' }
$json = & $exe metadata --manifest-path $manifest --no-deps --locked --offline --format-version 1
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
$packages = ($json | ConvertFrom-Json).packages
$allowed = @{
    'lumaview-core' = @()
    'lumaview-media' = @()
    'lumaview-platform-win' = @()
    'lumaview-codec' = @('lumaview-core','lumaview-media')
    'lumaview-adjust' = @('lumaview-core','lumaview-codec')
    'lumaview-cache' = @('lumaview-core','lumaview-codec','lumaview-adjust')
    'lumaview-ui' = @('lumaview-core','lumaview-codec','lumaview-adjust','lumaview-cache','lumaview-platform-win','lumaview-media')
}
foreach ($package in $packages) {
    $name = $package.name
    if (-not $allowed.ContainsKey($name)) { throw "Declare dependency rules for $name" }
    foreach ($dep in $package.dependencies) {
        $target = $dep.name
        if ($target -in $packages.name -and $target -notin $allowed[$name]) {
            throw "Unexpected dependency $name -> $target"
        }
        if ($name -ne 'lumaview-ui' -and $target -match '^gpui($|[_-])|^(arboard|rfd)$') {
            throw "UI dependency outside lumaview-ui: $name -> $target"
        }
        if ($name -in @('lumaview-core','lumaview-cache','lumaview-adjust') -and $target -match '^windows($|-)') {
            throw "Windows dependency in $name -> $target"
        }
    }
    Write-Output "OK $name"
}
