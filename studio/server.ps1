param(
    [string]$Workspace = "",
    [int]$Port = 4173,
    [switch]$NoOpen,
    [switch]$Browser
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Web.Extensions

$script:StudioDir = [System.IO.Path]::GetFullPath($PSScriptRoot)
$defaultWs = [System.IO.Path]::GetFullPath((Split-Path -Parent $script:StudioDir))
if (-not $Workspace) { $Workspace = $defaultWs }
$script:WorkspaceRoot = [System.IO.Path]::GetFullPath($Workspace)

$script:SkipDirs = @(".git", "target", "dist", ".cargo", "__pycache__", "node_modules")
$script:SearchExts = @(".blm", ".md", ".txt", ".json", ".toml", ".ps1", ".sh", ".bat", ".cs", ".html", ".css", ".js", ".py", ".rs")
$script:Json = New-Object System.Web.Script.Serialization.JavaScriptSerializer
$script:Json.MaxJsonLength = 67108864

function Resolve-SafePath([string]$RelPath, [bool]$MustExist = $false) {
    $root = $script:WorkspaceRoot.TrimEnd('\', '/')
    $clean = ""
    if ($RelPath) { $clean = $RelPath.Trim().TrimStart('/', '\').Replace('/', '\') }
    $combined = if ($clean) { Join-Path $root $clean } else { $root }
    $full = [System.IO.Path]::GetFullPath($combined)
    $rootSlash = $root + "\"
    if ($full -ne $root -and -not $full.StartsWith($rootSlash, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw [System.UnauthorizedAccessException]::new("Path escapes active workspace")
    }
    if ($MustExist -and -not (Test-Path -LiteralPath $full)) {
        throw [System.IO.FileNotFoundException]::new("Not found: $RelPath")
    }
    return $full
}

function Get-RelPath([string]$FullPath) {
    $root = $script:WorkspaceRoot.TrimEnd('\', '/')
    if ($FullPath -ieq $root) { return "" }
    $rel = $FullPath.Substring($root.Length).TrimStart('\', '/')
    return $rel.Replace('\', '/')
}

function Find-Blumsc {
    $cands = @(
        (Join-Path $script:WorkspaceRoot "target\release\blumsc_self.exe"),
        (Join-Path $defaultWs "target\release\blumsc_self.exe"),
        (Join-Path $script:WorkspaceRoot "target\release\blumsc.exe"),
        (Join-Path $env:LOCALAPPDATA "BlumScript\bin\blumsc.exe")
    )
    foreach ($c in $cands) {
        if ($c -and (Test-Path -LiteralPath $c -PathType Leaf)) { return $c }
    }
    $cmd = Get-Command blumsc -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    return $null
}

function Get-BlumscVersion([string]$BinPath) {
    if (-not $BinPath) { return "not found" }
    try {
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = $BinPath
        $psi.Arguments = "--version --no-update"
        $psi.UseShellExecute = $false
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        $psi.CreateNoWindow = $true
        $p = [System.Diagnostics.Process]::Start($psi)
        $out = $p.StandardOutput.ReadToEnd()
        $err = $p.StandardError.ReadToEnd()
        $p.WaitForExit(3000) | Out-Null
        $v = ($out + $err).Trim()
        if ($v) { return $v }
    } catch {}
    return "unknown"
}

function Send-Bytes($Res, [int]$Status, [string]$ContentType, [byte[]]$Bytes) {
    $Res.StatusCode = $Status
    $Res.ContentType = $ContentType
    $Res.Headers["Cache-Control"] = "no-store"
    $Res.ContentLength64 = $Bytes.Length
    $Res.OutputStream.Write($Bytes, 0, $Bytes.Length)
    $Res.OutputStream.Close()
}

function Send-Json($Res, [int]$Status, $Obj) {
    $str = $Obj | ConvertTo-Json -Depth 10 -Compress
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($str)
    Send-Bytes $Res $Status "application/json; charset=utf-8" $bytes
}

function Parse-Query([string]$RawQuery) {
    $map = @{}
    if (-not $RawQuery) { return $map }
    $q = $RawQuery.TrimStart('?')
    foreach ($part in $q.Split('&')) {
        if (-not $part) { continue }
        $kv = $part.Split('=', 2)
        $k = [System.Uri]::UnescapeDataString($kv[0].Replace('+', ' '))
        $v = if ($kv.Length -gt 1) { [System.Uri]::UnescapeDataString($kv[1].Replace('+', ' ')) } else { "" }
        $map[$k] = $v
    }
    return $map
}

function Read-JsonBody($Req) {
    $sr = New-Object System.IO.StreamReader($Req.InputStream, [System.Text.Encoding]::UTF8)
    $raw = $sr.ReadToEnd()
    $sr.Close()
    if (-not $raw) { return @{} }
    return $script:Json.DeserializeObject($raw)
}

function Parse-Diagnostics([string]$Text) {
    $list = New-Object System.Collections.ArrayList
    $rx = [regex]'(?m)^(?:error:\s*)?(.+?):(\d+):\s*(.+)$'
    foreach ($m in $rx.Matches($Text)) {
        $f = $m.Groups[1].Value.Trim()
        try {
            $fp = [System.IO.Path]::GetFullPath((Join-Path $script:WorkspaceRoot $f))
            if (Test-Path -LiteralPath $f) { $fp = [System.IO.Path]::GetFullPath($f) }
            $rel = Get-RelPath $fp
        } catch {
            $rel = $f.Replace('\', '/')
        }
        $null = $list.Add(@{
            file = $rel
            line = [int]$m.Groups[2].Value
            message = $m.Groups[3].Value.Trim()
        })
    }
    return $list.ToArray()
}

function Open-IdeWindow([string]$Url, [bool]$PreferApp) {
    if ($PreferApp) {
        $edgePaths = @(
            (Get-Command msedge -ErrorAction SilentlyContinue | ForEach-Object { $_.Source }),
            "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            "C:\Program Files\Microsoft\Edge\Application\msedge.exe"
        )
        foreach ($ep in $edgePaths) {
            if ($ep -and (Test-Path -LiteralPath $ep)) {
                Start-Process -FilePath $ep -ArgumentList "--app=$Url", "--new-window" | Out-Null
                return
            }
        }
    }
    Start-Process $Url | Out-Null
}

function Get-FreePort([int]$Preferred) {
    foreach ($cand in @($Preferred, 0)) {
        try {
            $tl = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, $cand)
            $tl.Start()
            $p = ([System.Net.IPEndPoint]$tl.LocalEndpoint).Port
            $tl.Stop()
            return $p
        } catch {}
    }
    throw "No free port found"
}

$script:LspProc = $null
$script:LspReqId = 1
$script:LspDiags = @{}
$script:LspSynced = @{}

function Find-LspExe {
    $cands = @(
        (Join-Path $defaultWs "lsp\blumsc-lsp.exe"),
        (Join-Path $script:WorkspaceRoot "lsp\blumsc-lsp.exe"),
        (Join-Path $env:LOCALAPPDATA "BlumScript\bin\blumsc-lsp.exe")
    )
    foreach ($c in $cands) {
        if ($c -and (Test-Path -LiteralPath $c -PathType Leaf)) { return $c }
    }
    $cmd = Get-Command blumsc-lsp -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    return $null
}

function Write-LspFrame([System.IO.Stream]$Stream, $Obj) {
    $jsonStr = $Obj | ConvertTo-Json -Depth 12 -Compress
    $body = [System.Text.Encoding]::UTF8.GetBytes($jsonStr)
    $hdr = [System.Text.Encoding]::ASCII.GetBytes("Content-Length: $($body.Length)`r`n`r`n")
    $Stream.Write($hdr, 0, $hdr.Length)
    $Stream.Write($body, 0, $body.Length)
    $Stream.Flush()
}

function Read-LspFrame([System.IO.Stream]$Stream) {
    $hdrBytes = New-Object System.Collections.Generic.List[byte]
    $st = 0
    while ($true) {
        $b = $Stream.ReadByte()
        if ($b -lt 0) { return $null }
        $hdrBytes.Add([byte]$b)
        if ($b -eq 13 -and ($st -eq 0 -or $st -eq 2)) { $st++ }
        elseif ($b -eq 10 -and ($st -eq 1 -or $st -eq 3)) {
            $st++
            if ($st -eq 4) { break }
        } else { $st = 0 }
    }
    $hdrTxt = [System.Text.Encoding]::ASCII.GetString($hdrBytes.ToArray())
    $len = -1
    foreach ($ln in ($hdrTxt -split "`r`n")) {
        if ($ln -match '^\s*Content-Length\s*:\s*(\d+)') { $len = [int]$Matches[1]; break }
    }
    if ($len -lt 0) { return $null }
    $buf = New-Object byte[] $len
    $read = 0
    while ($read -lt $len) {
        $n = $Stream.Read($buf, $read, $len - $read)
        if ($n -le 0) { return $null }
        $read += $n
    }
    $txt = [System.Text.Encoding]::UTF8.GetString($buf)
    return $script:Json.DeserializeObject($txt)
}

function Ensure-LspStarted {
    if ($script:LspProc -and -not $script:LspProc.HasExited) { return $true }
    $lspExe = Find-LspExe
    if (-not $lspExe) { return $false }
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $lspExe
    $blum = Find-Blumsc
    if ($blum) { $psi.Arguments = "--blumsc `"$blum`"" }
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $script:LspProc = [System.Diagnostics.Process]::Start($psi)
    $script:LspSynced = @{}
    $script:LspDiags = @{}
    $id = $script:LspReqId++
    $wsUri = ([System.Uri]$script:WorkspaceRoot).AbsoluteUri
    Write-LspFrame $script:LspProc.StandardInput.BaseStream @{
        jsonrpc = "2.0"; id = $id; method = "initialize"
        params = @{ processId = $PID; rootUri = $wsUri; capabilities = @{} }
    }
    $null = Wait-LspResponse $id
    Write-LspFrame $script:LspProc.StandardInput.BaseStream @{
        jsonrpc = "2.0"; method = "initialized"; params = @{}
    }
    return $true
}

function Wait-LspResponse([int]$TargetId) {
    $outStream = $script:LspProc.StandardOutput.BaseStream
    while ($true) {
        $msg = Read-LspFrame $outStream
        if ($null -eq $msg) { return $null }
        if ($msg.ContainsKey("method") -and $msg["method"] -eq "textDocument/publishDiagnostics") {
            $p = $msg["params"]
            if ($p) {
                $u = [string]$p["uri"]
                $ds = New-Object System.Collections.ArrayList
                foreach ($d in @($p["diagnostics"])) {
                    $ln = 1
                    if ($d["range"] -and $d["range"]["start"]) { $ln = [int]$d["range"]["start"]["line"] + 1 }
                    $null = $ds.Add(@{ file = (Get-RelPathFromUri $u); line = $ln; message = [string]$d["message"] })
                }
                $script:LspDiags[$u] = $ds.ToArray()
            }
            continue
        }
        if ($msg.ContainsKey("id") -and [int]$msg["id"] -eq $TargetId) {
            return $msg
        }
    }
}

function Get-RelPathFromUri([string]$UriStr) {
    try {
        $local = ([System.Uri]$UriStr).LocalPath
        return Get-RelPath $local
    } catch { return $UriStr }
}

$actualPort = Get-FreePort $Port
$prefix = "http://127.0.0.1:$actualPort/"
$listener = New-Object System.Net.HttpListener
$listener.Prefixes.Add($prefix)
$listener.Start()

Write-Host "BlumStudio running at $prefix"
Write-Host "Workspace: $script:WorkspaceRoot"
Write-Host "Press Ctrl+C to stop."

if (-not $NoOpen) {
    Open-IdeWindow $prefix (-not $Browser)
}

try {
    while ($listener.IsListening) {
        $ctx = $listener.GetContext()
        $req = $ctx.Request
        $res = $ctx.Response
        try {
            $path = $req.Url.AbsolutePath
            $qs = Parse-Query $req.Url.Query

            if ($req.HttpMethod -eq "GET") {
                if ($path -eq "/api/info") {
                    $b = Find-Blumsc
                    Send-Json $res 200 @{
                        workspace = $script:WorkspaceRoot
                        workspaceName = (Split-Path -Leaf $script:WorkspaceRoot)
                        blumscPath = $b
                        blumscVersion = (Get-BlumscVersion $b)
                        lspAvailable = [bool](Find-LspExe)
                        platform = "win32"
                    }
                    continue
                }
                if ($path -eq "/api/tree") {
                    $rel = $qs["path"]
                    $showHidden = ($qs["showHidden"] -eq "1")
                    $dir = Resolve-SafePath $rel $true
                    if (-not (Test-Path -LiteralPath $dir -PathType Container)) {
                        Send-Json $res 400 @{ error = "Not a directory" }; continue
                    }
                    $items = Get-ChildItem -LiteralPath $dir -Force -ErrorAction SilentlyContinue | Where-Object {
                        $n = $_.Name
                        $n -and -not $n.Contains(':') -and ($showHidden -or (-not ($script:SkipDirs -contains $n) -and (-not $n.StartsWith(".") -or $n -eq ".gitignore")))
                    } | Sort-Object @{Expression={-not $_.PSIsContainer}}, Name
                    $entries = New-Object System.Collections.ArrayList
                    foreach ($it in $items) {
                        $null = $entries.Add(@{
                            name = $it.Name
                            relPath = (Get-RelPath $it.FullName)
                            isDir = [bool]$it.PSIsContainer
                            size = if ($it.PSIsContainer) { 0 } else { [int64]$it.Length }
                            ext = if ($it.PSIsContainer) { "" } else { $it.Extension.ToLowerInvariant() }
                        })
                    }
                    Send-Json $res 200 @{
                        path = if ($rel) { $rel.Replace('\', '/') } else { "" }
                        entries = @($entries.ToArray())
                    }
                    continue
                }
                if ($path -eq "/api/file") {
                    $rel = $qs["path"]
                    $f = Resolve-SafePath $rel $true
                    if (Test-Path -LiteralPath $f -PathType Container) {
                        Send-Json $res 400 @{ error = "Cannot open directory" }; continue
                    }
                    $bytes = [System.IO.File]::ReadAllBytes($f)
                    $checkLen = [Math]::Min(4096, $bytes.Length)
                    $isBin = $false
                    for ($bi = 0; $bi -lt $checkLen; $bi++) {
                        if ($bytes[$bi] -eq 0) { $isBin = $true; break }
                    }
                    $txt = if ($isBin) { "" } else { [System.Text.Encoding]::UTF8.GetString($bytes) }
                    $fi = Get-Item -LiteralPath $f
                    Send-Json $res 200 @{
                        relPath = (Get-RelPath $f)
                        name = $fi.Name
                        size = [int64]$fi.Length
                        mtime = $fi.LastWriteTimeUtc.ToString("o")
                        isBinary = $isBin
                        content = $txt
                    }
                    continue
                }
                if ($path -eq "/api/search") {
                    $q = ($qs["q"] + "").Trim()
                    if (-not $q) { Send-Json $res 200 @{ matches = @() }; continue }
                    $matches = New-Object System.Collections.ArrayList
                    $trunc = $false
                    $files = Get-ChildItem -LiteralPath $script:WorkspaceRoot -Recurse -File -ErrorAction SilentlyContinue | Where-Object {
                        $fp = $_.FullName
                        $okExt = $script:SearchExts -contains $_.Extension.ToLowerInvariant()
                        if (-not $okExt) { return $false }
                        $relParts = (Get-RelPath $fp).Split('/')
                        foreach ($p in $relParts) {
                            if ($script:SkipDirs -contains $p -or ($p.StartsWith(".") -and $p -ne ".gitignore")) { return $false }
                        }
                        return ($_.Length -le 512000)
                    }
                    foreach ($f in $files) {
                        try {
                            $lines = [System.IO.File]::ReadAllLines($f.FullName, [System.Text.Encoding]::UTF8)
                            for ($li = 0; $li -lt $lines.Length; $li++) {
                                if ($lines[$li].IndexOf($q, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) {
                                    $t = $lines[$li].Trim()
                                    if ($t.Length -gt 180) { $t = $t.Substring(0, 180) }
                                    $null = $matches.Add(@{
                                        file = (Get-RelPath $f.FullName)
                                        line = ($li + 1)
                                        text = $t
                                    })
                                    if ($matches.Count -ge 200) { $trunc = $true; break }
                                }
                            }
                        } catch {}
                        if ($trunc) { break }
                    }
                    Send-Json $res 200 @{ matches = @($matches.ToArray()); truncated = $trunc }
                    continue
                }

                # Static serving
                $clean = $path.TrimStart('/')
                if (-not $clean) { $clean = "index.html" }
                $staticFile = [System.IO.Path]::GetFullPath((Join-Path $script:StudioDir $clean.Replace('/', '\')))
                if (-not $staticFile.StartsWith($script:StudioDir + "\", [System.StringComparison]::OrdinalIgnoreCase) -or -not (Test-Path -LiteralPath $staticFile -PathType Leaf)) {
                    Send-Json $res 404 @{ error = "Not found" }; continue
                }
                $ext = [System.IO.Path]::GetExtension($staticFile).ToLowerInvariant()
                $ct = switch ($ext) {
                    ".html" { "text/html; charset=utf-8" }
                    ".css"  { "text/css; charset=utf-8" }
                    ".js"   { "application/javascript; charset=utf-8" }
                    ".json" { "application/json; charset=utf-8" }
                    default { "application/octet-stream" }
                }
                Send-Bytes $res 200 $ct ([System.IO.File]::ReadAllBytes($staticFile))
                continue
            }

            if ($req.HttpMethod -eq "POST") {
                $body = Read-JsonBody $req

                if ($path -eq "/api/workspace") {
                    $newWs = [System.IO.Path]::GetFullPath($body["path"])
                    if (-not (Test-Path -LiteralPath $newWs -PathType Container)) {
                        Send-Json $res 400 @{ error = "Not a directory: $newWs" }; continue
                    }
                    $script:WorkspaceRoot = $newWs
                    $b = Find-Blumsc
                    Send-Json $res 200 @{
                        ok = $true
                        workspace = $script:WorkspaceRoot
                        workspaceName = (Split-Path -Leaf $script:WorkspaceRoot)
                        blumscPath = $b
                        blumscVersion = (Get-BlumscVersion $b)
                    }
                    continue
                }
                if ($path -eq "/api/file") {
                    $target = Resolve-SafePath $body["path"] $false
                    $parent = Split-Path -Parent $target
                    if (-not (Test-Path -LiteralPath $parent)) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
                    $content = [string]$body["content"]
                    [System.IO.File]::WriteAllText($target, ($content -replace "`r`n", "`n"), (New-Object System.Text.UTF8Encoding($false)))
                    $fi = Get-Item -LiteralPath $target
                    Send-Json $res 200 @{ ok = $true; relPath = (Get-RelPath $target); size = [int64]$fi.Length; mtime = $fi.LastWriteTimeUtc.ToString("o") }
                    continue
                }
                if ($path -eq "/api/fs/create") {
                    $parentRel = [string]$body["parentPath"]
                    $name = ([string]$body["name"]).Trim()
                    $kind = if ($body["kind"]) { [string]$body["kind"] } else { "file" }
                    if (-not $name -or $name.Contains('/') -or $name.Contains('\') -or $name -eq "." -or $name -eq "..") {
                        Send-Json $res 400 @{ error = "Invalid name" }; continue
                    }
                    $null = Resolve-SafePath $parentRel $true
                    $newRel = if ($parentRel) { "$parentRel/$name" } else { $name }
                    $target = Resolve-SafePath $newRel $false
                    if (Test-Path -LiteralPath $target) {
                        Send-Json $res 409 @{ error = "Already exists: $name" }; continue
                    }
                    if ($kind -eq "dir") {
                        New-Item -ItemType Directory -Force -Path $target | Out-Null
                    } else {
                        $starter = if ($body.ContainsKey("content") -and $null -ne $body["content"]) { [string]$body["content"] }
                        elseif ($name.ToLowerInvariant().EndsWith(".blm")) {
                            "func main() -> int {`n    print(`"Hello from $name!`");`n    return 0;`n}`n"
                        } else { "" }
                        [System.IO.File]::WriteAllText($target, $starter, (New-Object System.Text.UTF8Encoding($false)))
                    }
                    Send-Json $res 200 @{ ok = $true; relPath = (Get-RelPath $target); isDir = ($kind -eq "dir") }
                    continue
                }
                if ($path -eq "/api/fs/rename") {
                    $src = Resolve-SafePath $body["path"] $true
                    $newName = ([string]$body["newName"]).Trim()
                    if (-not $newName -or $newName.Contains('/') -or $newName.Contains('\')) {
                        Send-Json $res 400 @{ error = "Invalid newName" }; continue
                    }
                    $dst = Join-Path (Split-Path -Parent $src) $newName
                    $null = Resolve-SafePath (Get-RelPath $dst) $false
                    if (Test-Path -LiteralPath $dst) {
                        Send-Json $res 409 @{ error = "Already exists: $newName" }; continue
                    }
                    Move-Item -LiteralPath $src -Destination $dst
                    Send-Json $res 200 @{ ok = $true; relPath = (Get-RelPath $dst) }
                    continue
                }
                if ($path -eq "/api/fs/delete") {
                    $rel = [string]$body["path"]
                    if (-not $rel) { Send-Json $res 400 @{ error = "Cannot delete workspace root" }; continue }
                    $target = Resolve-SafePath $rel $true
                    Remove-Item -LiteralPath $target -Recurse -Force
                    Send-Json $res 200 @{ ok = $true }
                    continue
                }
                if ($path -eq "/api/run") {
                    $blumsc = Find-Blumsc
                    if (-not $blumsc) { Send-Json $res 500 @{ error = "blumsc compiler not found" }; continue }
                    $action = if ($body["action"]) { [string]$body["action"] } else { "run" }
                    $rel = [string]$body["path"]
                    $hasContent = $body.ContainsKey("content") -and $null -ne $body["content"]
                    $content = if ($hasContent) { [string]$body["content"] } else { "" }
                    $argsStr = ([string]$body["args"]).Trim()

                    $tmpDir = $null
                    $targetFile = $null
                    if ($rel) {
                        $targetFile = Resolve-SafePath $rel $false
                        if ($hasContent) {
                            $pdir = Split-Path -Parent $targetFile
                            if (-not (Test-Path -LiteralPath $pdir)) { New-Item -ItemType Directory -Force -Path $pdir | Out-Null }
                            [System.IO.File]::WriteAllText($targetFile, ($content -replace "`r`n", "`n"), (New-Object System.Text.UTF8Encoding($false)))
                        } elseif (-not (Test-Path -LiteralPath $targetFile -PathType Leaf)) {
                            Send-Json $res 404 @{ error = "File not found: $rel" }; continue
                        }
                    } else {
                        $tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("blumstudio_" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
                        New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
                        $targetFile = Join-Path $tmpDir "scratch.blm"
                        [System.IO.File]::WriteAllText($targetFile, ($content -replace "`r`n", "`n"), (New-Object System.Text.UTF8Encoding($false)))
                    }

                    try {
                        $cliArgs = New-Object System.Collections.ArrayList
                        $builtPath = ""
                        switch ($action) {
                            "run" {
                                $null = $cliArgs.AddRange(@("run", $targetFile, "--no-update"))
                                if ($argsStr) { $null = $cliArgs.Add("--"); foreach ($a in ($argsStr -split '\s+')) { $null = $cliArgs.Add($a) } }
                            }
                            "run_noir" {
                                $null = $cliArgs.AddRange(@("run", $targetFile, "--no-ir", "--no-update"))
                                if ($argsStr) { $null = $cliArgs.Add("--"); foreach ($a in ($argsStr -split '\s+')) { $null = $cliArgs.Add($a) } }
                            }
                            "check" { $null = $cliArgs.AddRange(@("check", $targetFile, "--no-update")) }
                            "build" {
                                $outF = [System.IO.Path]::ChangeExtension($targetFile, ".exe")
                                $builtPath = $outF
                                $null = $cliArgs.AddRange(@("build", $targetFile, "-o", $outF, "--no-update"))
                            }
                            "build_elf" {
                                $outF = [System.IO.Path]::ChangeExtension($targetFile, ".elf")
                                $builtPath = $outF
                                $null = $cliArgs.AddRange(@("build", $targetFile, "--format", "elf", "-o", $outF, "--no-update"))
                            }
                            "obj" {
                                $outF = [System.IO.Path]::ChangeExtension($targetFile, ".obj")
                                $builtPath = $outF
                                $null = $cliArgs.AddRange(@("obj", $targetFile, "-o", $outF, "--no-update"))
                            }
                            "hex"    { $null = $cliArgs.AddRange(@("hex", $targetFile, "--no-update")) }
                            "tokens" { $null = $cliArgs.AddRange(@("tokens", $targetFile, "--no-update")) }
                            "ast"    { $null = $cliArgs.AddRange(@("ast", $targetFile, "--no-update")) }
                            default  { Send-Json $res 400 @{ error = "Unknown action: $action" }; continue }
                        }

                        $quotedArgs = ($cliArgs | ForEach-Object { '"' + $_.Replace('"', '\"') + '"' }) -join ' '
                        $psi = New-Object System.Diagnostics.ProcessStartInfo
                        $psi.FileName = $blumsc
                        $psi.Arguments = $quotedArgs
                        $psi.WorkingDirectory = $script:WorkspaceRoot
                        $psi.UseShellExecute = $false
                        $psi.RedirectStandardOutput = $true
                        $psi.RedirectStandardError = $true
                        $psi.CreateNoWindow = $true
                        $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
                        $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
                        $psi.EnvironmentVariables["BLUMSC_NO_UPDATE"] = "1"

                        $sw = [System.Diagnostics.Stopwatch]::StartNew()
                        $p = [System.Diagnostics.Process]::Start($psi)
                        $outTask = $p.StandardOutput.ReadToEndAsync()
                        $errTask = $p.StandardError.ReadToEndAsync()
                        $finished = $p.WaitForExit(20000)
                        $sw.Stop()
                        if (-not $finished) {
                            try { $p.Kill() } catch {}
                            Send-Json $res 200 @{
                                ok = $false; exitCode = -1; command = "$blumsc $quotedArgs"
                                stdout = ""; stderr = "Execution timed out (20s limit)."
                                elapsedMs = 20000.0; diagnostics = @(); builtPath = ""
                            }
                            continue
                        }
                        $stdout = $outTask.Result
                        $stderr = $errTask.Result
                        $diags = @(Parse-Diagnostics ($stdout + "`n" + $stderr))
                        Send-Json $res 200 @{
                            ok = ($p.ExitCode -eq 0)
                            exitCode = $p.ExitCode
                            command = "blumsc " + ($cliArgs -join " ")
                            stdout = $stdout
                            stderr = $stderr
                            elapsedMs = [Math]::Round($sw.Elapsed.TotalMilliseconds, 2)
                            diagnostics = @($diags)
                            builtPath = $builtPath
                        }
                    } finally {
                        if ($tmpDir -and (Test-Path -LiteralPath $tmpDir)) {
                            Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
                        }
                    }
                    continue
                }

                if ($path -eq "/api/lsp") {
                    if (-not (Ensure-LspStarted)) {
                        Send-Json $res 500 @{ error = "blumsc-lsp.exe not found" }; continue
                    }
                    $act = [string]$body["action"]
                    $rel = [string]$body["path"]
                    $content = [string]$body["content"]
                    $line = if ($body.ContainsKey("line")) { [int]$body["line"] } else { 0 }
                    $ch = if ($body.ContainsKey("character")) { [int]$body["character"] } else { 0 }
                    $absFile = if ($rel) { Resolve-SafePath $rel $false } else { Join-Path $script:WorkspaceRoot "scratch.blm" }
                    $docUri = ([System.Uri]$absFile).AbsoluteUri
                    $inStream = $script:LspProc.StandardInput.BaseStream

                    if (-not $script:LspSynced.ContainsKey($docUri)) {
                        $script:LspSynced[$docUri] = 1
                        Write-LspFrame $inStream @{
                            jsonrpc = "2.0"; method = "textDocument/didOpen"
                            params = @{ textDocument = @{ uri = $docUri; languageId = "blumscript"; version = 1; text = $content } }
                        }
                    } elseif ($act -eq "sync" -or $body["sync"]) {
                        $ver = [int]$script:LspSynced[$docUri] + 1
                        $script:LspSynced[$docUri] = $ver
                        Write-LspFrame $inStream @{
                            jsonrpc = "2.0"; method = "textDocument/didChange"
                            params = @{
                                textDocument = @{ uri = $docUri; version = $ver }
                                contentChanges = @(@{ text = $content })
                            }
                        }
                    }

                    if ($act -eq "sync") {
                        $id = $script:LspReqId++
                        Write-LspFrame $inStream @{
                            jsonrpc = "2.0"; id = $id; method = "textDocument/documentSymbol"
                            params = @{ textDocument = @{ uri = $docUri } }
                        }
                        $resp = Wait-LspResponse $id
                        $diags = if ($script:LspDiags.ContainsKey($docUri)) { @($script:LspDiags[$docUri]) } else { @() }
                        $syms = if ($resp -and $resp["result"]) { @($resp["result"]) } else { @() }
                        Send-Json $res 200 @{ ok = $true; diagnostics = @($diags); symbols = @($syms) }
                        continue
                    }

                    $lspMethod = switch ($act) {
                        "completion" { "textDocument/completion" }
                        "hover"      { "textDocument/hover" }
                        "definition" { "textDocument/definition" }
                        "symbols"    { "textDocument/documentSymbol" }
                        "signature"  { "textDocument/signatureHelp" }
                        default      { $null }
                    }
                    if (-not $lspMethod) { Send-Json $res 400 @{ error = "Unknown LSP action: $act" }; continue }

                    $id = $script:LspReqId++
                    $lspParams = if ($act -eq "symbols") {
                        @{ textDocument = @{ uri = $docUri } }
                    } else {
                        @{ textDocument = @{ uri = $docUri }; position = @{ line = $line; character = $ch } }
                    }
                    Write-LspFrame $inStream @{ jsonrpc = "2.0"; id = $id; method = $lspMethod; params = $lspParams }
                    $resp = Wait-LspResponse $id
                    $result = if ($resp) { $resp["result"] } else { $null }
                    if ($act -eq "definition" -and $result -and $result["uri"]) {
                        $result["relPath"] = Get-RelPathFromUri ([string]$result["uri"])
                    }
                    Send-Json $res 200 @{ ok = $true; result = $result }
                    continue
                }
            }
            Send-Json $res 404 @{ error = "Not found" }
        } catch [System.UnauthorizedAccessException] {
            Send-Json $res 403 @{ error = $_.Exception.Message }
        } catch [System.IO.FileNotFoundException] {
            Send-Json $res 404 @{ error = $_.Exception.Message }
        } catch {
            Send-Json $res 500 @{ error = $_.Exception.Message }
        }
    }
} finally {
    if ($script:LspProc -and -not $script:LspProc.HasExited) {
        try { $script:LspProc.Kill() } catch {}
    }
    if ($listener.IsListening) { $listener.Stop() }
    $listener.Close()
}
