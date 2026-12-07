# Builds distributable BlumScript packages (dist/ + Setup + zip).
# By default builds ONLY the primary Self-Hosted edition via bootstrap.ps1 (no Cargo required
# when a self-hosted compiler binary already exists). Pass -IncludeRust to also build the
# deprecated legacy Rust Stage0 bootstrap package.
param(
    [switch]$NoZip,
    [switch]$IncludeRust,
    [switch]$SeedRust
)

$ErrorActionPreference = "Stop"

function Step([string]$m) { Write-Host "  -> $m" -ForegroundColor Cyan }
function Ok([string]$m)   { Write-Host "  OK $m" -ForegroundColor Green }
function Warn([string]$m) { Write-Host "  WARN $m" -ForegroundColor Yellow }
function Fail([string]$m) { Write-Host "ERROR: $m" -ForegroundColor Red; exit 1 }

$installerDir = $PSScriptRoot
$project = Split-Path $installerDir -Parent
$selfMain = Join-Path $project "selfhost\main.blm"
if (-not (Test-Path $selfMain)) {
    Fail "selfhost\main.blm not found in project root: $project"
}

Write-Host ""
Write-Host "BlumScript package builder" -ForegroundColor Green
Write-Host "==========================" -ForegroundColor Green
Write-Host ""

$bootstrapPs1 = Join-Path $project "bootstrap.ps1"
$selfExe      = Join-Path $project "target\release\blumsc_self.exe"
$exe          = Join-Path $project "target\release\blumsc.exe"

Step "building self-hosted compiler (bootstrap.ps1 -SkipTests)"
$bsArgs = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $bootstrapPs1, "-SkipTests")
if ($SeedRust) { $bsArgs += "-SeedRust" }
& powershell @bsArgs
if ($LASTEXITCODE -ne 0) { Fail "self-hosted bootstrap failed" }
if (-not (Test-Path $selfExe)) { Fail "self-hosted binary not found: $selfExe" }
Ok "blumsc_self.exe"

if ($IncludeRust) {
    $cargo = Get-Command cargo -ErrorAction SilentlyContinue
    if (-not $cargo) { Fail "cargo not found in PATH (required for -IncludeRust)" }
    Warn "Building deprecated legacy Rust Stage0 edition (-IncludeRust)..."
    Push-Location $project
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { Fail "cargo build failed" }
    } finally { Pop-Location }
    if (-not (Test-Path $exe)) { Fail "Rust compiler binary not found: $exe" }
}

$versionFile = Join-Path $project "VERSION"
$cargoToml   = Join-Path $project "Cargo.toml"
if (Test-Path $versionFile) {
    $version = (Get-Content -Raw $versionFile).Trim()
} elseif (Test-Path $cargoToml) {
    $rawToml = Get-Content -Raw $cargoToml
    $version = if ($rawToml -match '(?m)^version\s*=\s*"([^"]+)"') { $Matches[1] } else { "1.1.0" }
} else {
    $version = "1.1.0"
}

$csc = "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
$setupCs = Join-Path $installerDir "BlumScriptSetup.cs"
if (-not (Test-Path $csc)) { Fail "C# compiler not found: $csc" }
if (-not (Test-Path $setupCs)) { Fail "GUI installer source not found: $setupCs" }

# Clean old combined artifacts if present
Remove-Item -Force -ErrorAction SilentlyContinue `
    (Join-Path $project "BlumScript-$version-Setup.exe"),
    (Join-Path $project "blumscript-$version-windows.zip")

$distRoot = Join-Path $project "dist"
if (Test-Path $distRoot) { Remove-Item -Recurse -Force $distRoot }
New-Item -ItemType Directory -Force -Path $distRoot | Out-Null

function Build-EditionPackage {
    param(
        [string]$Slug,
        [string]$SetupTag,
        [string]$EditionLabel,
        [string]$CompilerSrc,
        [bool]$IncludeSelfHost
    )

    $edDir = Join-Path $distRoot $Slug
    Step "preparing $edDir ($EditionLabel)"
    New-Item -ItemType Directory -Force -Path $edDir, (Join-Path $edDir "examples"), (Join-Path $edDir "site"), (Join-Path $edDir "std") | Out-Null

    Copy-Item -Force $CompilerSrc (Join-Path $edDir "blumsc.exe")
    Set-Content -Encoding UTF8 -Path (Join-Path $edDir "edition.txt") -Value $EditionLabel

    if ($IncludeSelfHost) {
        New-Item -ItemType Directory -Force -Path (Join-Path $edDir "selfhost") | Out-Null
        Get-ChildItem -Path (Join-Path $project "selfhost") -Filter "*.blm" -File |
            ForEach-Object { Copy-Item -Force $_.FullName (Join-Path $edDir "selfhost") }
    }

    foreach ($doc in @("README.md", "DOCUMENTATION.md")) {
        $p = Join-Path $project $doc
        if (Test-Path $p) { Copy-Item -Force $p $edDir }
    }
    Get-ChildItem -Path (Join-Path $project "examples") -Filter "*.blm" -File |
        ForEach-Object { Copy-Item -Force $_.FullName (Join-Path $edDir "examples") }
    if (Test-Path (Join-Path $project "std")) {
        Get-ChildItem -Path (Join-Path $project "std") -Filter "*.blm" -File |
            ForEach-Object { Copy-Item -Force $_.FullName (Join-Path $edDir "std") }
    }

    $site = Join-Path $project "site\index.html"
    if (Test-Path $site) { Copy-Item -Force $site (Join-Path $edDir "site") }

    foreach ($f in @("install.ps1", "install.bat", "uninstall.ps1")) {
        $p = Join-Path $installerDir $f
        if (Test-Path $p) { Copy-Item -Force $p $edDir }
    }

    $payloadZip = Join-Path $project "target\payload_$Slug.zip"
    if (Test-Path $payloadZip) { Remove-Item -Force $payloadZip }
    Step "packing embedded GUI payload ($Slug)"
    Compress-Archive -Path (Join-Path $edDir "*") -DestinationPath $payloadZip

    $setupRootExe = Join-Path $project "BlumScript-$version-$SetupTag-Setup.exe"
    $setupDistExe = Join-Path $edDir "BlumScriptSetup.exe"
    Step "compiling GUI installer ($setupRootExe)"
    & $csc /nologo /target:winexe /optimize+ /codepage:65001 `
        /r:System.Windows.Forms.dll `
        /r:System.Drawing.dll `
        /r:System.IO.Compression.dll `
        /r:System.IO.Compression.FileSystem.dll `
        "/resource:$payloadZip,payload.zip" `
        "/out:$setupRootExe" `
        $setupCs
    $cscExit = $LASTEXITCODE
    Remove-Item -Force -ErrorAction SilentlyContinue $payloadZip
    if ($cscExit -ne 0 -or -not (Test-Path $setupRootExe)) {
        Fail "GUI installer compilation failed for $EditionLabel (exit $cscExit)"
    }
    Copy-Item -Force $setupRootExe $setupDistExe
    Ok "GUI installer: $setupRootExe"

    if (-not $NoZip) {
        $zip = Join-Path $project "blumscript-$version-$Slug-windows.zip"
        if (Test-Path $zip) { Remove-Item -Force $zip }
        Step "compressing $zip"
        Compress-Archive -Path (Join-Path $edDir "*") -DestinationPath $zip
        Ok "zip: $zip"
    }
}

Build-EditionPackage -Slug "selfhosted" -SetupTag "SelfHosted" -EditionLabel "Self-Hosted" -CompilerSrc $selfExe -IncludeSelfHost $true
if ($IncludeRust) {
    Build-EditionPackage -Slug "rust" -SetupTag "Rust" -EditionLabel "Rust Stage0 (Legacy)" -CompilerSrc $exe -IncludeSelfHost $false
}

Write-Host ""
Write-Host "Packages ready under: $distRoot" -ForegroundColor Green
Write-Host "  Self-Hosted : $project\BlumScript-$version-SelfHosted-Setup.exe" -ForegroundColor Yellow
if ($IncludeRust) {
    Write-Host "  Rust Stage0 : $project\BlumScript-$version-Rust-Setup.exe (legacy)" -ForegroundColor DarkYellow
}
Write-Host ""
