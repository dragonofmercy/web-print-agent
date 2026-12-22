#Requires -Version 7.3
<#
.SYNOPSIS
    Build PrintAgent and its NSIS release files.

.DESCRIPTION
    Cleans previous output, runs cargo build --release, checks the exe, stages it
    with SumatraPDF and the notices in publish\, then writes into the Releases\ folder:
      - PrintAgent-<version>-setup.exe, the NSIS setup (installer\PrintAgent.nsi)
      - its minisign signature (.sig)
      - latest.json, the feed read by the agent

    The version is read from [package] version in Cargo.toml, so it stays in sync
    with the binary. Bump it before running this script.

    Run this from anywhere - the script resolves its own location.

    Requires:
      - NSIS 3 (makensis): winget install NSIS.NSIS
      - the minisign CLI 2.x: winget install jedisct1.minisign
      - the private key ..\keys\updater.key (project root, outside the repo, no password)

    The script never tags, pushes, nor creates a GitHub release.

.EXAMPLE
    .\Build-Release.ps1
#>

[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

Push-Location $PSScriptRoot

try {
    $cargoToml = Get-Content -Raw -LiteralPath 'Cargo.toml'
    if ($cargoToml -notmatch '(?ms)^\[package\]\s*$(?:(?!^\[).)*?^version\s*=\s*"([^"]+)"') {
        throw 'Could not read [package] version from Cargo.toml'
    }
    $Version = $Matches[1]
    Write-Host "Version (from Cargo.toml): $Version" -ForegroundColor Cyan

    Write-Host '==> Cleaning publish\ and Releases\' -ForegroundColor Yellow
    foreach ($dir in 'publish', 'Releases') {
        if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
    }

    # Panic messages hold source paths, which name the user who builds.
    Write-Host '==> cargo build --release' -ForegroundColor Yellow
    $cargoHome = $env:CARGO_HOME ? $env:CARGO_HOME : "$env:USERPROFILE\.cargo"
    $rustupHome = $env:RUSTUP_HOME ? $env:RUSTUP_HOME : "$env:USERPROFILE\.rustup"
    $remap = "'--remap-path-prefix=$cargoHome=cargo', '--remap-path-prefix=$rustupHome=rustup', '--remap-path-prefix=$PSScriptRoot=printagent'"
    # Not through RUSTFLAGS, which would replace the static C runtime flag of .cargo\config.toml: cargo joins these with it.
    cargo build --release --config "target.x86_64-pc-windows-msvc.rustflags=[$remap]"
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit $LASTEXITCODE)" }

    Write-Host '==> Checking the exe' -ForegroundColor Yellow
    $exe = [IO.File]::ReadAllBytes((Join-Path $PSScriptRoot 'target\release\PrintAgent.exe'))
    $text = [Text.Encoding]::Latin1.GetString($exe)
    # Without the zero bytes, UTF-16 text reads like the rest.
    foreach ($content in $text, $text.Replace("`0", '')) {
        foreach ($name in $env:USERNAME, (Split-Path $env:USERPROFILE -Leaf)) {
            if ($content.Contains($name, 'OrdinalIgnoreCase')) { throw 'PrintAgent.exe contains the name of the user who builds' }
        }
        if ($content -match '(VCRUNTIME|MSVCP)\d+\w*\.dll') { throw "PrintAgent.exe needs $($Matches[0]): the C runtime is not static" }
    }

    Write-Host '==> Staging publish\' -ForegroundColor Yellow
    New-Item -ItemType Directory -Path 'publish', 'Releases' | Out-Null
    Copy-Item 'target\release\PrintAgent.exe', 'assets\SumatraPDF.exe', 'assets\SUMATRAPDF-NOTICE.txt', 'THIRD-PARTY-NOTICES.md' 'publish\'

    $makensis = (Get-Command makensis -ErrorAction SilentlyContinue)?.Source
    if (-not $makensis) { $makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe" }
    if (-not (Test-Path $makensis)) { throw 'makensis not found. Install it with: winget install NSIS.NSIS' }
    $minisign = (Get-Command minisign -ErrorAction SilentlyContinue)?.Source
    if (-not $minisign) { $minisign = "$env:LOCALAPPDATA\Microsoft\WinGet\Links\minisign.exe" }
    if (-not (Test-Path $minisign)) { throw 'minisign not found. Install it with: winget install jedisct1.minisign' }
    $keyPath = Join-Path (Split-Path $PSScriptRoot -Parent) 'keys\updater.key'
    if (-not (Test-Path $keyPath)) { throw "Signing key not found: $keyPath" }

    # makensis runs from the script folder, so SRCDIR and OUTFILE must be absolute. It reads a file without BOM as ANSI by default.
    Write-Host "==> NSIS setup $Version" -ForegroundColor Yellow
    $setupName = "PrintAgent-$Version-setup.exe"
    $setup = Join-Path $PSScriptRoot "Releases\$setupName"
    & $makensis /WX /INPUTCHARSET UTF8 "/DVERSION=$Version" "/DSRCDIR=$(Join-Path $PSScriptRoot 'publish')" "/DOUTFILE=$setup" (Join-Path $PSScriptRoot 'installer\PrintAgent.nsi')
    if ($LASTEXITCODE -ne 0) { throw "makensis failed (exit $LASTEXITCODE)" }

    # Explicit -x: minisign 2.x defaults to .minisig. The key has no password.
    # The agent refuses a setup whose signed comment (-t) does not name the announced version.
    Write-Host '==> Signing the setup' -ForegroundColor Yellow
    & $minisign -S -s $keyPath -x "$setup.sig" -t "file:$setupName" -m $setup
    if ($LASTEXITCODE -ne 0) { throw "minisign failed (exit $LASTEXITCODE)" }

    Write-Host '==> latest.json' -ForegroundColor Yellow
    $sigText = [IO.File]::ReadAllText("$setup.sig")
    $latest = [ordered]@{
        version   = $Version
        pub_date  = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
        platforms = [ordered]@{
            'windows-x86_64' = [ordered]@{
                signature = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($sigText))
                url       = "https://github.com/dragonofmercy/web-print-agent/releases/download/v$Version/$setupName"
            }
        }
    }
    $json = ($latest | ConvertTo-Json -Depth 5) -replace "`r`n", "`n"
    [IO.File]::WriteAllText((Join-Path $PSScriptRoot 'Releases\latest.json'), $json + "`n", [Text.UTF8Encoding]::new($false))

    # On failure the throw above skips this, so publish\ stays in place for inspection.
    Write-Host '==> Cleaning publish\' -ForegroundColor Yellow
    Remove-Item -Recurse -Force 'publish'

    Write-Host ''
    Write-Host '==> Done. Artifacts in Releases\:' -ForegroundColor Green
    Get-ChildItem Releases | Format-Table Name, @{Name = 'Size'; Expression = { '{0:N1} MB' -f ($_.Length / 1MB) }} -AutoSize
}
finally {
    Pop-Location
}
