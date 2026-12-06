param(
    [string]$BinaryPath = "",
    [string]$Version = "",
    [string]$Tag = "",
    [string]$MatrixId = "windows-x86_64",
    [string]$OutDir = "",
    [string]$IsccPath = ""
)

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

if ([string]::IsNullOrWhiteSpace($BinaryPath)) {
    $BinaryPath = Join-Path $RepoRoot "target\release\mdx.exe"
}
if (-not (Test-Path -LiteralPath $BinaryPath -PathType Leaf)) {
    throw "Binary not found: $BinaryPath"
}
$resolvedBinary = (Resolve-Path -LiteralPath $BinaryPath).Path

if ([string]::IsNullOrWhiteSpace($Version)) {
    $cargoToml = Get-Content -LiteralPath (Join-Path $RepoRoot "Cargo.toml") -Raw
    if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "Failed to parse version from Cargo.toml"
    }
}

if ([string]::IsNullOrWhiteSpace($Tag)) {
    $Tag = "v$Version"
}

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $RepoRoot "dist"
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$resolvedOutDir = (Resolve-Path -LiteralPath $OutDir).Path

$iconPath = Join-Path $RepoRoot "assets\icon.ico"
if (-not (Test-Path -LiteralPath $iconPath -PathType Leaf)) {
    throw "Icon not found: $iconPath"
}
$resolvedIcon = (Resolve-Path -LiteralPath $iconPath).Path

$issPath = Join-Path $RepoRoot "assets\windows\mdx.iss"
if (-not (Test-Path -LiteralPath $issPath -PathType Leaf)) {
    throw "Inno Setup script not found: $issPath"
}

$zipPath = Join-Path $resolvedOutDir "mdx-$Tag-$MatrixId.zip"
Compress-Archive -Path $resolvedBinary -DestinationPath $zipPath -Force

function Find-Iscc {
    param([string]$ExplicitPath)

    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (Test-Path -LiteralPath $ExplicitPath -PathType Leaf) {
            return (Resolve-Path -LiteralPath $ExplicitPath).Path
        }
        throw "ISCC.exe not found at explicit path: $ExplicitPath"
    }

    if (-not [string]::IsNullOrWhiteSpace($env:ISCC_PATH) -and (Test-Path -LiteralPath $env:ISCC_PATH -PathType Leaf)) {
        return (Resolve-Path -LiteralPath $env:ISCC_PATH).Path
    }

    foreach ($cmdName in @("iscc.exe", "iscc")) {
        $cmd = Get-Command $cmdName -ErrorAction SilentlyContinue
        if ($cmd -and (Test-Path -LiteralPath $cmd.Source -PathType Leaf)) {
            return $cmd.Source
        }
    }

    $candidates = @(
        (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe"),
        (Join-Path $env:ProgramFiles "Inno Setup 6\ISCC.exe"),
        (Join-Path $env:LocalAppData "Programs\Inno Setup 6\ISCC.exe")
    )
    foreach ($candidate in $candidates) {
        if (-not [string]::IsNullOrWhiteSpace($candidate) -and (Test-Path -LiteralPath $candidate -PathType Leaf)) {
            return $candidate
        }
    }

    throw "ISCC.exe (Inno Setup 6) not found. Install via `choco install innosetup -y` or `winget install --id JRSoftware.InnoSetup -e`."
}

$iscc = Find-Iscc -ExplicitPath $IsccPath
$isccDir = Split-Path -Path $iscc -Parent
$hasChineseSimplified = Test-Path -LiteralPath (Join-Path $isccDir "Languages\ChineseSimplified.isl") -PathType Leaf

$baseVersion = ($Version -split '-', 2)[0]
$verParts = @($baseVersion -split '\.' | Where-Object { $_ -match '^\d+$' })
while ($verParts.Count -lt 4) {
    $verParts += "0"
}
$numericVersion = ($verParts[0..3] -join '.')

$archMode = if ($MatrixId -like "*aarch64*") { "arm64" } else { "x64compatible" }
$setupBaseName = "mdx-$Tag-$MatrixId-setup"

$isccArgs = @(
    "/Q",
    "/DAppVersion=$Version",
    "/DAppVersionNumeric=$numericVersion",
    "/DAppBinary=$resolvedBinary",
    "/DAppIcon=$resolvedIcon",
    "/DOutputDir=$resolvedOutDir",
    "/DOutputBaseFilename=$setupBaseName",
    "/DAppArch=$archMode"
)
if ($hasChineseSimplified) {
    $isccArgs += "/DHasChineseSimplified=1"
}
$isccArgs += $issPath

& $iscc @isccArgs
if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe failed with exit code $LASTEXITCODE"
}

$setupPath = Join-Path $resolvedOutDir "$setupBaseName.exe"
if (-not (Test-Path -LiteralPath $setupPath -PathType Leaf)) {
    throw "Expected installer was not created: $setupPath"
}

Write-Host "Created $zipPath and $setupPath"
