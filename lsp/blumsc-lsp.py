#!/usr/bin/env python3
"""BlumScript Language Server Protocol (LSP 3.17) over stdio (Linux/macOS/Windows)."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.parse
from pathlib import Path
from typing import Any

WORKSPACE_ROOT = ""
BLUMSC_PATH = ""
OPEN_DOCS: dict[str, str] = {}

BUILTIN_DOCS = {
    "print": "func print(...) -> void — print values to stdout",
    "input": "func input() -> string — read a line from stdin",
    "len": "func len(s: string) -> int — string length in bytes",
    "malloc": "func malloc(size: int) -> *void — allocate heap memory",
    "free": "func free(ptr: *void) -> void — free allocated memory",
    "memcpy": "func memcpy(dst: *void, src: *void, n: int) -> *void",
    "memset": "func memset(dst: *void, val: int, n: int) -> *void",
    "memcmp": "func memcmp(a: *void, b: *void, n: int) -> int",
    "strlen": "func strlen(s: string) -> int",
    "strcmp": "func strcmp(a: string, b: string) -> int",
    "open": "func open(path: string, mode: int) -> *void",
    "read": "func read(h: *void, buf: *byte, n: int) -> int",
    "write": "func write(h: *void, buf: *byte, n: int) -> int",
    "close": "func close(h: *void) -> void",
    "file_size": "func file_size(h: *void) -> int",
    "read_file": "func read_file(path: string) -> string",
    "write_file": "func write_file(path: string, data: string) -> bool",
    "file_exists": "func file_exists(path: string) -> bool",
    "delete_file": "func delete_file(path: string) -> bool",
    "exec": "func exec(cmd: string) -> int",
    "spawn": "func spawn(cmd: string) -> *void",
    "wait": "func wait(proc: *void) -> int",
    "exit": "func exit(code: int) -> void",
    "sleep_ms": "func sleep_ms(ms: int) -> void",
    "ticks_ms": "func ticks_ms() -> int",
    "getenv": "func getenv(name: string) -> string",
    "exe_path": "func exe_path() -> string",
    "argc": "func argc() -> int",
    "argv": "func argv(i: int) -> string",
    "to_int": "func to_int(v) -> int",
    "to_float": "func to_float(v) -> float",
    "sizeof": "sizeof(Type | expr) -> int",
    "cast": "cast<Type>(expr)",
    "va_int": "func va_int(slot: int) -> int",
    "va_float": "func va_float(slot: int) -> float",
}

KEYWORDS = [
    "let", "var", "func", "if", "else", "while", "do", "for", "switch", "case",
    "default", "enum", "return", "break", "continue", "defer", "struct", "impl",
    "import", "extern", "asm", "sizeof", "cast", "and", "or", "not", "true", "false", "null", "self",
]
PRIM_TYPES = ["void", "bool", "char", "byte", "int", "uint", "float", "string"]


def read_message() -> dict[str, Any] | None:
    headers: dict[str, str] = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        s = line.decode("ascii", errors="ignore").strip()
        if not s:
            break
        if ":" in s:
            k, v = s.split(":", 1)
            headers[k.strip().lower()] = v.strip()
    length = int(headers.get("content-length", "0") or "0")
    if length <= 0:
        return None
    body = sys.stdin.buffer.read(length)
    if not body:
        return None
    return json.loads(body.decode("utf-8"))


def write_message(msg: dict[str, Any]) -> None:
    raw = json.dumps(msg, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(raw)}\r\n\r\n".encode("ascii") + raw)
    sys.stdout.buffer.flush()


def send_response(req_id: Any, result: Any) -> None:
    write_message({"jsonrpc": "2.0", "id": req_id, "result": result})


def send_notification(method: str, params: Any) -> None:
    write_message({"jsonrpc": "2.0", "method": method, "params": params})


def uri_to_path(uri: str) -> str:
    if not uri.startswith("file://"):
        return uri
    p = urllib.parse.urlparse(uri).path
    if os.name == "nt" and p.startswith("/") and len(p) > 2 and p[2] == ":":
        p = p[1:]
    return urllib.parse.unquote(p)


def path_to_uri(path: str) -> str:
    return Path(path).resolve().as_uri()


def resolve_blumsc() -> str | None:
    global BLUMSC_PATH
    if BLUMSC_PATH and os.path.isfile(BLUMSC_PATH):
        return BLUMSC_PATH
    cands = []
    if WORKSPACE_ROOT:
        cands += [
            os.path.join(WORKSPACE_ROOT, "target", "release", "blumsc_self.exe" if os.name == "nt" else "blumsc"),
            os.path.join(WORKSPACE_ROOT, "target", "release", "blumsc.exe" if os.name == "nt" else "blumsc"),
        ]
    if os.name == "nt":
        la = os.environ.get("LOCALAPPDATA", "")
        if la:
            cands.append(os.path.join(la, "BlumScript", "bin", "blumsc.exe"))
    else:
        cands.append(str(Path.home() / ".local" / "bin" / "blumsc"))
        cands.append(str(Path.home() / ".local" / "share" / "blumscript" / "bin" / "blumsc"))
    for c in cands:
        if os.path.isfile(c):
            BLUMSC_PATH = c
            return c
    BLUMSC_PATH = shutil.which("blumsc") or shutil.which("blumsc.exe") or ""
    return BLUMSC_PATH or None


def resolve_import(cur_file: str, rel: str) -> str | None:
    roots = []
    if cur_file:
        roots.append(os.path.dirname(cur_file))
    if WORKSPACE_ROOT:
        roots.append(WORKSPACE_ROOT)
    compiler = resolve_blumsc()
    if compiler:
        d0 = os.path.dirname(compiler)
        d1 = os.path.dirname(d0)
        d2 = os.path.dirname(d1)
        roots.extend([d0, d1, d2])
    for r in roots:
        if not r:
            continue
        p = os.path.join(r, rel)
        if os.path.isfile(p):
            return os.path.abspath(p)
        if os.path.isfile(p + ".blm"):
            return os.path.abspath(p + ".blm")
    return None


def parse_symbols(fpath: str, text: str) -> list[dict[str, Any]]:
    syms: list[dict[str, Any]] = []
    lines = text.splitlines()
    container: dict[str, Any] | None = None
    c_depth = -1
    b_depth = 0

    fn_rx = re.compile(r'^\s*(?:extern\s+"[^"]*"\s+)?func\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]*>)?\s*\(([^)]*)\)\s*(?:->\s*([^{\;]+))?')
    ext_rx = re.compile(r'^\s*extern\s+"([^"]*)"\s+func\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(([^)]*)\)\s*(?:->\s*([^;]+))?')
    st_rx = re.compile(r'^\s*(?:@\w+\s+)*struct\s+([A-Za-z_][A-Za-z0-9_]*)(?:<([^>]*)>)?')
    im_rx = re.compile(r'^\s*impl\s+([A-Za-z_][A-Za-z0-9_]*)(?:<([^>]*)>)?')
    en_rx = re.compile(r'^\s*enum\s+([A-Za-z_][A-Za-z0-9_]*)')
    vr_rx = re.compile(r'^\s*(?:let|var)\s+([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^=;]+)')
    fl_rx = re.compile(r'^\s*([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^;]+);')

    def doc_above(idx: int) -> str:
        acc = []
        k = idx - 1
        while k >= 0 and lines[k].strip().startswith("//"):
            acc.insert(0, lines[k].strip()[2:].strip())
            k -= 1
        return "\n".join(acc)

    for i, raw in enumerate(lines):
        tr = raw.strip()
        em = ext_rx.match(raw)
        if em:
            name = em.group(2)
            col = raw.find(name)
            syms.append({
                "name": name, "kind": "extern", "owner": None, "sig": tr.rstrip(";"),
                "doc": doc_above(i), "file": fpath, "line": i, "col": col, "end": col + len(name),
                "params": [p.strip() for p in em.group(3).split(",") if p.strip()], "children": [],
            })
        else:
            fm = fn_rx.match(raw)
            if fm:
                name = fm.group(1)
                col = raw.find(name)
                in_impl = container is not None and container["kind"] == "impl"
                s = {
                    "name": name, "kind": "method" if in_impl else "func",
                    "owner": container["name"] if in_impl else None,
                    "sig": tr.rstrip("{").strip(), "doc": doc_above(i),
                    "file": fpath, "line": i, "col": col, "end": col + len(name),
                    "params": [p.strip() for p in fm.group(2).split(",") if p.strip()], "children": [],
                }
                if in_impl:
                    container["children"].append(s)
                syms.append(s)

        sm = st_rx.match(raw)
        if sm:
            name = sm.group(1)
            col = raw.find(name)
            s = {
                "name": name, "kind": "struct", "owner": None,
                "sig": f"struct {name}" + (f"<{sm.group(2)}>" if sm.group(2) else ""),
                "doc": doc_above(i), "file": fpath, "line": i, "col": col, "end": col + len(name),
                "params": [], "children": [],
            }
            syms.append(s)
            container = s
            c_depth = b_depth + 1
        elif im_rx.match(raw):
            im = im_rx.match(raw)
            name = im.group(1)
            col = raw.find(name)
            s = {
                "name": name, "kind": "impl", "owner": None,
                "sig": f"impl {name}" + (f"<{im.group(2)}>" if im.group(2) else ""),
                "doc": doc_above(i), "file": fpath, "line": i, "col": col, "end": col + len(name),
                "params": [], "children": [],
            }
            syms.append(s)
            container = s
            c_depth = b_depth + 1
        elif en_rx.match(raw):
            en = en_rx.match(raw)
            name = en.group(1)
            col = raw.find(name)
            s = {
                "name": name, "kind": "enum", "owner": None,
                "sig": f"enum {name}", "doc": doc_above(i),
                "file": fpath, "line": i, "col": col, "end": col + len(name), "params": [], "children": [],
            }
            syms.append(s)
            container = s
            c_depth = b_depth + 1
        elif container and container["kind"] == "struct" and fl_rx.match(raw):
            fl = fl_rx.match(raw)
            fname = fl.group(1)
            col = raw.find(fname)
            fs = {
                "name": fname, "kind": "field", "owner": container["name"],
                "sig": f"{fname}: {fl.group(2).strip()}", "doc": "",
                "file": fpath, "line": i, "col": col, "end": col + len(fname), "params": [], "children": [],
            }
            container["children"].append(fs)
            syms.append(fs)

        vm = vr_rx.match(raw)
        if vm and b_depth <= 1:
            name = vm.group(1)
            col = raw.find(name)
            syms.append({
                "name": name, "kind": "var", "owner": None, "sig": tr.rstrip(";"),
                "doc": "", "file": fpath, "line": i, "col": col, "end": col + len(name), "params": [], "children": [],
            })

        for ch in raw:
            if ch == "{":
                b_depth += 1
            elif ch == "}":
                b_depth -= 1
                if container is not None and b_depth < c_depth:
                    container = None
                    c_depth = -1
    return syms


def collect_symbols(uri: str, text: str) -> list[dict[str, Any]]:
    all_syms: list[dict[str, Any]] = []
    seen: set[str] = set()

    def walk(fp: str, src: str, depth: int) -> None:
        if depth > 8:
            return
        key = os.path.abspath(fp) if fp else uri
        if key in seen:
            return
        seen.add(key)
        all_syms.extend(parse_symbols(fp, src))
        for m in re.finditer(r'^\s*import\s+"([^"]+)"\s*;', src, re.MULTILINE):
            resolved = resolve_import(fp, m.group(1))
            if resolved and os.path.isfile(resolved):
                walk(resolved, Path(resolved).read_text(encoding="utf-8", errors="replace"), depth + 1)

    walk(uri_to_path(uri), text, 0)
    return all_syms


def publish_diagnostics(uri: str, text: str) -> None:
    compiler = resolve_blumsc()
    diags: list[dict[str, Any]] = []
    if not compiler:
        send_notification("textDocument/publishDiagnostics", {"uri": uri, "diagnostics": diags})
        return
    orig = uri_to_path(uri)
    base_dir = os.path.dirname(orig) if orig and os.path.isdir(os.path.dirname(orig)) else tempfile.gettempdir()
    tmp_path = os.path.join(base_dir, f".blumsc_lsp_{os.getpid()}.blm")
    try:
        Path(tmp_path).write_text(text.replace("\r\n", "\n"), encoding="utf-8")
        env = os.environ.copy()
        env["BLUMSC_NO_UPDATE"] = "1"
        res = subprocess.run(
            [compiler, "check", tmp_path, "--no-update"],
            cwd=WORKSPACE_ROOT if WORKSPACE_ROOT and os.path.isdir(WORKSPACE_ROOT) else base_dir,
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=8,
        )
        if res.returncode != 0:
            lines = text.splitlines()
            for m in re.finditer(r"^(?:error:\s*)?(.+?):(\d+):\s*(.+)$", (res.stdout or "") + "\n" + (res.stderr or ""), re.MULTILINE):
                zero_ln = max(0, min(len(lines) - 1, int(m.group(2)) - 1)) if lines else 0
                llen = len(lines[zero_ln]) if lines else 1
                diags.append({
                    "range": {"start": {"line": zero_ln, "character": 0}, "end": {"line": zero_ln, "character": max(1, llen)}},
                    "severity": 1,
                    "source": "blumsc",
                    "message": m.group(3).strip(),
                })
    except Exception:
        pass
    finally:
        try:
            if os.path.exists(tmp_path):
                os.unlink(tmp_path)
        except OSError:
            pass
    send_notification("textDocument/publishDiagnostics", {"uri": uri, "diagnostics": diags})


def word_at(text: str, line: int, ch: int) -> tuple[str, str]:
    lines = text.splitlines()
    if line < 0 or line >= len(lines):
        return "", ""
    ln = lines[line]
    col = max(0, min(ch, len(ln)))
    before = ln[:col]
    s = col
    while s > 0 and (ln[s - 1].isalnum() or ln[s - 1] == "_"):
        s -= 1
    e = col
    while e < len(ln) and (ln[e].isalnum() or ln[e] == "_"):
        e += 1
    return ln[s:e], before


def main() -> int:
    global WORKSPACE_ROOT, BLUMSC_PATH
    for i, a in enumerate(sys.argv[1:]):
        if a == "--version":
            print("blumsc-lsp 1.2.0")
            return 0
        if a == "--blumsc" and i + 2 <= len(sys.argv[1:]):
            BLUMSC_PATH = sys.argv[i + 2]

    while True:
        msg = read_message()
        if msg is None:
            break
        method = msg.get("method")
        req_id = msg.get("id")
        params = msg.get("params") or {}
        if not method:
            continue

        if method == "initialize":
            WORKSPACE_ROOT = uri_to_path(params.get("rootUri") or params.get("rootPath") or "")
            resolve_blumsc()
            send_response(req_id, {
                "capabilities": {
                    "textDocumentSync": {"openClose": True, "change": 1, "save": {"includeText": True}},
                    "completionProvider": {"triggerCharacters": [".", ">", ":"]},
                    "hoverProvider": True,
                    "definitionProvider": True,
                    "documentSymbolProvider": True,
                    "signatureHelpProvider": {"triggerCharacters": ["(", ","]},
                },
                "serverInfo": {"name": "blumsc-lsp", "version": "1.2.0"},
            })
        elif method == "shutdown":
            send_response(req_id, None)
        elif method == "exit":
            break
        elif method == "textDocument/didOpen":
            td = params.get("textDocument", {})
            uri, text = td.get("uri", ""), td.get("text", "")
            OPEN_DOCS[uri] = text
            publish_diagnostics(uri, text)
        elif method == "textDocument/didChange":
            td = params.get("textDocument", {})
            changes = params.get("contentChanges", [])
            uri = td.get("uri", "")
            if changes:
                OPEN_DOCS[uri] = changes[-1].get("text", "")
                publish_diagnostics(uri, OPEN_DOCS[uri])
        elif method == "textDocument/didSave":
            td = params.get("textDocument", {})
            uri = td.get("uri", "")
            text = params.get("text") if params.get("text") is not None else OPEN_DOCS.get(uri, "")
            OPEN_DOCS[uri] = text
            publish_diagnostics(uri, text)
        elif method == "textDocument/completion":
            td = params.get("textDocument", {})
            pos = params.get("position", {})
            uri = td.get("uri", "")
            text = OPEN_DOCS.get(uri) or Path(uri_to_path(uri)).read_text(encoding="utf-8", errors="replace")
            _, before = word_at(text, pos.get("line", 0), pos.get("character", 0))
            syms = collect_symbols(uri, text)
            items = []
            seen: set[str] = set()
            dot_m = re.search(r"([A-Za-z_][A-Za-z0-9_]*)(?:<[^>]*>)?\s*(\.|->)\s*([A-Za-z_0-9]*)$", before)
            if dot_m:
                recv = dot_m.group(1)
                tm = re.search(rf"\b(?:let|var)\s+{re.escape(recv)}\s*:\s*([A-Za-z_][A-Za-z0-9_<>*]*)", text)
                owner = tm.group(1).lstrip("*").split("<")[0] if tm else recv
                for s in syms:
                    if s["kind"] in ("method", "field") and s["owner"] == owner and s["name"] not in seen:
                        seen.add(s["name"])
                        items.append({"label": s["name"], "kind": 2 if s["kind"] == "method" else 5, "detail": s["sig"], "documentation": s["doc"]})
                send_response(req_id, items)
                continue
            for s in syms:
                if s["kind"] in ("impl", "field") or s["name"] in seen:
                    continue
                seen.add(s["name"])
                kind = 3 if s["kind"] in ("func", "extern") else 2 if s["kind"] == "method" else 22 if s["kind"] == "struct" else 13 if s["kind"] == "enum" else 6
                items.append({"label": s["name"], "kind": kind, "detail": s["sig"], "documentation": s["doc"]})
            for k, doc in BUILTIN_DOCS.items():
                if k not in seen:
                    seen.add(k)
                    items.append({"label": k, "kind": 3, "detail": "builtin", "documentation": doc})
            for kw in KEYWORDS:
                if kw not in seen:
                    seen.add(kw)
                    items.append({"label": kw, "kind": 14, "detail": "keyword"})
            for pt in PRIM_TYPES:
                if pt not in seen:
                    seen.add(pt)
                    items.append({"label": pt, "kind": 25, "detail": "primitive type"})
            send_response(req_id, items)
        elif method == "textDocument/hover":
            td = params.get("textDocument", {})
            pos = params.get("position", {})
            uri = td.get("uri", "")
            text = OPEN_DOCS.get(uri) or Path(uri_to_path(uri)).read_text(encoding="utf-8", errors="replace")
            w, _ = word_at(text, pos.get("line", 0), pos.get("character", 0))
            syms = collect_symbols(uri, text)
            hit = next((s for s in syms if s["name"] == w and s["kind"] != "impl"), None)
            if hit:
                md = f"```blumscript\n{hit['sig']}\n```"
                if hit["doc"]:
                    md += f"\n\n{hit['doc']}"
                send_response(req_id, {"contents": {"kind": "markdown", "value": md}})
            elif w in BUILTIN_DOCS:
                send_response(req_id, {"contents": {"kind": "markdown", "value": f"```blumscript\n{BUILTIN_DOCS[w]}\n```"}})
            else:
                send_response(req_id, None)
        elif method == "textDocument/definition":
            td = params.get("textDocument", {})
            pos = params.get("position", {})
            uri = td.get("uri", "")
            text = OPEN_DOCS.get(uri) or Path(uri_to_path(uri)).read_text(encoding="utf-8", errors="replace")
            w, _ = word_at(text, pos.get("line", 0), pos.get("character", 0))
            syms = collect_symbols(uri, text)
            hit = next((s for s in syms if s["name"] == w and s["kind"] != "impl"), None)
            if not hit:
                send_response(req_id, None)
            else:
                t_uri = path_to_uri(hit["file"]) if hit["file"] else uri
                send_response(req_id, {"uri": t_uri, "range": {"start": {"line": hit["line"], "character": max(0, hit["col"])}, "end": {"line": hit["line"], "character": max(1, hit["end"])}}})
        elif method == "textDocument/documentSymbol":
            td = params.get("textDocument", {})
            uri = td.get("uri", "")
            text = OPEN_DOCS.get(uri) or Path(uri_to_path(uri)).read_text(encoding="utf-8", errors="replace")
            syms = parse_symbols(uri_to_path(uri), text)
            out = []
            for s in syms:
                if s["kind"] in ("method", "field"):
                    continue
                kind = 23 if s["kind"] == "struct" else 5 if s["kind"] == "impl" else 10 if s["kind"] == "enum" else 13 if s["kind"] == "var" else 12
                rng = {"start": {"line": s["line"], "character": max(0, s["col"])}, "end": {"line": s["line"], "character": max(1, s["end"])}}
                entry: dict[str, Any] = {"name": f"impl {s['name']}" if s["kind"] == "impl" else s["name"], "detail": s["sig"], "kind": kind, "range": rng, "selectionRange": rng}
                if s["children"]:
                    entry["children"] = [
                        {
                            "name": c["name"], "detail": c["sig"], "kind": 6 if c["kind"] == "method" else 8,
                            "range": {"start": {"line": c["line"], "character": max(0, c["col"])}, "end": {"line": c["line"], "character": max(1, c["end"])}},
                            "selectionRange": {"start": {"line": c["line"], "character": max(0, c["col"])}, "end": {"line": c["line"], "character": max(1, c["end"])}},
                        }
                        for c in s["children"]
                    ]
                out.append(entry)
            send_response(req_id, out)
        elif method == "textDocument/signatureHelp":
            td = params.get("textDocument", {})
            pos = params.get("position", {})
            uri = td.get("uri", "")
            text = OPEN_DOCS.get(uri) or Path(uri_to_path(uri)).read_text(encoding="utf-8", errors="replace")
            _, before = word_at(text, pos.get("line", 0), pos.get("character", 0))
            m = re.search(r"([A-Za-z_][A-Za-z0-9_]*)\(([^()]*)$", before)
            if not m:
                send_response(req_id, None)
                continue
            fn_name, arg_str = m.group(1), m.group(2)
            active = len(arg_str.split(",")) - 1 if arg_str else 0
            syms = collect_symbols(uri, text)
            hit = next((s for s in syms if s["name"] == fn_name and s["kind"] in ("func", "method", "extern")), None)
            if not hit:
                send_response(req_id, None)
            else:
                send_response(req_id, {"signatures": [{"label": hit["sig"], "documentation": hit["doc"], "parameters": [{"label": p} for p in hit["params"]]}], "activeSignature": 0, "activeParameter": active})
        elif req_id is not None:
            send_response(req_id, None)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
