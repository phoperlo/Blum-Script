<#
.SYNOPSIS
    BlumScript installer for Windows.

.DESCRIPTION
    Installs the BlumScript compiler (blumsc), documentation, examples and the
    learning site into %LOCALAPPDATA%\BlumScript, and adds the bin directory
    to the current user's PATH.

    Works in two modes:
      1. From the project tree: builds target\release\blumsc.exe with cargo if needed.
      2. From a packaged dist: uses blumsc.exe located next to this script.

.PARAMETER Source
    Path to the blumscript_rust project (optional; auto-detected).

.PARAMETER NoPath
    Do not modify the user PATH.

.PARAMETER Build
    Force a cargo rebuild even if a binary already exists.

.PARAMETER Open
    Open the learning site after installation.

.EXAMPLE
    .\install.ps1

.EXAMPLE
    .\install.ps1 -Source "C:\src\blumscript_rust" -Build -Open
#>
param(
    [string]$Source = "",
    [ValidateSet("SelfHosted", "Rust")]
    [string]$Edition = "SelfHosted",
    [switch]$NoPath,
    [switch]$Build,
    [switch]$Open
)

$ErrorActionPreference = "Stop"

function Write-Step([string]$msg) { Write-Host "  -> $msg" -ForegroundColor Cyan }
function Write-Ok([string]$msg)   { Write-Host "  OK $msg" -ForegroundColor Green }
function Fail([string]$msg)       { Write-Host "ERROR: $msg" -ForegroundColor Red; exit 1 }

Write-Host ""
Write-Host "BlumScript installer" -ForegroundColor Green
Write-Host "====================" -ForegroundColor Green
Write-Host ""

$scriptDir = $PSScriptRoot
if (-not $scriptDir) { $scriptDir = (Get-Location).Path }

# ---- locate assets and compiler binary ----
$prebuilt = Join-Path $scriptDir "blumsc.exe"
$project  = $null
if ($Source -ne "") {
    $project = (Resolve-Path $Source).Path
} else {
    $candidate = Split-Path $scriptDir -Parent
    if ((Test-Path (Join-Path $candidate "selfhost\main.blm")) -or (Test-Path (Join-Path $candidate "Cargo.toml"))) {
        $project = $candidate
    }
}

$exe = $null
$assetRoot = $null

if (Test-Path $prebuilt) {
    Write-Step "using packaged binary: $prebuilt"
    $exe = $prebuilt
    $assetRoot = $scriptDir
} else {
    if (-not $project) {
        Fail "cannot find the BlumScript project. Pass -Source <path to blumscript_rust>."
    }
    $assetRoot = $project
    if ($Edition -eq "SelfHosted") {
        $selfExeSrc = Join-Path $project "target\release\blumsc_self.exe"
        $bootstrapPs1 = Join-Path $project "bootstrap.ps1"
        if ((-not (Test-Path $selfExeSrc)) -or $Build) {
            if (-not (Test-Path $bootstrapPs1)) { Fail "bootstrap.ps1 not found in $project" }
            Write-Step "building self-hosted compiler (bootstrap.ps1 -SkipTests)..."
            & powershell -NoProfile -ExecutionPolicy Bypass -File $bootstrapPs1 -SkipTests
            if ($LASTEXITCODE -ne 0) { Fail "self-hosted bootstrap failed" }
        }
        $exe = $selfExeSrc
    } else {
        Write-Host "  WARN -Edition Rust selects deprecated legacy Stage0 compiler." -ForegroundColor Yellow
        $exe = Join-Path $project "target\release\blumsc.exe"
        if (-not (Test-Path $exe) -or $Build) {
            $cargo = Get-Command cargo -ErrorAction SilentlyContinue
            if (-not $cargo) {
                Fail "cargo not found in PATH. Use default -Edition SelfHosted or packaged installer."
            }
            Write-Step "building legacy Rust Stage0 compiler (cargo build --release)..."
            Push-Location $project
            try {
                & cargo build --release
                if ($LASTEXITCODE -ne 0) { Fail "cargo build failed" }
            } finally { Pop-Location }
        }
    }
    if (-not (Test-Path $exe)) {
        Fail "compiler binary not found after build: $exe"
    }
}

# ---- installation directory ----
$installDir = Join-Path $env:LOCALAPPDATA "BlumScript"
$binDir     = Join-Path $installDir "bin"
$selfDir    = Join-Path $installDir "selfhost"
$docsDir    = Join-Path $installDir "docs"
$exampDir   = Join-Path $installDir "examples"
$stdDir     = Join-Path $installDir "std"
$siteDir    = Join-Path $installDir "site"

$editionFile = Join-Path $scriptDir "edition.txt"
$editionLabel = if (Test-Path $prebuilt) {
    if (Test-Path $editionFile) { (Get-Content -Raw $editionFile).Trim() }
    elseif (Test-Path (Join-Path $scriptDir "selfhost")) { "Self-Hosted" }
    else { "Rust Stage0" }
} else {
    if ($Edition -eq "SelfHosted") { "Self-Hosted" } else { "Rust Stage0" }
}
$isSelfHosted = $editionLabel -match "Self"

Write-Step "installing BlumScript ($editionLabel) to $installDir"
New-Item -ItemType Directory -Force -Path $binDir, $docsDir, $exampDir, $stdDir, $siteDir | Out-Null

# Remove legacy dual-binary or mismatched edition files
$legacySelf = Join-Path $binDir "blumsc_self.exe"
if (Test-Path $legacySelf) { Remove-Item -Force $legacySelf }
if (-not $isSelfHosted -and (Test-Path $selfDir)) {
    Remove-Item -Recurse -Force $selfDir
}

# ---- choose and copy single blumsc.exe for the selected edition ----
Copy-Item -Force $exe (Join-Path $binDir "blumsc.exe")
Write-Ok "compiler ($editionLabel): $binDir\blumsc.exe"

if ($isSelfHosted) {
    New-Item -ItemType Directory -Force -Path $selfDir | Out-Null
    $srcSelfhost = Join-Path $assetRoot "selfhost"
    if (Test-Path $srcSelfhost) {
        Get-ChildItem -Path $srcSelfhost -Filter "*.blm" -File -ErrorAction SilentlyContinue |
            ForEach-Object { Copy-Item -Force $_.FullName $selfDir }
        Write-Ok "selfhost sources -> $selfDir"
    }
}

# ---- copy docs ----
foreach ($doc in @("README.md", "DOCUMENTATION.md")) {
    $p = Join-Path $assetRoot $doc
    if (Test-Path $p) { Copy-Item -Force $p $docsDir }
}
Write-Ok "documentation -> $docsDir"

# ---- copy examples ----
$srcExamples = Join-Path $assetRoot "examples"
if (Test-Path $srcExamples) {
    Get-ChildItem -Path $srcExamples -Filter "*.blm" -File -ErrorAction SilentlyContinue |
        ForEach-Object { Copy-Item -Force $_.FullName $exampDir }
}
Write-Ok "examples -> $exampDir"

# ---- copy std library ----
$srcStd = Join-Path $assetRoot "std"
if (Test-Path $srcStd) {
    Get-ChildItem -Path $srcStd -Filter "*.blm" -File -ErrorAction SilentlyContinue |
        ForEach-Object { Copy-Item -Force $_.FullName $stdDir }
}
Write-Ok "stdlib -> $stdDir"

# ---- copy site ----
$srcSite = Join-Path $assetRoot "site"
if (Test-Path $srcSite) {
    Copy-Item -Recurse -Force (Join-Path $srcSite "*") $siteDir
}
Write-Ok "learning site -> $siteDir"

# ---- uninstaller ----
$uninstallSrc = Join-Path $scriptDir "uninstall.ps1"
if (Test-Path $uninstallSrc) {
    Copy-Item -Force $uninstallSrc (Join-Path $installDir "uninstall.ps1")
}

# ---- version file ----
$version = "1.1.0"
$versionPath   = if ($project) { Join-Path $project "VERSION" } else { "" }
$cargoTomlPath = if ($project) { Join-Path $project "Cargo.toml" } else { "" }
if ($versionPath -and (Test-Path $versionPath)) {
    $version = (Get-Content -Raw $versionPath).Trim()
} elseif ($cargoTomlPath -and (Test-Path $cargoTomlPath)) {
    $rawToml = Get-Content -Raw $cargoTomlPath
    if ($rawToml -match '(?m)^version\s*=\s*"([^"]+)"') { $version = $Matches[1] }
}
@"
BlumScript
version: $version
edition: $editionLabel
installed: $(Get-Date -Format "yyyy-MM-dd HH:mm:ss")
compiler: $binDir\blumsc.exe
site: $siteDir\index.html
docs: $docsDir
"@ | Set-Content -Encoding UTF8 (Join-Path $installDir "version.txt")

# ---- add to user PATH ----
if (-not $NoPath) {
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if ($null -eq $userPath) { $userPath = "" }
    $parts = @()
    if ($userPath.Trim() -ne "") { $parts = $userPath.Split(';') | Where-Object { $_ -ne "" } }
    $already = $false
    foreach ($p in $parts) {
        if ($p.TrimEnd('\') -ieq $binDir.TrimEnd('\')) { $already = $true; break }
    }
    if (-not $already) {
        $newPath = ($parts + $binDir) -join ';'
        [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
        Write-Ok "added to user PATH: $binDir"
        Write-Host "     (open a new terminal for PATH changes to take effect)" -ForegroundColor DarkGray
    } else {
        Write-Ok "PATH already contains $binDir"
    }
} else {
    Write-Step "skipped PATH modification (-NoPath)"
}

# ---- final message ----
Write-Host ""
Write-Host "BlumScript installed." -ForegroundColor Green
Write-Host ""
Write-Host "  Compiler : $binDir\blumsc.exe"
Write-Host "  Docs     : $docsDir"
Write-Host "  Examples : $exampDir"
Write-Host "  Site     : $siteDir\index.html"
Write-Host ""
Write-Host "Try:" -ForegroundColor Yellow
Write-Host "  blumsc run `"$exampDir\hello.blm`""
Write-Host "  blumsc build hello.blm -o hello.exe"
Write-Host ""
Write-Host "To uninstall:  powershell -ExecutionPolicy Bypass -File `"$installDir\uninstall.ps1`"" -ForegroundColor DarkGray
Write-Host ""

if ($Open) {
    $index = Join-Path $siteDir "index.html"
    if (Test-Path $index) { Start-Process $index }
}
