#!/usr/bin/env python3
"""BlumStudio Local IDE Backend Server (zero external dependencies)."""

from __future__ import annotations

import argparse
import json
import mimetypes
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

STUDIO_DIR = Path(__file__).resolve().parent
DEFAULT_WORKSPACE = STUDIO_DIR.parent
SKIP_DIRS = {".git", "target", "dist", ".cargo", "__pycache__", "node_modules"}
SEARCHABLE_EXTS = {
    ".blm", ".md", ".txt", ".json", ".toml", ".ps1", ".sh", ".bat", ".cs", ".html", ".css", ".js", ".py", ".rs"
}
DIAG_RE = re.compile(r"^(?:error:\s*)?(.+?):(\d+):\s*(.+)$", re.MULTILINE)


class StudioState:
    def __init__(self, workspace: Path) -> None:
        self.lock = threading.Lock()
        self.workspace = workspace.resolve()

    def set_workspace(self, new_root: Path) -> None:
        resolved = new_root.resolve()
        if not resolved.is_dir():
            raise ValueError(f"Not a directory: {new_root}")
        with self.lock:
            self.workspace = resolved

    def get_workspace(self) -> Path:
        with self.lock:
            return self.workspace

    def resolve_safe(self, raw_path: str, must_exist: bool = False) -> Path:
        root = self.get_workspace()
        cleaned = (raw_path or "").strip().lstrip("/\\")
        target = (root / cleaned).resolve() if cleaned else root
        if os.path.commonpath([str(root), str(target)]) != str(root):
            raise PermissionError("Path escapes active workspace")
        if must_exist and not target.exists():
            raise FileNotFoundError(f"Not found: {cleaned or '.'}")
        return target


STATE = StudioState(DEFAULT_WORKSPACE)


def find_blumsc(workspace: Path) -> str | None:
    """Locate the best available blumsc compiler binary."""
    exe_names = ["blumsc_self.exe", "blumsc.exe"] if os.name == "nt" else ["blumsc"]
    candidates: list[Path] = []
    for name in exe_names:
        candidates.append(workspace / "target" / "release" / name)
        candidates.append(DEFAULT_WORKSPACE / "target" / "release" / name)
    if os.name == "nt":
        local_app = os.environ.get("LOCALAPPDATA", "")
        if local_app:
            candidates.append(Path(local_app) / "BlumScript" / "bin" / "blumsc.exe")
    else:
        candidates.append(Path.home() / ".local" / "bin" / "blumsc")
        candidates.append(Path.home() / ".local" / "share" / "blumscript" / "bin" / "blumsc")

    for c in candidates:
        if c.is_file():
            return str(c)

    for cmd in ("blumsc", "blumsc.exe"):
        found = shutil.which(cmd)
        if found:
            return found
    return None


def get_blumsc_version(blumsc_path: str | None) -> str:
    if not blumsc_path:
        return "not found"
    try:
        res = subprocess.run(
            [blumsc_path, "--version", "--no-update"],
            capture_output=True,
            text=True,
            timeout=3,
        )
        out = (res.stdout or res.stderr or "").strip()
        return out or "unknown"
    except Exception:
        return "unknown"


def parse_diagnostics(text: str, workspace: Path) -> list[dict[str, Any]]:
    diags: list[dict[str, Any]] = []
    for m in DIAG_RE.finditer(text or ""):
        raw_file, line_str, msg = m.group(1).strip(), m.group(2), m.group(3).strip()
        try:
            rel = str(Path(raw_file).resolve().relative_to(workspace)).replace("\\", "/")
        except Exception:
            rel = raw_file.replace("\\", "/")
        diags.append({"file": rel, "line": int(line_str), "message": msg})
    return diags


def list_directory(target: Path, workspace: Path, show_hidden: bool = False) -> list[dict[str, Any]]:
    entries: list[dict[str, Any]] = []
    with os.scandir(target) as it:
        for entry in it:
            name = entry.name
            if not show_hidden and (name in SKIP_DIRS or (name.startswith(".") and name != ".gitignore")):
                continue
            is_dir = entry.is_dir(follow_symlinks=False)
            try:
                stat = entry.stat(follow_symlinks=False)
                size = 0 if is_dir else stat.st_size
            except OSError:
                size = 0
            rel = str(Path(entry.path).resolve().relative_to(workspace)).replace("\\", "/")
            entries.append({
                "name": name,
                "relPath": rel,
                "isDir": is_dir,
                "size": size,
                "ext": "" if is_dir else Path(name).suffix.lower(),
            })
    entries.sort(key=lambda e: (not e["isDir"], e["name"].lower()))
    return entries


class StudioHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, format: str, *args: Any) -> None:
        pass

    def _send_json(self, status: int, payload: Any) -> None:
        data = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)

    def _read_json(self) -> dict[str, Any]:
        length = int(self.headers.get("Content-Length", "0") or "0")
        raw = self.rfile.read(length) if length > 0 else b"{}"
        return json.loads(raw.decode("utf-8"))

    def _serve_static(self, rel_path: str) -> None:
        clean = rel_path.lstrip("/") or "index.html"
        target = (STUDIO_DIR / clean).resolve()
        if os.path.commonpath([str(STUDIO_DIR), str(target)]) != str(STUDIO_DIR) or not target.is_file():
            self.send_error(HTTPStatus.NOT_FOUND, "Not found")
            return
        ctype, _ = mimetypes.guess_type(str(target))
        if target.suffix == ".js":
            ctype = "application/javascript; charset=utf-8"
        elif target.suffix == ".css":
            ctype = "text/css; charset=utf-8"
        elif target.suffix == ".html":
            ctype = "text/html; charset=utf-8"
        data = target.read_bytes()
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", ctype or "application/octet-stream")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self) -> None:
        parsed = urllib.parse.urlparse(self.path)
        qs = urllib.parse.parse_qs(parsed.query)

        try:
            if parsed.path == "/api/info":
                ws = STATE.get_workspace()
                blumsc = find_blumsc(ws)
                self._send_json(200, {
                    "workspace": str(ws),
                    "workspaceName": ws.name or str(ws),
                    "blumscPath": blumsc,
                    "blumscVersion": get_blumsc_version(blumsc),
                    "platform": sys.platform,
                })
                return

            if parsed.path == "/api/tree":
                ws = STATE.get_workspace()
                rel = qs.get("path", [""])[0]
                show_hidden = qs.get("showHidden", ["0"])[0] == "1"
                target = STATE.resolve_safe(rel, must_exist=True)
                if not target.is_dir():
                    self._send_json(400, {"error": "Not a directory"})
                    return
                self._send_json(200, {
                    "path": rel.replace("\\", "/"),
                    "entries": list_directory(target, ws, show_hidden=show_hidden),
                })
                return

            if parsed.path == "/api/file":
                ws = STATE.get_workspace()
                rel = qs.get("path", [""])[0]
                target = STATE.resolve_safe(rel, must_exist=True)
                if target.is_dir():
                    self._send_json(400, {"error": "Cannot open directory as file"})
                    return
                raw = target.read_bytes()
                is_binary = b"\x00" in raw[:4096]
                text = "" if is_binary else raw.decode("utf-8", errors="replace")
                st = target.stat()
                self._send_json(200, {
                    "relPath": str(target.relative_to(ws)).replace("\\", "/"),
                    "name": target.name,
                    "size": st.st_size,
                    "mtime": st.st_mtime,
                    "isBinary": is_binary,
                    "content": text,
                })
                return

            if parsed.path == "/api/search":
                ws = STATE.get_workspace()
                query = (qs.get("q", [""])[0] or "").strip()
                if not query:
                    self._send_json(200, {"matches": []})
                    return
                ql = query.lower()
                matches: list[dict[str, Any]] = []
                for root, dirs, files in os.walk(ws):
                    dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS and not d.startswith("."))
                    for fname in sorted(files):
                        ext = Path(fname).suffix.lower()
                        if ext not in SEARCHABLE_EXTS:
                            continue
                        fpath = Path(root) / fname
                        try:
                            if fpath.stat().st_size > 512_000:
                                continue
                            with fpath.open("r", encoding="utf-8", errors="ignore") as f:
                                for idx, line in enumerate(f, 1):
                                    if ql in line.lower():
                                        rel = str(fpath.relative_to(ws)).replace("\\", "/")
                                        matches.append({
                                            "file": rel,
                                            "line": idx,
                                            "text": line.strip()[:180],
                                        })
                                        if len(matches) >= 200:
                                            self._send_json(200, {"matches": matches, "truncated": True})
                                            return
                        except OSError:
                            continue
                self._send_json(200, {"matches": matches, "truncated": False})
                return

            self._serve_static(parsed.path)
        except PermissionError as exc:
            self._send_json(403, {"error": str(exc)})
        except FileNotFoundError as exc:
            self._send_json(404, {"error": str(exc)})
        except Exception as exc:
            self._send_json(500, {"error": str(exc)})

    def do_POST(self) -> None:
        parsed = urllib.parse.urlparse(self.path)
        try:
            body = self._read_json()

            if parsed.path == "/api/workspace":
                new_ws = Path(body.get("path", "")).expanduser()
                STATE.set_workspace(new_ws)
                ws = STATE.get_workspace()
                blumsc = find_blumsc(ws)
                self._send_json(200, {
                    "ok": True,
                    "workspace": str(ws),
                    "workspaceName": ws.name or str(ws),
                    "blumscPath": blumsc,
                    "blumscVersion": get_blumsc_version(blumsc),
                })
                return

            if parsed.path == "/api/file":
                ws = STATE.get_workspace()
                rel = body.get("path", "")
                content = body.get("content", "")
                target = STATE.resolve_safe(rel, must_exist=False)
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(content, encoding="utf-8", newline="\n")
                st = target.stat()
                self._send_json(200, {
                    "ok": True,
                    "relPath": str(target.relative_to(ws)).replace("\\", "/"),
                    "size": st.st_size,
                    "mtime": st.st_mtime,
                })
                return

            if parsed.path == "/api/fs/create":
                ws = STATE.get_workspace()
                parent_rel = body.get("parentPath", "")
                name = (body.get("name", "") or "").strip()
                kind = body.get("kind", "file")
                if not name or "/" in name or "\\" in name or name in (".", ".."):
                    self._send_json(400, {"error": "Invalid name"})
                    return
                parent = STATE.resolve_safe(parent_rel, must_exist=True)
                target = STATE.resolve_safe(
                    str((Path(parent_rel) / name) if parent_rel else name),
                    must_exist=False,
                )
                if target.exists():
                    self._send_json(409, {"error": f"Already exists: {name}"})
                    return
                if kind == "dir":
                    target.mkdir(parents=True, exist_ok=False)
                else:
                    starter = body.get("content")
                    if starter is None:
                        if target.suffix.lower() == ".blm":
                            starter = (
                                "func main() -> int {\n"
                                f"    print(\"Hello from {target.name}!\");\n"
                                "    return 0;\n"
                                "}\n"
                            )
                        else:
                            starter = ""
                    target.write_text(starter, encoding="utf-8", newline="\n")
                rel = str(target.relative_to(ws)).replace("\\", "/")
                self._send_json(200, {"ok": True, "relPath": rel, "isDir": kind == "dir"})
                return

            if parsed.path == "/api/fs/rename":
                ws = STATE.get_workspace()
                old_rel = body.get("path", "")
                new_name = (body.get("newName", "") or "").strip()
                if not new_name or "/" in new_name or "\\" in new_name:
                    self._send_json(400, {"error": "Invalid newName"})
                    return
                src = STATE.resolve_safe(old_rel, must_exist=True)
                dst = src.parent / new_name
                if os.path.commonpath([str(ws), str(dst.resolve())]) != str(ws):
                    raise PermissionError("Path escapes workspace")
                if dst.exists():
                    self._send_json(409, {"error": f"Target already exists: {new_name}"})
                    return
                src.rename(dst)
                self._send_json(200, {
                    "ok": True,
                    "relPath": str(dst.relative_to(ws)).replace("\\", "/"),
                })
                return

            if parsed.path == "/api/fs/delete":
                rel = body.get("path", "")
                if not rel:
                    self._send_json(400, {"error": "Cannot delete workspace root"})
                    return
                target = STATE.resolve_safe(rel, must_exist=True)
                if target.is_dir():
                    shutil.rmtree(target)
                else:
                    target.unlink()
                self._send_json(200, {"ok": True})
                return

            if parsed.path == "/api/run":
                ws = STATE.get_workspace()
                blumsc = find_blumsc(ws)
                if not blumsc:
                    self._send_json(500, {"error": "blumsc compiler binary not found"})
                    return
                action = body.get("action", "run")
                rel = body.get("path", "")
                content = body.get("content")
                args_str = (body.get("args", "") or "").strip()

                temp_dir_obj = None
                target_file: Path
                if rel:
                    target_file = STATE.resolve_safe(rel, must_exist=False)
                    if content is not None:
                        target_file.parent.mkdir(parents=True, exist_ok=True)
                        target_file.write_text(content, encoding="utf-8", newline="\n")
                    elif not target_file.is_file():
                        self._send_json(404, {"error": f"File not found: {rel}"})
                        return
                else:
                    temp_dir_obj = tempfile.TemporaryDirectory(prefix="blumstudio_")
                    target_file = Path(temp_dir_obj.name) / "scratch.blm"
                    target_file.write_text(content or "", encoding="utf-8", newline="\n")

                try:
                    cmd: list[str] = [blumsc]
                    built_path = ""
                    if action == "run":
                        cmd += ["run", str(target_file), "--no-update"]
                        if args_str:
                            cmd += ["--"] + args_str.split()
                    elif action == "run_noir":
                        cmd += ["run", str(target_file), "--no-ir", "--no-update"]
                        if args_str:
                            cmd += ["--"] + args_str.split()
                    elif action == "check":
                        cmd += ["check", str(target_file), "--no-update"]
                    elif action == "build":
                        suffix = ".exe" if os.name == "nt" else ""
                        out_file = target_file.with_suffix(suffix)
                        cmd += ["build", str(target_file), "-o", str(out_file), "--no-update"]
                        built_path = str(out_file)
                    elif action == "build_elf":
                        out_file = target_file.with_suffix(".elf")
                        cmd += ["build", str(target_file), "--format", "elf", "-o", str(out_file), "--no-update"]
                        built_path = str(out_file)
                    elif action == "obj":
                        out_file = target_file.with_suffix(".obj" if os.name == "nt" else ".o")
                        cmd += ["obj", str(target_file), "-o", str(out_file), "--no-update"]
                        built_path = str(out_file)
                    elif action == "hex":
                        cmd += ["hex", str(target_file), "--no-update"]
                    elif action == "tokens":
                        cmd += ["tokens", str(target_file), "--no-update"]
                    elif action == "ast":
                        cmd += ["ast", str(target_file), "--no-update"]
                    else:
                        self._send_json(400, {"error": f"Unknown action: {action}"})
                        return

                    env = os.environ.copy()
                    env["BLUMSC_NO_UPDATE"] = "1"
                    t0 = time.perf_counter()
                    proc = subprocess.run(
                        cmd,
                        cwd=str(ws),
                        env=env,
                        capture_output=True,
                        text=True,
                        encoding="utf-8",
                        errors="replace",
                        timeout=20,
                    )
                    elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
                    combined = (proc.stdout or "") + ("\n" + proc.stderr if proc.stderr else "")
                    self._send_json(200, {
                        "ok": proc.returncode == 0,
                        "exitCode": proc.returncode,
                        "command": " ".join(cmd),
                        "stdout": proc.stdout or "",
                        "stderr": proc.stderr or "",
                        "elapsedMs": elapsed_ms,
                        "diagnostics": parse_diagnostics(combined, ws),
                        "builtPath": built_path,
                    })
                except subprocess.TimeoutExpired:
                    self._send_json(200, {
                        "ok": False,
                        "exitCode": -1,
                        "command": action,
                        "stdout": "",
                        "stderr": "Execution timed out (20s limit). Programs reading interactive input() or infinite loops cannot block the IDE runner.",
                        "elapsedMs": 20000.0,
                        "diagnostics": [],
                    })
                finally:
                    if temp_dir_obj is not None:
                        temp_dir_obj.cleanup()
                return

            self._send_json(404, {"error": "Unknown API endpoint"})
        except PermissionError as exc:
            self._send_json(403, {"error": str(exc)})
        except FileNotFoundError as exc:
            self._send_json(404, {"error": str(exc)})
        except ValueError as exc:
            self._send_json(400, {"error": str(exc)})
        except Exception as exc:
            self._send_json(500, {"error": str(exc)})


def open_ide_window(url: str, prefer_app: bool = True) -> None:
    if prefer_app and os.name == "nt":
        edge_paths = [
            shutil.which("msedge"),
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        ]
        for ep in edge_paths:
            if ep and Path(ep).is_file():
                try:
                    subprocess.Popen([ep, f"--app={url}", "--new-window"])
                    return
                except Exception:
                    pass
    webbrowser.open(url)


def main() -> int:
    parser = argparse.ArgumentParser(description="BlumStudio local IDE server")
    parser.add_argument("--workspace", default=str(DEFAULT_WORKSPACE), help="Initial project directory")
    parser.add_argument("--port", type=int, default=4173, help="Local TCP port (0 = auto)")
    parser.add_argument("--no-open", action="store_true", help="Do not launch browser/app window")
    parser.add_argument("--browser", action="store_true", help="Open regular browser tab instead of --app window")
    args = parser.parse_args()

    ws = Path(args.workspace).expanduser().resolve()
    if ws.is_dir():
        STATE.set_workspace(ws)

    port = args.port
    server = None
    for candidate_port in ([port, 0] if port != 0 else [0]):
        try:
            server = ThreadingHTTPServer(("127.0.0.1", candidate_port), StudioHandler)
            break
        except OSError:
            continue
    if server is None:
        raise RuntimeError("Could not bind local server port")

    actual_port = server.server_address[1]
    url = f"http://127.0.0.1:{actual_port}/"
    print(f"BlumStudio running at {url}")
    print(f"Workspace: {STATE.get_workspace()}")
    print("Press Ctrl+C to stop.")
    sys.stdout.flush()

    if not args.no_open:
        threading.Timer(0.25, lambda: open_ide_window(url, prefer_app=not args.browser)).start()

    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\nShutting down BlumStudio...")
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
