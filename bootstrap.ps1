<#
.SYNOPSIS
    Self-hosted BlumScript compiler bootstrap & verification (Rust-free by default).

.DESCRIPTION
    Builds and verifies the self-hosted BlumScript compiler (selfhost\main.blm)
    using an existing self-hosted compiler (target\release\blumsc_self.exe,
    %LOCALAPPDATA%\BlumScript\bin\blumsc.exe, or blumsc in PATH).
    Falls back to legacy Rust Stage0 (cargo build --release) only when no
    working compiler seed is present or when -SeedRust is explicitly passed.

.PARAMETER SeedRust
    Force bootstrapping stage1 from the legacy Rust Stage0 compiler.

.PARAMETER NoRust
    Forbid any Rust/Cargo fallback; fail if no self-hosted compiler binary exists.

.PARAMETER SkipTests
    Build and verify the 3-stage SHA-256 fixpoint only, skipping example checks.
#>
param(
    [switch]$SeedRust,
    [switch]$NoRust,
    [switch]$SkipTests
)

$ErrorActionPreference = "Stop"
$env:BLUMSC_NO_UPDATE = "1"

function Step([string]$m) { Write-Host "  -> $m" -ForegroundColor Cyan }
function Ok([string]$m)   { Write-Host "  OK $m" -ForegroundColor Green }
function Warn([string]$m) { Write-Host "  WARN $m" -ForegroundColor Yellow }
function Fail([string]$m) { Write-Host "ERROR: $m" -ForegroundColor Red; exit 1 }

$root = $PSScriptRoot
$selfMain = Join-Path $root "selfhost\main.blm"
$relDir = Join-Path $root "target\release"
New-Item -ItemType Directory -Force -Path $relDir | Out-Null

$outSelf = Join-Path $relDir "blumsc_self.exe"
$s1 = Join-Path $relDir "blumsc_s1.exe"
$s2 = Join-Path $relDir "blumsc_s2.exe"
$s3 = Join-Path $relDir "blumsc_s3.exe"

Write-Host ""
Write-Host "BlumScript Self-Hosted Bootstrap" -ForegroundColor Green
Write-Host "================================" -ForegroundColor Green
Write-Host ""

# ---- 1. Locate seed compiler (Self-Hosted first, legacy Rust only as fallback) ----
$seed = $null
$seedOrigin = ""

if (-not $SeedRust) {
    $candidates = @(
        $outSelf,
        (Join-Path $env:LOCALAPPDATA "BlumScript\bin\blumsc.exe")
    )
    $cmdBlumsc = Get-Command blumsc -ErrorAction SilentlyContinue
    if ($cmdBlumsc -and $cmdBlumsc.Source) {
        $candidates += $cmdBlumsc.Source
    }
    foreach ($c in $candidates) {
        if ($c -and (Test-Path $c)) {
            $seed = $c
            $seedOrigin = "self-hosted"
            break
        }
    }
}

if (-not $seed) {
    if ($NoRust) {
        Fail "No self-hosted seed compiler found and -NoRust is set."
    }
    $rustExe = Join-Path $relDir "blumsc.exe"
    if ($SeedRust -or -not (Test-Path $rustExe)) {
        $cargo = Get-Command cargo -ErrorAction SilentlyContinue
        if (-not $cargo) {
            Fail "No self-hosted blumsc seed found and cargo is missing. Install BlumScript or pass Cargo in PATH."
        }
        Warn "No self-hosted seed selected; falling back to legacy Rust Stage0 (deprecated bootstrap path)."
        Push-Location $root
        try {
            & cargo build --release
            if ($LASTEXITCODE -ne 0) { Fail "legacy Rust Stage0 build failed" }
        } finally { Pop-Location }
    } else {
        Warn "Using legacy Rust Stage0 binary as cold seed: $rustExe"
    }
    $seed = $rustExe
    $seedOrigin = "legacy Rust Stage0"
}

Step "seed compiler ($seedOrigin): $seed"

# If seed is the same path as $outSelf, stage1 compiles elsewhere cleanly first.
$tmpSeed = Join-Path $relDir "blumsc_seed_copy.exe"
Copy-Item -Force $seed $tmpSeed

Push-Location $root
try {
    Step "stage1: $tmpSeed build selfhost\main.blm"
    & $tmpSeed build $selfMain -o $s1
    if ($LASTEXITCODE -ne 0) { Fail "stage1 build failed" }

    Step "stage2: stage1 build selfhost\main.blm"
    & $s1 build $selfMain -o $s2
    if ($LASTEXITCODE -ne 0) { Fail "stage2 build failed" }

    Step "stage3: stage2 build selfhost\main.blm (fixpoint check)"
    & $s2 build $selfMain -o $s3
    if ($LASTEXITCODE -ne 0) { Fail "stage3 build failed" }

    $h2 = (Get-FileHash -Algorithm SHA256 $s2).Hash
    $h3 = (Get-FileHash -Algorithm SHA256 $s3).Hash
    if ($h2 -ne $h3) {
        Fail "Self-host bootstrap fixpoint mismatch!`n  stage2: $h2`n  stage3: $h3"
    }
    Ok "3-stage fixpoint verified (SHA-256 = $h2)"

    Copy-Item -Force $s2 $outSelf
    Ok "built self-hosted compiler: $outSelf"

    if (-not $SkipTests) {
        Step "running pure self-hosted checks (examples + run --no-ir + defer/files)"
        $exDir = Join-Path $root "examples"
        $examples = @("hello.blm", "elseif.blm", "features.blm", "floats.blm", "lowlevel.blm", "structs_by_value.blm", "varargs.blm", "imports.blm", "asm.blm", "modern.blm")
        foreach ($ex in $examples) {
            $exPath = Join-Path $exDir $ex
            if (Test-Path $exPath) {
                $null = & $outSelf check $exPath
                if ($LASTEXITCODE -ne 0) { Fail "check failed for $ex" }
            }
        }
        $helloPath = Join-Path $exDir "hello.blm"
        $rIr = & $outSelf run $helloPath | Out-String
        if ($LASTEXITCODE -ne 0) { Fail "run failed on hello.blm" }
        $rNoIr = & $outSelf run $helloPath --no-ir | Out-String
        if ($LASTEXITCODE -ne 0) { Fail "run --no-ir failed on hello.blm" }
        if ($rIr -ne $rNoIr) { Fail "IR vs --no-ir output mismatch on hello.blm" }

        $asmPath = Join-Path $exDir "asm.blm"
        $null = & $outSelf run $asmPath
        if ($LASTEXITCODE -ne 0) { Fail "run failed on asm.blm" }

        Ok "all self-hosted verification checks passed (zero Rust used)"
    }
} finally {
    Pop-Location
    Remove-Item -Force -ErrorAction SilentlyContinue $tmpSeed, $s1, $s2, $s3
}

Write-Host ""
