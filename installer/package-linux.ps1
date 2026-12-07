param(
    [string]$Version = ""
)

$ErrorActionPreference = "Stop"

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$project = Split-Path -Parent $here
$selfExe = Join-Path $project "target\release\blumsc_self.exe"

if (-not (Test-Path $selfExe)) {
    throw "Self-hosted compiler not found at $selfExe. Run .\bootstrap.ps1 -NoRust first."
}

if (-not $Version) {
    $verFile = Join-Path $project "VERSION"
    if (Test-Path $verFile) {
        $Version = (Get-Content -Raw $verFile).Trim()
    } else {
        $Version = "1.2.0"
    }
}

$distRoot = Join-Path $project "dist"
$stageRoot = Join-Path $distRoot "linux-stage"
$pkgRoot = Join-Path $stageRoot "blumscript"
$archiveName = "blumscript-$Version-linux-x86_64.tar.gz"
$distArchive = Join-Path $distRoot $archiveName
$rootArchive = Join-Path $project $archiveName

function Write-UnixFile {
    param([string]$Src, [string]$Dst)
    $dir = Split-Path -Parent $Dst
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    $txt = [System.IO.File]::ReadAllText($Src)
    $lf = $txt -replace "`r`n", "`n"
    [System.IO.File]::WriteAllText($Dst, $lf, (New-Object System.Text.UTF8Encoding($false)))
}

if (Test-Path $stageRoot) { Remove-Item -Recurse -Force $stageRoot }
New-Item -ItemType Directory -Force -Path (Join-Path $pkgRoot "bin") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $pkgRoot "std") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $pkgRoot "selfhost") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $pkgRoot "examples") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $pkgRoot "site") | Out-Null

$elfBin = Join-Path $pkgRoot "bin\blumsc"
Write-Host "[package-linux] Cross-compiling selfhost\main.blm -> ELF64 $elfBin..." -ForegroundColor Cyan
& $selfExe build (Join-Path $project "selfhost\main.blm") --format elf -o $elfBin
if ($LASTEXITCODE -ne 0 -or -not (Test-Path $elfBin)) {
    throw "Failed to cross-compile selfhost\main.blm to ELF64"
}

$hdr = [System.IO.File]::ReadAllBytes($elfBin)
if ($hdr.Length -lt 64 -or $hdr[0] -ne 0x7F -or $hdr[1] -ne 0x45 -or $hdr[2] -ne 0x4C -or $hdr[3] -ne 0x46 -or $hdr[4] -ne 2 -or [BitConverter]::ToUInt16($hdr, 18) -ne 62) {
    throw "Invalid ELF64 x86-64 magic/machine in $elfBin"
}

Get-ChildItem -File (Join-Path $project "std\*.blm") | ForEach-Object {
    Write-UnixFile $_.FullName (Join-Path $pkgRoot "std\$($_.Name)")
}
Get-ChildItem -File (Join-Path $project "selfhost\*.blm") | ForEach-Object {
    Write-UnixFile $_.FullName (Join-Path $pkgRoot "selfhost\$($_.Name)")
}
Get-ChildItem -File (Join-Path $project "examples\*.blm") | ForEach-Object {
    Write-UnixFile $_.FullName (Join-Path $pkgRoot "examples\$($_.Name)")
}

Write-UnixFile (Join-Path $project "README.md") (Join-Path $pkgRoot "README.md")
Write-UnixFile (Join-Path $project "DOCUMENTATION.md") (Join-Path $pkgRoot "DOCUMENTATION.md")
Write-UnixFile (Join-Path $project "site\index.html") (Join-Path $pkgRoot "site\index.html")
Write-UnixFile (Join-Path $here "install.sh") (Join-Path $pkgRoot "install.sh")
Write-UnixFile (Join-Path $here "uninstall.sh") (Join-Path $pkgRoot "uninstall.sh")

[System.IO.File]::WriteAllText((Join-Path $pkgRoot "version.txt"), "$Version`n", (New-Object System.Text.UTF8Encoding($false)))
[System.IO.File]::WriteAllText((Join-Path $pkgRoot "edition.txt"), "selfhost-linux-x86_64`n", (New-Object System.Text.UTF8Encoding($false)))

if (Test-Path $distArchive) { Remove-Item -Force $distArchive }
if (Test-Path $rootArchive) { Remove-Item -Force $rootArchive }

Push-Location $stageRoot
try {
    & tar.exe -czf $distArchive "blumscript"
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path $distArchive)) {
        throw "tar.exe failed creating $distArchive"
    }
} finally {
    Pop-Location
}

Copy-Item -Force $distArchive $rootArchive
Remove-Item -Recurse -Force $stageRoot

Write-Host "[package-linux] Created: $distArchive" -ForegroundColor Green
Write-Host "[package-linux] Copied : $rootArchive" -ForegroundColor Green
