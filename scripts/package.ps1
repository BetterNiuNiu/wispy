# SPDX-License-Identifier: GPL-3.0-or-later
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$dist = Join-Path $root 'dist'
$oldFlags = $env:RUSTFLAGS
$oldEncodedFlags = $env:CARGO_ENCODED_RUSTFLAGS
$oldTarget = $env:CARGO_TARGET_DIR
Push-Location $root
try {
    $metadataText = & cargo metadata --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
    $metadata = $metadataText | ConvertFrom-Json
    $version = ($metadata.packages | Where-Object name -eq 'wispy').version
    if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'Unsupported release version' }
    $name = "wispy-$version-windows-x64"
    $bundle = [IO.Path]::GetFullPath((Join-Path $dist $name))
    if ([IO.Path]::GetDirectoryName($bundle) -ne $dist) { throw 'Bundle escaped dist' }
    # Avoid build-machine paths in the published PE files and panic strings.
    $flags = @()
    if ($oldEncodedFlags) { $flags += $oldEncodedFlags -split [char]0x1f }
    elseif ($oldFlags) { $flags += $oldFlags -split '\s+' }
    function Get-PathRemaps([string] $Source, [string] $Destination) {
        $full = [IO.Path]::GetFullPath($Source)
        foreach ($spelling in @($full, $full.Replace('\', '/'), "\\?\$full")) {
            "--remap-path-prefix=$spelling=$Destination"
        }
    }
    # Absolute virtual destinations also cover compiler-generated source directories.
    $flags += Get-PathRemaps $root '/wispy'
    if ($env:USERPROFILE) { $flags += Get-PathRemaps $env:USERPROFILE '/user' }
    $cargoHome = $env:CARGO_HOME
    if (!$cargoHome -and $env:USERPROFILE) { $cargoHome = Join-Path $env:USERPROFILE '.cargo' }
    if ($cargoHome) { $flags += Get-PathRemaps $cargoHome '/cargo' }
    $rustupHome = $env:RUSTUP_HOME
    if (!$rustupHome -and $env:USERPROFILE) { $rustupHome = Join-Path $env:USERPROFILE '.rustup' }
    if ($rustupHome) { $flags += Get-PathRemaps $rustupHome '/rustup' }
    $sysroot = & rustc --print sysroot
    if ($LASTEXITCODE -ne 0) { throw 'rustc sysroot lookup failed' }
    $flags += Get-PathRemaps $sysroot '/rust'
    # Settings is a separate workspace with its own compiler working directory.
    $flags += Get-PathRemaps (Join-Path $root 'apps/settings') '/wispy/apps/settings'
    # Cargo's plain RUSTFLAGS splits on whitespace and retains literal quotes.
    # Encoded flags preserve paths containing spaces as one compiler argument.
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
    $env:CARGO_TARGET_DIR = Join-Path $root 'target/package'
    & cargo build --locked --release --target x86_64-pc-windows-msvc -p wispy -p wispyd
    if ($LASTEXITCODE -ne 0) { throw 'Engine release build failed' }
    & cargo build --locked --release --target x86_64-pc-windows-msvc --manifest-path apps/settings/Cargo.toml
    if ($LASTEXITCODE -ne 0) { throw 'Settings release build failed' }
    New-Item -ItemType Directory -Force $dist | Out-Null
    if (Test-Path -LiteralPath $bundle) { Remove-Item -LiteralPath $bundle -Recurse -Force }
    New-Item -ItemType Directory $bundle | Out-Null
    $binaries = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc/release'
    foreach ($exe in @('wispy.exe', 'wispyd.exe', 'wispy-settings.exe')) {
        Copy-Item -LiteralPath (Join-Path $binaries $exe) -Destination $bundle
    }
    foreach ($file in @('README.md', 'LICENSE', 'skills/README.md', 'docs/cli.md', 'docs/layer-backends.md', 'docs/behaviors.md')) {
        $dest = Join-Path $bundle $file
        New-Item -ItemType Directory -Force ([IO.Path]::GetDirectoryName($dest)) | Out-Null
        Copy-Item -LiteralPath (Join-Path $root $file) -Destination $dest
    }
    # Explicit allow-list: never traverse or copy layer backend directories.
    foreach ($skill in Get-ChildItem -LiteralPath (Join-Path $root 'skills') -Directory) {
        foreach ($file in @('SKILL.md', 'prompts.md')) {
            $source = Join-Path $skill.FullName $file
            if (Test-Path -LiteralPath $source -PathType Leaf) {
                $dest = Join-Path $bundle "skills/$($skill.Name)"
                New-Item -ItemType Directory -Force $dest | Out-Null
                Copy-Item -LiteralPath $source -Destination $dest
            }
        }
    }
    $sample = Join-Path $dist "sample-$([guid]::NewGuid().ToString('N'))"
    try {
        & (Join-Path $bundle 'wispy.exe') --no-start dev sample $sample
        if ($LASTEXITCODE -ne 0) { throw 'Sample generation failed' }
        New-Item -ItemType Directory (Join-Path $bundle 'examples') | Out-Null
        & (Join-Path $bundle 'wispy.exe') --no-start pack $sample -o (Join-Path $bundle 'examples/sample.wisp')
        if ($LASTEXITCODE -ne 0) { throw 'Sample packing failed' }
    } finally {
        $sample = [IO.Path]::GetFullPath($sample)
        if ([IO.Path]::GetDirectoryName($sample) -ne $dist) { throw 'Sample escaped dist' }
        if (Test-Path -LiteralPath $sample) { Remove-Item -LiteralPath $sample -Recurse -Force }
    }
    $zip = Join-Path $dist "$name.zip"
    Compress-Archive -LiteralPath $bundle -DestinationPath $zip -Force
    Write-Output $zip
} finally {
    $env:RUSTFLAGS = $oldFlags
    $env:CARGO_ENCODED_RUSTFLAGS = $oldEncodedFlags
    $env:CARGO_TARGET_DIR = $oldTarget
    Pop-Location
}
