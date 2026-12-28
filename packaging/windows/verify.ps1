# Run on an isolated Windows GitHub runner. Neither setup nor the app is installed.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$FFmpegRoot
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$Encoder = (Get-Item -LiteralPath $FFmpegRoot).FullName
if ($env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_OS -cne 'Windows' -or !$env:RUNNER_TEMP) {
    throw 'Run this integration check in the Windows workflow.'
}
Push-Location -LiteralPath $Root
$PreviousFlags = $env:CARGO_ENCODED_RUSTFLAGS
try {
    $Temp = Join-Path $env:RUNNER_TEMP ("snimzo-check-" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $Temp | Out-Null
    $App = Get-Item -LiteralPath 'target\release\snimzo.exe'
    $Version = $App.VersionInfo.FileVersion
    $Setup = Get-Item -LiteralPath "dist\Snimzo-Setup-$Version-x64.exe"
    if ($Setup.VersionInfo.FileVersion -cne $Version) { throw 'Incorrect setup image version' }

    # Exercise extraction and repacking without launching the installer.
    $Extracted = Join-Path $Temp 'verified'
    & '.\target\pack.exe' export-encoder $Setup.FullName $Extracted
    & '.\target\pack.exe' verify $App.FullName $Extracted $Setup.FullName
    foreach ($asset in 'bin\ffmpeg.exe','README.txt','LICENSE') {
        $digest = (Get-FileHash -LiteralPath (Join-Path $Extracted $asset)).Hash
        if ($digest -cne (Get-FileHash -LiteralPath (Join-Path $Encoder $asset)).Hash) {
            throw "Different extracted file $asset"
        }
    }
    $Repacked = Join-Path $Temp 'repacked.exe'
    & '.\target\pack.exe' pack $App.FullName $Extracted $Repacked
    if ((Get-FileHash -LiteralPath $Repacked).Hash -cne (Get-FileHash -LiteralPath $Setup.FullName).Hash) {
        throw 'Repacking changed the installer'
    }

    # Deliberately damage a private copy and require the embedded digest check to reject it.
    $File = [IO.File]::Open($Repacked,[IO.FileMode]::Open,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
    try {
        $File.Position = $App.Length + 16
        $Value = $File.ReadByte()
        if ($Value -lt 0) { throw 'Missing manifest' }
        $File.Position--
        $File.WriteByte($Value -bxor 1)
    } finally { $File.Dispose() }
    $PSNativeCommandUseErrorActionPreference = $false
    & '.\target\pack.exe' verify $App.FullName $Extracted $Repacked
    if ($LASTEXITCODE -eq 0) { throw 'Damaged installer was accepted' }
    $PSNativeCommandUseErrorActionPreference = $true

    $CargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
    $Mappings = @("--remap-path-prefix=$HOME=/builder",
        "--remap-path-prefix=$CargoHome=/cargo", "--remap-path-prefix=$Root=/snimzo")
    $env:CARGO_ENCODED_RUSTFLAGS = (@('-C', 'target-feature=+crt-static') + $Mappings) -join [char]31
    $Artifacts = cargo test --frozen --release --no-run --target-dir target --message-format=json
    $Tests = @($Artifacts | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object {
        $_.reason -ceq 'compiler-artifact' -and $_.target.name -ceq 'snimzo' -and $_.profile.test -and $_.executable
    })
    if ($Tests.Count -ne 1) { throw 'Expected one Snimzo test executable' }
    $TestPath = Join-Path $Temp 'snimzo-tests.exe'
    Copy-Item -LiteralPath $Tests[0].executable -Destination $TestPath
    Copy-Item -LiteralPath (Join-Path $Extracted 'bin\ffmpeg.exe') -Destination $Temp
    Copy-Item -LiteralPath (Join-Path $Encoder 'ffprobe.exe') -Destination $Temp
    # The Rust code rechecks both tool identities before starting a process.
    foreach ($Test in @(
        'packaged_encoders_preserve_codec_and_native_dimensions',
        'av1_variable_timestamps_and_aac_survive_quarter_scale',
        'cursor_loss_keeps_every_av1_frame_and_aac_in_one_recording'
    )) {
        $Log = & $TestPath "video::encoder::tests::$Test" --ignored --exact --nocapture --test-threads=1
        $Log
        if (!($Log -match 'test result: ok\. 1 passed')) { throw "Did not run $Test" }
    }
    Copy-Item -LiteralPath $App.FullName -Destination 'dist\snimzo.exe'
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $PreviousFlags
    Pop-Location
}
