# Run in Windows x64 PowerShell with Rust and the Windows SDK.
# Cargo uses its locked cache. Both the installer and the packer work offline.
[CmdletBinding()]
param(
    [string]$FFmpegRoot = $env:SNIMZO_FFMPEG_ROOT,
    [switch]$Test
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$PreviousFlags = $env:CARGO_ENCODED_RUSTFLAGS
if ($FFmpegRoot) { $FFmpegRoot = (Get-Item -LiteralPath $FFmpegRoot).FullName }
Push-Location -LiteralPath $Root
try {
    if ($Root -match '(?i)(^|[\\/])0_SBX_FOLDER([\\/]|$)' -or
        $FFmpegRoot -match '(?i)(^|[\\/])0_SBX_FOLDER([\\/]|$)') { throw 'Use a trusted local checkout.' }
    $CargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
    $Mappings = @("--remap-path-prefix=$HOME=/builder",
        "--remap-path-prefix=$CargoHome=/cargo", "--remap-path-prefix=$Root=/snimzo")
    $env:CARGO_ENCODED_RUSTFLAGS = (@('-C', 'target-feature=+crt-static') + $Mappings) -join [char]31
    if ($Test) {
        cargo test --frozen --release --target-dir target -- --test-threads=1
        if ($LASTEXITCODE) { throw 'Snimzo tests failed.' }
    }
    cargo build --frozen --release --target-dir target
    if ($LASTEXITCODE) { throw 'Snimzo build failed.' }
    $App = Get-Item -LiteralPath 'target\release\snimzo.exe'
    $Version = $App.VersionInfo.FileVersion
    $ManifestVersion = Select-String -LiteralPath 'Cargo.toml' -Pattern '^version = "(\d+\.\d+\.\d+)"$'
    if ($Version -cne $ManifestVersion.Matches[0].Groups[1].Value -or
        $App.VersionInfo.ProductName -cne 'Snimzo' -or
        $App.VersionInfo.CompanyName -cne 'DD') {
        throw 'The packaged app must match the Snimzo version in Cargo.toml.'
    }

    rustc @Mappings --edition=2021 -C target-feature=+crt-static -O 'tools\pack.rs' -o 'target\pack.exe'
    if ($LASTEXITCODE) { throw 'Packer build failed.' }
    Get-FileHash -LiteralPath $App.FullName -Algorithm SHA256
    if (!$FFmpegRoot) {
        Write-Output 'Built the portable app and offline packer. Supply -FFmpegRoot to build setup.'
        return
    }
    if (!(Test-Path -LiteralPath 'dist')) {
        New-Item -ItemType Directory -Path 'dist' | Out-Null
    }
    if ((Get-Item -LiteralPath 'dist' -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Choose a local dist directory.'
    }
    $Output = Join-Path 'dist' "Snimzo-Setup-$Version-x64.exe"
    if (Test-Path -LiteralPath $Output) { throw "Move the existing $Output before building." }
    & '.\target\pack.exe' pack $App.FullName $FFmpegRoot $Output
    if ($LASTEXITCODE) { throw 'Offline installer packaging failed.' }
    & '.\target\pack.exe' verify $App.FullName $FFmpegRoot $Output
    if ($LASTEXITCODE) { throw 'Offline installer verification failed.' }
    Get-FileHash -LiteralPath $Output -Algorithm SHA256
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $PreviousFlags
    Pop-Location
}
