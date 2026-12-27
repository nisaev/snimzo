# Run in a Windows x64 Developer PowerShell with Rust and the SDK on PATH.
# This build is offline. The resulting installer can fetch FFmpeg on request.
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$Test
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$PreviousVersion = $env:SNIMZO_VERSION
$PreviousExe = $env:SNIMZO_EXE
$PreviousHash = $env:SNIMZO_SHA256
$PreviousFlags = $env:CARGO_ENCODED_RUSTFLAGS
Push-Location -LiteralPath $Root
try {
    if ($Root -match '(?i)(^|[\\/])0_SBX_FOLDER([\\/]|$)') { throw 'Use a trusted local checkout.' }
    $CargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
    $Mappings = @("--remap-path-prefix=$HOME=/builder",
        "--remap-path-prefix=$CargoHome=/cargo", "--remap-path-prefix=$Root=/snimzo")
    if (!$SkipBuild) {
        $env:CARGO_ENCODED_RUSTFLAGS = (@('-C', 'target-feature=+crt-static') + $Mappings) -join [char]31
        cargo build --frozen --release --target-dir target
        if ($LASTEXITCODE -ne 0) { throw 'Snimzo build failed.' }
    }
    $App = Get-Item -LiteralPath 'target\release\snimzo.exe'
    $Version = $App.VersionInfo.FileVersion
    $ManifestVersion = Select-String -LiteralPath 'Cargo.toml' -Pattern '^version = "(\d+\.\d+\.\d+)"$'
    if ($Version -cne $ManifestVersion.Matches[0].Groups[1].Value -or
        $App.VersionInfo.ProductName -cne 'Snimzo' -or
        $App.VersionInfo.CompanyName -cne 'DD') {
        throw 'The packaged app must match the Snimzo version in Cargo.toml.'
    }

    # Cargo's build layout depends on its version. Match by icon and manifest
    # instead of relying on a particular hash in a generated directory name.
    $IconHash = (Get-FileHash -LiteralPath 'assets\snimzo.ico' -Algorithm SHA256).Hash
    $Resources = @(Get-ChildItem -LiteralPath 'target\release\build' -File -Recurse -Filter 'snimzo.res' |
        Where-Object {
            $Icon = Join-Path $_.DirectoryName 'snimzo.ico'
            $Manifest = Join-Path $_.DirectoryName 'snimzo.manifest'
            $_.FullName -match '[\\/]build[\\/]snimzo[-\\/]' -and
            (Test-Path -LiteralPath $Icon -PathType Leaf) -and
            (Test-Path -LiteralPath $Manifest -PathType Leaf) -and
            (Get-FileHash -LiteralPath $Icon -Algorithm SHA256).Hash -ceq $IconHash -and
            (Get-Content -LiteralPath $Manifest -Raw).Contains("version=""$Version.0""")
        } | Sort-Object -Property LastWriteTimeUtc -Descending)
    if (!$Resources.Count) { throw 'Build Snimzo with the Windows SDK to generate the installer resources.' }

    $env:SNIMZO_EXE = $App.FullName
    $env:SNIMZO_VERSION = $Version
    $env:SNIMZO_SHA256 = (Get-FileHash -LiteralPath $App.FullName -Algorithm SHA256).Hash
    $Flags = $Mappings + @('--edition=2021', '-C', 'target-feature=+crt-static',
        '-C', 'link-arg=/MANIFEST:NO', '-C', "link-arg=$($Resources[0].FullName)")
    if ($Test) {
        rustc @Flags --test 'tools\setup.rs' -o 'target\setup-tests.exe'
        if ($LASTEXITCODE -ne 0) { throw 'Setup test compilation failed.' }
        & '.\target\setup-tests.exe' --test-threads=1
        if ($LASTEXITCODE -ne 0) { throw 'Setup tests failed.' }
    }
    $Name = "Snimzo-Setup-$Version-x64.exe"
    $Output = Join-Path 'dist' $Name
    if (!(Test-Path -LiteralPath 'dist')) {
        New-Item -ItemType Directory -Path 'dist' | Out-Null
    }
    if ((Get-Item -LiteralPath 'dist' -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Choose a local dist directory.'
    }
    if (Test-Path -LiteralPath $Output) { throw "Move the existing $Output before building." }
    rustc @Flags -C opt-level=s -C panic=abort -C strip=symbols -C lto=thin 'tools\setup.rs' -o $Output
    if ($LASTEXITCODE -ne 0) { throw 'Setup build failed.' }
    Get-FileHash -LiteralPath $Output -Algorithm SHA256
} finally {
    $env:SNIMZO_VERSION = $PreviousVersion
    $env:SNIMZO_EXE = $PreviousExe
    $env:SNIMZO_SHA256 = $PreviousHash
    $env:CARGO_ENCODED_RUSTFLAGS = $PreviousFlags
    Pop-Location
}
