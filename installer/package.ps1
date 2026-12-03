# Builds a distributable BlumScript package (dist/ + zip).
param(
    [switch]$NoZip
)

$ErrorActionPreference = "Stop"

function Step([string]$m) { Write-Host "  -> $m" -ForegroundColor Cyan }
function Ok([string]$m)   { Write-Host "  OK $m" -ForegroundColor Green }
function Fail([string]$m) { Write-Host "ERROR: $m" -ForegroundColor Red; exit 1 }

$installerDir = $PSScriptRoot
$project = Split-Path $installerDir -Parent
if (-not (Test-Path (Join-Path $project "Cargo.toml"))) {
    Fail "Cargo.toml not found in project root: $project"
}

Write-Host ""
Write-Host "BlumScript package builder" -ForegroundColor Green
Write-Host "==========================" -ForegroundColor Green
Write-Host ""

$cargo = Get-Command cargo -ErrorAction SilentlyContinue
if (-not $cargo) { Fail "cargo not found in PATH" }

Step "cargo build --release"
Push-Location $project
try {
    & cargo build --release
    if ($LASTEXITCODE -ne 0) { Fail "cargo build failed" }
} finally { Pop-Location }

$exe = Join-Path $project "target\release\blumsc.exe"
if (-not (Test-Path $exe)) { Fail "compiler binary not found: $exe" }

$selfMain = Join-Path $project "selfhost\main.blm"
$s1Exe    = Join-Path $project "target\release\blumsc_s1.exe"
$selfExe  = Join-Path $project "target\release\blumsc_self.exe"
if (-not (Test-Path $selfMain)) { Fail "selfhost entry not found: $selfMain" }

Step "building self-hosted compiler (stage1 -> blumsc_self.exe)"
Push-Location $project
try {
    & $exe build $selfMain -o $s1Exe
    if ($LASTEXITCODE -ne 0) { Fail "stage1 selfhost build failed" }
    & $s1Exe build $selfMain -o $selfExe
    if ($LASTEXITCODE -ne 0) { Fail "stage2 selfhost build failed" }
} finally {
    Pop-Location
}
Remove-Item -Force -ErrorAction SilentlyContinue $s1Exe
if (-not (Test-Path $selfExe)) { Fail "self-hosted binary not found: $selfExe" }
Ok "blumsc_self.exe"

$dist = Join-Path $project "dist"
Step "preparing $dist"
if (Test-Path $dist) { Remove-Item -Recurse -Force $dist }
New-Item -ItemType Directory -Force -Path $dist, (Join-Path $dist "examples"), (Join-Path $dist "site"), (Join-Path $dist "selfhost") | Out-Null

Copy-Item -Force $exe (Join-Path $dist "blumsc.exe")
Copy-Item -Force $selfExe (Join-Path $dist "blumsc_self.exe")
Ok "blumsc.exe & blumsc_self.exe"

Get-ChildItem -Path (Join-Path $project "selfhost") -Filter "*.blm" -File |
    ForEach-Object { Copy-Item -Force $_.FullName (Join-Path $dist "selfhost") }
Ok "selfhost sources"

foreach ($doc in @("README.md", "DOCUMENTATION.md")) {
    $p = Join-Path $project $doc
    if (Test-Path $p) { Copy-Item -Force $p $dist; }
}
Ok "documentation"

Get-ChildItem -Path (Join-Path $project "examples") -Filter "*.blm" -File |
    ForEach-Object { Copy-Item -Force $_.FullName (Join-Path $dist "examples") }
Ok "examples"

$site = Join-Path $project "site\index.html"
if (Test-Path $site) { Copy-Item -Force $site (Join-Path $dist "site") }
Ok "site"

foreach ($f in @("install.ps1", "install.bat", "uninstall.ps1")) {
    $p = Join-Path $installerDir $f
    if (Test-Path $p) { Copy-Item -Force $p $dist }
}
Ok "installer scripts"

$cargoToml = Get-Content -Raw (Join-Path $project "Cargo.toml")
$version = if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') { $Matches[1] } else { "1.1.0" }

# ---- build standalone GUI setup.exe with embedded payload ----
$csc = "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
$setupCs = Join-Path $installerDir "BlumScriptSetup.cs"
if (-not (Test-Path $csc)) { Fail "C# compiler not found: $csc" }
if (-not (Test-Path $setupCs)) { Fail "GUI installer source not found: $setupCs" }

$payloadZip = Join-Path $project "target\payload.zip"
if (Test-Path $payloadZip) { Remove-Item -Force $payloadZip }
Step "packing embedded GUI payload ($payloadZip)"
Compress-Archive -Path (Join-Path $dist "*") -DestinationPath $payloadZip

$setupRootExe = Join-Path $project "BlumScript-$version-Setup.exe"
$setupDistExe = Join-Path $dist "BlumScriptSetup.exe"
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
    Fail "GUI installer compilation failed (exit $cscExit)"
}
Copy-Item -Force $setupRootExe $setupDistExe
Ok "GUI installer: $setupRootExe"

if (-not $NoZip) {
    $zip = Join-Path $project "blumscript-$version-windows.zip"
    if (Test-Path $zip) { Remove-Item -Force $zip }
    Step "compressing $zip"
    Compress-Archive -Path (Join-Path $dist "*") -DestinationPath $zip
    Ok "zip: $zip"
}

Write-Host ""
Write-Host "Package ready: $dist" -ForegroundColor Green
Write-Host "GUI Setup: $setupRootExe" -ForegroundColor Yellow
Write-Host "Archive  : $project\blumscript-$version-windows.zip" -ForegroundColor Yellow
Write-Host ""
