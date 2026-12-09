# Builds the release executable and the setup:
#   target\installer\larp-hud-setup-<version>.exe
#
# Needs Inno Setup 6 (ISCC.exe on PATH or in its default folder). Downloads
# the official PawnIO setup once into target\installer-deps and refuses to
# use it unless its SHA-256 matches the pinned value below.

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

# Official, unmodified PawnIO setup. Update the version and hash together.
$pawnioVersion = '2.2.0'
$pawnioUrl = "https://github.com/namazso/PawnIO.Setup/releases/download/$pawnioVersion/PawnIO_setup.exe"
$pawnioSha256 = '1F519A22E47187F70A1379A48CA604981C4FCF694F4E65B734AAA74A9FBA3032'

function Find-Iscc {
    $command = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($command) { return $command.Source }
    foreach ($dir in @(${env:ProgramFiles(x86)}, $env:ProgramFiles, "$env:LOCALAPPDATA\Programs")) {
        if (-not $dir) { continue }
        $candidate = Join-Path $dir 'Inno Setup 6\ISCC.exe'
        if (Test-Path $candidate) { return $candidate }
    }
    throw 'Inno Setup 6 was not found. Install it from https://jrsoftware.org/isinfo.php (or: winget install JRSoftware.InnoSetup).'
}

function Get-PawnIOSetup {
    $dir = Join-Path $root 'target\installer-deps'
    $path = Join-Path $dir 'PawnIO_setup.exe'
    New-Item -ItemType Directory -Force $dir | Out-Null
    if (-not (Test-Path $path) -or (Get-FileHash $path -Algorithm SHA256).Hash -ne $pawnioSha256) {
        Write-Host "Downloading PawnIO $pawnioVersion setup..."
        Invoke-WebRequest -Uri $pawnioUrl -OutFile $path -UseBasicParsing
    }
    $hash = (Get-FileHash $path -Algorithm SHA256).Hash
    if ($hash -ne $pawnioSha256) {
        Remove-Item $path
        throw "PawnIO setup hash mismatch: expected $pawnioSha256, got $hash."
    }
    return $path
}

# Runs a native tool; fails on its exit code, not on what it writes to
# stderr (Windows PowerShell turns redirected stderr lines into errors).
function Invoke-Tool {
    param([string]$Name, [string]$Path, [string[]]$Arguments)
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $Path @Arguments } finally { $ErrorActionPreference = $previous }
    if ($LASTEXITCODE -ne 0) { throw "$Name failed (exit code $LASTEXITCODE)." }
}

$iscc = Find-Iscc
$pawnio = Get-PawnIOSetup

Push-Location $root
try {
    Invoke-Tool 'cargo build' 'cargo' @('build', '--release')

    $version = (Select-String -Path 'Cargo.toml' -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
    Invoke-Tool 'Inno Setup' $iscc @("/DAppVersion=$version", "/DAppExe=$root\target\release\larp-hud.exe", "/DPawnIOSetup=$pawnio", 'installer\larp-hud.iss')
    Write-Host "Setup: $root\target\installer\larp-hud-setup-$version.exe"
}
finally {
    Pop-Location
}
