(() => {
  "use strict";

  const LINE_H = 21;
  const PAD_TOP = 12;
  const PAD_LEFT = 16;

  const KEYWORDS = new Set([
    "let", "var", "func", "if", "else", "while", "do", "for", "switch", "case",
    "default", "enum", "return", "break", "continue", "defer", "struct", "impl",
    "import", "extern", "asm", "sizeof", "cast", "and", "or", "not"
  ]);
  const TYPES = new Set(["void", "bool", "char", "byte", "int", "uint", "float", "string"]);
  const CONSTS = new Set(["true", "false", "null"]);
  const BUILTINS = new Set([
    "print", "input", "len", "malloc", "free", "memcpy", "memset", "memcmp",
    "strlen", "strcmp", "open", "read", "write", "close", "file_size",
    "read_file", "write_file", "file_exists", "delete_file", "exec", "spawn",
    "wait", "exit", "sleep_ms", "ticks_ms", "getenv", "exe_path", "argc",
    "argv", "to_int", "to_float", "va_int", "va_float"
  ]);
  const ASM_REGS = new Set([
    "rax","rbx","rcx","rdx","rsi","rdi","rbp","rsp","r8","r9","r10","r11","r12","r13","r14","r15",
    "eax","ebx","ecx","edx","esi","edi","ebp","esp",
    "xmm0","xmm1","xmm2","xmm3","xmm4","xmm5","xmm6","xmm7"
  ]);

  const AC_ENTRIES = [
    ...Array.from(KEYWORDS).map(k => ({ label: k, insert: k, kind: "keyword" })),
    ...Array.from(TYPES).map(t => ({ label: t, insert: t, kind: "type" })),
    ...Array.from(CONSTS).map(c => ({ label: c, insert: c, kind: "const" })),
    ...Array.from(BUILTINS).map(b => ({ label: b + "()", insert: b + "()", cursorBack: 1, kind: "builtin" })),
    { label: "func main() -> int { ... }", insert: "func main() -> int {\n    \n    return 0;\n}\n", cursorBack: 16, kind: "snippet" },
    { label: "struct Name { ... }", insert: "struct Name {\n    field: int;\n}\n", cursorBack: 0, kind: "snippet" },
    { label: "impl Name { ... }", insert: "impl Name {\n    func new() -> Name {\n        return Name { };\n    }\n}\n", cursorBack: 0, kind: "snippet" },
    { label: "for (var i = 0; ...)", insert: "for (var i: int = 0; i < n; i++) {\n    \n}", cursorBack: 2, kind: "snippet" },
    { label: 'import "std/vec.blm";', insert: 'import "std/vec.blm";\n', cursorBack: 0, kind: "std" },
    { label: 'import "std/string.blm";', insert: 'import "std/string.blm";\n', cursorBack: 0, kind: "std" },
    { label: 'import "std/io.blm";', insert: 'import "std/io.blm";\n', cursorBack: 0, kind: "std" },
    { label: 'import "std/win32.blm";', insert: 'import "std/win32.blm";\n', cursorBack: 0, kind: "std" },
    { label: 'import "std/linux.blm";', insert: 'import "std/linux.blm";\n', cursorBack: 0, kind: "std" }
  ];

  // App State
  const state = {
    info: null,
    tabs: [],          // { id, relPath, name, content, savedContent, scrollTop, scrollLeft, cursor }
    activeTabId: null,
    expandedDirs: new Set(["", "examples", "std", "selfhost"]),
    treeCache: new Map(),
    diagnostics: [],   // { file, line, message }
    completedTutorials: new Set(JSON.parse(localStorage.getItem("blumstudio_tuts") || "[]")),
    activeTutorialId: null,
    findMatches: [],
    findIndex: -1,
    acMatches: [],
    acIndex: 0,
    ctxTarget: null,
    scratchCounter: 1,
    isRunning: false,
  };

  // DOM Elements
  const $ = (id) => document.getElementById(id);
  const el = {
    wsName: $("ws-name"),
    blumscBadge: $("blumsc-badge"),
    lspBadge: $("lsp-badge"),
    fileTree: $("file-tree"),
    treeFilter: $("tree-filter"),
    tabBar: $("tab-bar"),
    breadcrumb: $("breadcrumb"),
    codeInput: $("code-input"),
    codeHl: $("code-hl"),
    codeHlInner: $("code-hl-inner"),
    gutter: $("gutter"),
    activeLineHl: $("active-line-hl"),
    diagLinesLayer: $("diag-lines-layer"),
    autocomplete: $("autocomplete"),
    hoverCard: $("hover-card"),
    outlineList: $("outline-list"),
    outputPre: $("output-pre"),
    problemsList: $("problems-list"),
    problemsCount: $("problems-count"),
    runStatus: $("run-status"),
    runTime: $("run-time"),
    runArgs: $("run-args"),
    statusFile: $("status-file"),
    statusDirty: $("status-dirty"),
    statusCursor: $("status-cursor"),
    searchInput: $("project-search-input"),
    searchResults: $("search-results"),
    tutorialList: $("tutorial-list"),
    tutorialDetail: $("tutorial-detail"),
    tutProgress: $("tut-progress"),
    findBar: $("find-bar"),
    findInput: $("find-input"),
    findCount: $("find-count"),
    ctxMenu: $("ctx-menu"),
    modalBackdrop: $("modal-backdrop"),
    modalTitle: $("modal-title"),
    modalDesc: $("modal-desc"),
    modalInput: $("modal-input"),
    modalOk: $("modal-ok"),
    modalCancel: $("modal-cancel"),
  };

  // HTML escaping & Tokenizer
  function escHtml(s) {
    return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  }

  function highlightBlumScript(src, ext) {
    if (ext && ext !== ".blm" && ext !== ".rs" && ext !== ".js") {
      return escHtml(src) + (src.endsWith("\n") ? " " : "");
    }
    const n = src.length;
    let i = 0;
    let out = "";
    let asmBraceDepth = 0;
    let pendingAsm = false;

    const span = (cls, text) => `<span class="${cls}">${escHtml(text)}</span>`;

    while (i < n) {
      const ch = src[i];
      const next = i + 1 < n ? src[i + 1] : "";

      // Line comment
      if (ch === "/" && next === "/") {
        let j = i + 2;
        while (j < n && src[j] !== "\n") j++;
        out += span("tk-cmt", src.slice(i, j));
        i = j;
        continue;
      }
      // Block comment
      if (ch === "/" && next === "*") {
        let j = i + 2;
        while (j + 1 < n && !(src[j] === "*" && src[j + 1] === "/")) j++;
        j = Math.min(n, j + 2);
        out += span("tk-cmt", src.slice(i, j));
        i = j;
        continue;
      }
      // Strings
      if (ch === '"') {
        let j = i + 1;
        let seg = '<span class="tk-str">"';
        while (j < n) {
          if (src[j] === "\\" && j + 1 < n) {
            seg += `<span class="tk-esc">${escHtml(src.slice(j, j + 2))}</span>`;
            j += 2;
          } else if (src[j] === '"') {
            seg += '"';
            j++;
            break;
          } else if (src[j] === "\n") {
            break;
          } else {
            seg += escHtml(src[j]);
            j++;
          }
        }
        seg += "</span>";
        out += seg;
        i = j;
        continue;
      }
      // Chars
      if (ch === "'") {
        let j = i + 1;
        if (j < n && src[j] === "\\") j += 2;
        else if (j < n) j++;
        if (j < n && src[j] === "'") j++;
        out += span("tk-str", src.slice(i, j));
        i = j;
        continue;
      }
      // @attributes
      if (ch === "@") {
        let j = i + 1;
        while (j < n && /[A-Za-z0-9_]/.test(src[j])) j++;
        out += span("tk-attr", src.slice(i, j));
        i = j;
        continue;
      }
      // Numbers (hex / float / dec)
      if (/[0-9]/.test(ch)) {
        let j = i;
        if (ch === "0" && (next === "x" || next === "X")) {
          j += 2;
          while (j < n && /[0-9a-fA-F]/.test(src[j])) j++;
        } else {
          while (j < n && /[0-9]/.test(src[j])) j++;
          if (j + 1 < n && src[j] === "." && /[0-9]/.test(src[j + 1])) {
            j++;
            while (j < n && /[0-9]/.test(src[j])) j++;
          }
        }
        out += span("tk-num", src.slice(i, j));
        i = j;
        continue;
      }
      // Identifiers / Keywords
      if (/[A-Za-z_]/.test(ch)) {
        let j = i + 1;
        while (j < n && /[A-Za-z0-9_]/.test(src[j])) j++;
        const word = src.slice(i, j);
        let k = j;
        while (k < n && (src[k] === " " || src[k] === "\t")) k++;

        if (asmBraceDepth > 0) {
          if (ASM_REGS.has(word.toLowerCase())) {
            out += span("tk-reg", word);
          } else {
            out += span("tk-asm", word);
          }
        } else if (word === "asm" && src[k] === "{") {
          pendingAsm = true;
          out += span("tk-kw", word);
        } else if (word === "self") {
          out += span("tk-self", word);
        } else if (KEYWORDS.has(word)) {
          out += span("tk-kw", word);
        } else if (TYPES.has(word)) {
          out += span("tk-type", word);
        } else if (CONSTS.has(word)) {
          out += span("tk-const", word);
        } else if (BUILTINS.has(word)) {
          out += span("tk-builtin", word);
        } else if (src[k] === "(" || src[k] === "<") {
          out += span(/^[A-Z]/.test(word) ? "tk-type" : "tk-fn", word);
        } else if (/^[A-Z][A-Za-z0-9_]*$/.test(word) && !/^[A-Z0-9_]+$/.test(word)) {
          out += span("tk-type", word);
        } else {
          out += escHtml(word);
        }
        i = j;
        continue;
      }
      // Braces for asm tracking
      if (ch === "{") {
        if (pendingAsm) {
          asmBraceDepth = 1;
          pendingAsm = false;
        } else if (asmBraceDepth > 0) {
          asmBraceDepth++;
        }
        out += "{";
        i++;
        continue;
      }
      if (ch === "}") {
        if (asmBraceDepth > 0) asmBraceDepth--;
        out += "}";
        i++;
        continue;
      }
      if (!/\s/.test(ch)) pendingAsm = false;

      // Multi-char operators
      const two = src.slice(i, i + 2);
      const three = src.slice(i, i + 3);
      if (three === "..." || three === "<<=" || three === ">>=") {
        out += span("tk-op", three);
        i += 3;
        continue;
      }
      if (["->", "..", "==", "!=", "<=", ">=", "&&", "||", "<<", ">>", "++", "--", "+=", "-=", "*=", "/=", "%="].includes(two)) {
        out += span("tk-op", two);
        i += 2;
        continue;
      }
      if ("+-*/%&|^~!<>=?".includes(ch)) {
        out += span("tk-op", ch);
        i++;
        continue;
      }

      out += escHtml(ch);
      i++;
    }
    if (src.endsWith("\n") || src.length === 0) out += " ";
    return out;
  }

  // API helpers
  async function apiGet(url) {
    const res = await fetch(url);
    const data = await res.json();
    if (!res.ok) throw new Error(data.error || `HTTP ${res.status}`);
    return data;
  }

  async function apiPost(url, body) {
    const res = await fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    const data = await res.json();
    if (!res.ok) throw new Error(data.error || `HTTP ${res.status}`);
    return data;
  }

  function showModal(title, desc, defaultValue = "") {
    return new Promise((resolve) => {
      el.modalTitle.textContent = title;
      el.modalDesc.textContent = desc;
      el.modalInput.value = defaultValue;
      el.modalBackdrop.classList.remove("hidden");
      el.modalInput.focus();
      el.modalInput.select();

      const cleanup = (val) => {
        el.modalBackdrop.classList.add("hidden");
        el.modalOk.onclick = null;
        el.modalCancel.onclick = null;
        el.modalInput.onkeydown = null;
        resolve(val);
      };
      el.modalOk.onclick = () => cleanup(el.modalInput.value.trim());
      el.modalCancel.onclick = () => cleanup(null);
      el.modalInput.onkeydown = (e) => {
        if (e.key === "Enter") cleanup(el.modalInput.value.trim());
        if (e.key === "Escape") cleanup(null);
      };
    });
  }

  // Active tab helpers
  function getActiveTab() {
    return state.tabs.find((t) => t.id === state.activeTabId) || null;
  }

  function renderTabs() {
    el.tabBar.innerHTML = "";
    for (const tab of state.tabs) {
      const div = document.createElement("div");
      div.className = "tab-item" + (tab.id === state.activeTabId ? " active" : "");
      const isDirty = tab.content !== tab.savedContent;
      div.innerHTML = `
        <span>${tab.name.endsWith(".blm") ? "📘" : "📄"} ${escHtml(tab.name)}</span>
        ${isDirty ? '<span class="tab-dirty">●</span>' : ""}
        <span class="tab-close" title="Закрыть">✕</span>
      `;
      div.onclick = (e) => {
        if (e.target.classList.contains("tab-close")) {
          closeTab(tab.id);
        } else {
          activateTab(tab.id);
        }
      };
      div.onauxclick = (e) => {
        if (e.button === 1) closeTab(tab.id);
      };
      el.tabBar.appendChild(div);
    }
    const active = getActiveTab();
    el.breadcrumb.textContent = active ? (active.relPath || `[Песочница] ${active.name}`) : "";
    el.statusFile.textContent = active ? (active.relPath || active.name) : "Нет открытого файла";
    el.statusDirty.classList.toggle("hidden", !active || active.content === active.savedContent);
  }

  function activateTab(tabId) {
    const prev = getActiveTab();
    if (prev) {
      prev.content = el.codeInput.value;
      prev.scrollTop = el.codeInput.scrollTop;
      prev.scrollLeft = el.codeInput.scrollLeft;
      prev.cursor = el.codeInput.selectionStart;
    }
    state.activeTabId = tabId;
    const cur = getActiveTab();
    if (!cur) {
      el.codeInput.value = "";
      updateEditorVisuals();
      renderTabs();
      return;
    }
    el.codeInput.value = cur.content;
    el.codeInput.scrollTop = cur.scrollTop || 0;
    el.codeInput.scrollLeft = cur.scrollLeft || 0;
    const pos = cur.cursor || 0;
    el.codeInput.setSelectionRange(pos, pos);
    updateEditorVisuals();
    renderTabs();
    renderTree();
    scheduleLspSync(120);
    el.codeInput.focus();
  }

  function closeTab(tabId) {
    const idx = state.tabs.findIndex((t) => t.id === tabId);
    if (idx === -1) return;
    state.tabs.splice(idx, 1);
    if (state.activeTabId === tabId) {
      const next = state.tabs[idx] || state.tabs[idx - 1] || null;
      state.activeTabId = next ? next.id : null;
    }
    const active = getActiveTab();
    el.codeInput.value = active ? active.content : "";
    updateEditorVisuals();
    renderTabs();
  }

  async function openFile(relPath, jumpLine = null) {
    const existing = state.tabs.find((t) => t.relPath === relPath);
    if (existing) {
      activateTab(existing.id);
      if (jumpLine) jumpToLine(jumpLine);
      return;
    }
    try {
      const data = await apiGet(`/api/file?path=${encodeURIComponent(relPath)}`);
      if (data.isBinary) {
        setOutput(`Файл "${relPath}" является бинарным (${data.size} байт) и не редактируется как текст.`, "idle");
        return;
      }
      const tab = {
        id: "file:" + data.relPath,
        relPath: data.relPath,
        name: data.name,
        content: data.content,
        savedContent: data.content,
        scrollTop: 0,
        scrollLeft: 0,
        cursor: 0,
      };
      state.tabs.push(tab);
      activateTab(tab.id);
      if (jumpLine) jumpToLine(jumpLine);
    } catch (err) {
      setOutput(`Ошибка открытия файла: ${err.message}`, "err");
    }
  }

  function openScratchTab(title, code) {
    const id = "scratch:" + Date.now() + ":" + (state.scratchCounter++);
    const tab = {
      id,
      relPath: "",
      name: title,
      content: code,
      savedContent: code,
      scrollTop: 0,
      scrollLeft: 0,
      cursor: 0,
    };
    state.tabs.push(tab);
    activateTab(id);
  }

  async function saveActiveTab() {
    const tab = getActiveTab();
    if (!tab) return false;
    tab.content = el.codeInput.value;
    if (!tab.relPath) {
      const newPath = await showModal(
        "Сохранить файл в проект",
        "Укажите относительный путь (например, examples/my_app.blm):",
        tab.name.endsWith(".blm") ? `examples/${tab.name}` : `examples/scratch_${state.scratchCounter}.blm`
      );
      if (!newPath) return false;
      tab.relPath = newPath.replace(/\\/g, "/").replace(/^\/+/, "");
      tab.name = tab.relPath.split("/").pop();
      tab.id = "file:" + tab.relPath;
      state.activeTabId = tab.id;
    }
    try {
      const res = await apiPost("/api/file", { path: tab.relPath, content: tab.content });
      tab.relPath = res.relPath;
      tab.savedContent = tab.content;
      renderTabs();
      await refreshTree();
      return true;
    } catch (err) {
      setOutput(`Ошибка сохранения: ${err.message}`, "err");
      return false;
    }
  }

  function jumpToLine(lineNum) {
    const val = el.codeInput.value;
    const lines = val.split("\n");
    const targetLine = Math.max(1, Math.min(lineNum, lines.length));
    let offset = 0;
    for (let i = 0; i < targetLine - 1; i++) offset += lines[i].length + 1;
    el.codeInput.focus();
    el.codeInput.setSelectionRange(offset, offset);
    const targetY = Math.max(0, (targetLine - 4) * LINE_H);
    el.codeInput.scrollTop = targetY;
    syncScroll();
    updateCursorUI();
  }

  // Editor rendering & sync
  function getExt(tab) {
    if (!tab) return ".blm";
    if (!tab.relPath) return ".blm";
    const m = tab.name.match(/(\.[A-Za-z0-9_]+)$/);
    return m ? m[1].toLowerCase() : "";
  }

  function getActiveDiagsForTab(tab) {
    if (!tab) return [];
    const curPath = tab.relPath || "scratch.blm";
    return state.diagnostics.filter((d) =>
      d.file === curPath || d.file.endsWith("/" + tab.name) || (!tab.relPath && d.file.endsWith("scratch.blm"))
    );
  }

  function updateEditorVisuals() {
    const tab = getActiveTab();
    const text = el.codeInput.value;
    if (tab) tab.content = text;

    el.codeHlInner.innerHTML = highlightBlumScript(text, getExt(tab));

    const lines = text.split("\n");
    const diags = getActiveDiagsForTab(tab);
    const errSet = new Set(diags.map((d) => d.line));

    const { line } = getCursorLineCol();
    let gutterHtml = "";
    for (let i = 1; i <= lines.length; i++) {
      const isErr = errSet.has(i);
      const isAct = i === line;
      gutterHtml += `<div class="gutter-line${isAct ? " active" : ""}${isErr ? " err" : ""}">${isErr ? '<span class="gutter-dot"></span>' : ""}${i}</div>`;
    }
    el.gutter.innerHTML = gutterHtml;

    let diagBg = "";
    for (const ln of errSet) {
      const top = PAD_TOP + (ln - 1) * LINE_H - el.codeInput.scrollTop;
      diagBg += `<div class="diag-line-bg" style="top:${top}px"></div>`;
    }
    el.diagLinesLayer.innerHTML = diagBg;

    updateCursorUI();
    syncScroll();
  }

  function getCursorLineCol() {
    const pos = el.codeInput.selectionStart || 0;
    const before = el.codeInput.value.slice(0, pos);
    const lines = before.split("\n");
    return { line: lines.length, col: lines[lines.length - 1].length + 1 };
  }

  function updateCursorUI() {
    const { line, col } = getCursorLineCol();
    el.statusCursor.textContent = `Стр ${line}, Стлб ${col}`;
    const top = PAD_TOP + (line - 1) * LINE_H - el.codeInput.scrollTop;
    el.activeLineHl.style.top = `${top}px`;
  }

  function syncScroll() {
    el.codeHl.scrollTop = el.codeInput.scrollTop;
    el.codeHl.scrollLeft = el.codeInput.scrollLeft;
    el.gutter.scrollTop = el.codeInput.scrollTop;
    const { line } = getCursorLineCol();
    el.activeLineHl.style.top = `${PAD_TOP + (line - 1) * LINE_H - el.codeInput.scrollTop}px`;
    const tab = getActiveTab();
    if (tab) {
      const errSet = new Set(getActiveDiagsForTab(tab).map((d) => d.line));
      let diagBg = "";
      for (const ln of errSet) {
        const top = PAD_TOP + (ln - 1) * LINE_H - el.codeInput.scrollTop;
        diagBg += `<div class="diag-line-bg" style="top:${top}px"></div>`;
      }
      el.diagLinesLayer.innerHTML = diagBg;
    }
  }

  // Autocomplete & Live LSP Integration
  let lspSyncTimer = null;

  function scheduleLspSync(delayMs = 450) {
    if (lspSyncTimer) clearTimeout(lspSyncTimer);
    lspSyncTimer = setTimeout(runLspSync, delayMs);
  }

  async function runLspSync() {
    const tab = getActiveTab();
    if (!tab || getExt(tab) !== ".blm" || !state.info?.lspAvailable) return;
    try {
      const res = await apiPost("/api/lsp", {
        action: "sync",
        path: tab.relPath || "",
        content: el.codeInput.value,
      });
      if (getActiveTab()?.id !== tab.id) return;
      renderProblems(res.diagnostics || []);
      renderOutline(res.symbols || []);
      updateEditorVisuals();
    } catch {}
  }

  function renderOutline(symbols) {
    if (!symbols || symbols.length === 0) {
      el.outlineList.textContent = "Символы не найдены.";
      return;
    }
    el.outlineList.innerHTML = "";
    const kindLabel = (k) => k === 23 ? "struct" : k === 5 ? "impl" : k === 10 ? "enum" : k === 6 ? "method" : k === 8 ? "field" : k === 13 ? "var" : "func";
    const addNodes = (list, depth) => {
      for (const s of list) {
        const div = document.createElement("div");
        div.className = "outline-item";
        div.style.paddingLeft = `${8 + depth * 14}px`;
        div.innerHTML = `<span class="outline-kind">${kindLabel(s.kind)}</span><span>${escHtml(s.name)}</span>`;
        div.onclick = () => {
          const ln = (s.selectionRange?.start?.line ?? s.range?.start?.line ?? 0) + 1;
          jumpToLine(ln);
        };
        el.outlineList.appendChild(div);
        if (s.children && s.children.length) addNodes(s.children, depth + 1);
      }
    };
    addNodes(symbols, 0);
  }

  async function triggerLspHover() {
    const tab = getActiveTab();
    if (!tab || getExt(tab) !== ".blm" || !state.info?.lspAvailable) return;
    const { line, col } = getCursorLineCol();
    try {
      const res = await apiPost("/api/lsp", {
        action: "hover",
        path: tab.relPath || "",
        content: el.codeInput.value,
        sync: true,
        line: line - 1,
        character: col - 1,
      });
      const val = res?.result?.contents?.value;
      if (!val) { el.hoverCard.classList.add("hidden"); return; }
      el.hoverCard.textContent = val.replace(/```blumscript\n?|```/g, "").trim();
      const top = Math.max(8, PAD_TOP + line * LINE_H - el.codeInput.scrollTop + 4);
      const left = Math.min(el.codeInput.clientWidth - 420, PAD_LEFT + (col - 1) * 8.4 - el.codeInput.scrollLeft);
      el.hoverCard.style.top = `${top}px`;
      el.hoverCard.style.left = `${Math.max(12, left)}px`;
      el.hoverCard.classList.remove("hidden");
    } catch {}
  }

  async function triggerLspDefinition() {
    const tab = getActiveTab();
    if (!tab || getExt(tab) !== ".blm" || !state.info?.lspAvailable) return;
    const { line, col } = getCursorLineCol();
    try {
      const res = await apiPost("/api/lsp", {
        action: "definition",
        path: tab.relPath || "",
        content: el.codeInput.value,
        sync: true,
        line: line - 1,
        character: col - 1,
      });
      const loc = res?.result;
      if (!loc || !loc.range) return;
      const targetLine = (loc.range.start?.line ?? 0) + 1;
      if (loc.relPath && loc.relPath !== (tab.relPath || "")) {
        await openFile(loc.relPath, targetLine);
      } else {
        jumpToLine(targetLine);
      }
    } catch {}
  }

  function hideAutocomplete() {
    el.autocomplete.classList.add("hidden");
    state.acMatches = [];
  }

  async function showAutocomplete(force = false) {
    const pos = el.codeInput.selectionStart;
    const before = el.codeInput.value.slice(0, pos);
    const isMember = /(?:\.|->)\s*[A-Za-z_0-9]*$/.test(before);
    const m = before.match(/([A-Za-z_][A-Za-z0-9_]*)$/);
    const prefix = m ? m[1] : "";
    if (!force && !isMember && prefix.length < 2) {
      hideAutocomplete();
      return;
    }

    let matches = [];
    const tab = getActiveTab();
    if (tab && getExt(tab) === ".blm" && state.info?.lspAvailable && (force || isMember || prefix.length >= 2)) {
      try {
        const { line, col } = getCursorLineCol();
        const res = await apiPost("/api/lsp", {
          action: "completion",
          path: tab.relPath || "",
          content: el.codeInput.value,
          sync: true,
          line: line - 1,
          character: col - 1,
        });
        const lspItems = Array.isArray(res?.result) ? res.result : [];
        matches = lspItems
          .filter((it) => !prefix || it.label.toLowerCase().startsWith(prefix.toLowerCase()))
          .slice(0, 14)
          .map((it) => ({
            label: it.label,
            insert: it.kind === 3 || it.kind === 2 ? `${it.label}()` : it.label,
            cursorBack: it.kind === 3 || it.kind === 2 ? 1 : 0,
            kind: it.detail || "lsp",
          }));
      } catch {}
    }

    if (matches.length === 0 && !isMember) {
      matches = AC_ENTRIES.filter((item) => item.label.toLowerCase().startsWith(prefix.toLowerCase())).slice(0, 12);
    }
    if (matches.length === 0) {
      hideAutocomplete();
      return;
    }
    state.acMatches = matches;
    state.acIndex = 0;

    const { line, col } = getCursorLineCol();
    const top = Math.min(el.codeInput.clientHeight - 230, PAD_TOP + line * LINE_H - el.codeInput.scrollTop + 4);
    const left = Math.min(el.codeInput.clientWidth - 260, PAD_LEFT + col * 8.4 - el.codeInput.scrollLeft);
    el.autocomplete.style.top = `${Math.max(8, top)}px`;
    el.autocomplete.style.left = `${Math.max(12, left)}px`;
    renderAutocomplete();
    el.autocomplete.classList.remove("hidden");
  }

  function renderAutocomplete() {
    el.autocomplete.innerHTML = "";
    state.acMatches.forEach((item, idx) => {
      const row = document.createElement("div");
      row.className = "ac-item" + (idx === state.acIndex ? " active" : "");
      row.innerHTML = `<span>${escHtml(item.label)}</span><span class="ac-kind">${item.kind}</span>`;
      row.onmousedown = (e) => {
        e.preventDefault();
        applyAutocomplete(idx);
      };
      el.autocomplete.appendChild(row);
    });
  }

  function applyAutocomplete(idx) {
    const item = state.acMatches[idx];
    if (!item) return;
    const pos = el.codeInput.selectionStart;
    const val = el.codeInput.value;
    const before = val.slice(0, pos);
    const m = before.match(/([A-Za-z_][A-Za-z0-9_]*)$/);
    const start = m ? pos - m[1].length : pos;
    const nextVal = val.slice(0, start) + item.insert + val.slice(pos);
    el.codeInput.value = nextVal;
    const newPos = start + item.insert.length - (item.cursorBack || 0);
    el.codeInput.setSelectionRange(newPos, newPos);
    hideAutocomplete();
    updateEditorVisuals();
    renderTabs();
  }

  // Output & Runner
  function setOutput(text, status = "idle", timeText = "") {
    el.outputPre.textContent = text;
    el.runStatus.className = `status-pill ${status}`;
    el.runStatus.textContent =
      status === "running" ? "Выполняется..." : status === "ok" ? "Успех" : status === "err" ? "Ошибка" : "Готов";
    el.runTime.textContent = timeText;
  }

  function renderProblems(diags) {
    state.diagnostics = diags || [];
    el.problemsCount.textContent = String(state.diagnostics.length);
    if (state.diagnostics.length === 0) {
      el.problemsList.textContent = "Ошибок компиляции нет.";
      return;
    }
    el.problemsList.innerHTML = "";
    for (const d of state.diagnostics) {
      const row = document.createElement("div");
      row.className = "problem-row";
      row.textContent = `${d.file}:${d.line}: ${d.message}`;
      row.onclick = () => {
        if (d.file && !d.file.endsWith("scratch.blm")) {
          openFile(d.file, d.line);
        } else {
          jumpToLine(d.line);
        }
      };
      el.problemsList.appendChild(row);
    }
  }

  async function runCompiler(action) {
    const tab = getActiveTab();
    if (!tab) {
      setOutput("Нет активного файла для запуска.", "err");
      return;
    }
    if (state.isRunning) return;
    state.isRunning = true;
    tab.content = el.codeInput.value;
    setOutput(`Запуск (${action})...`, "running");

    try {
      const res = await apiPost("/api/run", {
        action,
        path: tab.relPath || "",
        content: tab.content,
        args: el.runArgs.value || "",
      });
      if (tab.relPath) tab.savedContent = tab.content;
      renderTabs();
      renderProblems(res.diagnostics || []);
      updateEditorVisuals();

      let msg = `$ ${res.command}\n`;
      if (res.stdout) msg += `\n${res.stdout}`;
      if (res.stderr) msg += `\n[stderr]\n${res.stderr}`;
      if (res.builtPath && res.ok) msg += `\n[output] ${res.builtPath}`;
      msg += `\n\n--- Завершено с кодом ${res.exitCode} за ${res.elapsedMs} мс ---`;

      setOutput(msg, res.ok ? "ok" : "err", `${res.elapsedMs} ms · exit ${res.exitCode}`);
      if (!res.ok && state.diagnostics.length > 0) {
        switchBottomPanel("problems");
      } else {
        switchBottomPanel("output");
      }
      if (res.ok && (action === "build" || action === "build_elf")) {
        refreshTree();
      }
    } catch (err) {
      setOutput(`Ошибка запуска: ${err.message}`, "err");
    } finally {
      state.isRunning = false;
    }
  }

  function switchBottomPanel(name) {
    document.querySelectorAll(".panel-tab").forEach((b) => b.classList.toggle("active", b.dataset.panel === name));
    $("panel-output").classList.toggle("active", name === "output");
    $("panel-problems").classList.toggle("active", name === "problems");
  }

  // File Tree Explorer
  async function loadDir(relPath) {
    const data = await apiGet(`/api/tree?path=${encodeURIComponent(relPath)}`);
    state.treeCache.set(relPath, data.entries);
    return data.entries;
  }

  async function refreshTree() {
    const dirsToLoad = Array.from(state.expandedDirs);
    await Promise.all(dirsToLoad.map((d) => loadDir(d).catch(() => [])));
    renderTree();
  }

  function renderTree() {
    const filter = (el.treeFilter.value || "").trim().toLowerCase();
    const activeTab = getActiveTab();
    el.fileTree.innerHTML = "";

    function renderDirEntries(relDir, depth) {
      const entries = state.treeCache.get(relDir) || [];
      for (const entry of entries) {
        if (filter && !entry.isDir && !entry.name.toLowerCase().includes(filter)) continue;
        const row = document.createElement("div");
        const isActive = activeTab && activeTab.relPath === entry.relPath;
        const isExpanded = state.expandedDirs.has(entry.relPath);
        row.className = "tree-row" + (isActive ? " active" : "");
        row.style.paddingLeft = `${8 + depth * 14}px`;

        const icon = entry.isDir ? (isExpanded ? "📂" : "📁") : entry.ext === ".blm" ? "📘" : "📄";
        const caret = entry.isDir ? (isExpanded ? "▾" : "▸") : "";
        const extBadge = entry.ext === ".blm" ? '<span class="tree-ext-tag tag-blm">.blm</span>' : "";

        row.innerHTML = `
          <div class="tree-left">
            <span class="tree-caret">${caret}</span>
            <span>${icon}</span>
            <span class="tree-name" title="${escHtml(entry.relPath)}">${escHtml(entry.name)}</span>
            ${extBadge}
          </div>
          <div class="tree-row-btns">
            <button title="Переименовать" data-act="rename">✎</button>
            <button title="Удалить" data-act="delete">🗑</button>
          </div>
        `;

        row.onclick = async (e) => {
          const btnAct = e.target.dataset?.act;
          if (btnAct === "rename") { e.stopPropagation(); await handleRename(entry); return; }
          if (btnAct === "delete") { e.stopPropagation(); await handleDelete(entry); return; }
          if (entry.isDir) {
            if (isExpanded) state.expandedDirs.delete(entry.relPath);
            else {
              state.expandedDirs.add(entry.relPath);
              if (!state.treeCache.has(entry.relPath)) await loadDir(entry.relPath);
            }
            renderTree();
          } else {
            openFile(entry.relPath);
          }
        };

        row.oncontextmenu = (e) => {
          e.preventDefault();
          state.ctxTarget = entry;
          el.ctxMenu.style.left = `${e.clientX}px`;
          el.ctxMenu.style.top = `${e.clientY}px`;
          el.ctxMenu.classList.remove("hidden");
        };
        el.fileTree.appendChild(row);

        if (entry.isDir && (isExpanded || filter)) {
          if (state.treeCache.has(entry.relPath)) renderDirEntries(entry.relPath, depth + 1);
        }
      }
    }
    renderDirEntries("", 0);
  }

  async function handleCreate(kind, parentPath = "") {
    const label = kind === "dir" ? "Новая папка" : "Новый файл";
    const def = kind === "dir" ? "new_folder" : "app.blm";
    const name = await showModal(label, `Папка назначения: ${parentPath || "(корень проекта)"}`, def);
    if (!name) return;
    try {
      const res = await apiPost("/api/fs/create", { parentPath, name, kind });
      if (parentPath) state.expandedDirs.add(parentPath);
      await refreshTree();
      if (!res.isDir) await openFile(res.relPath);
    } catch (err) {
      setOutput(`Ошибка создания: ${err.message}`, "err");
    }
  }

  async function handleRename(entry) {
    const newName = await showModal("Переименовать", `Текущее имя: ${entry.relPath}`, entry.name);
    if (!newName || newName === entry.name) return;
    try {
      const res = await apiPost("/api/fs/rename", { path: entry.relPath, newName });
      const openTab = state.tabs.find((t) => t.relPath === entry.relPath);
      if (openTab) {
        openTab.relPath = res.relPath;
        openTab.name = newName;
        renderTabs();
      }
      await refreshTree();
    } catch (err) {
      setOutput(`Ошибка переименования: ${err.message}`, "err");
    }
  }

  async function handleDelete(entry) {
    if (!confirm(`Удалить "${entry.relPath}"? Это действие необратимо.`)) return;
    try {
      await apiPost("/api/fs/delete", { path: entry.relPath });
      const openTab = state.tabs.find((t) => t.relPath === entry.relPath);
      if (openTab) closeTab(openTab.id);
      await refreshTree();
    } catch (err) {
      setOutput(`Ошибка удаления: ${err.message}`, "err");
    }
  }

  // Tutorials UI
  function renderTutorials() {
    const tuts = window.BLUM_TUTORIALS || [];
    if (!state.activeTutorialId && tuts.length) state.activeTutorialId = tuts[0].id;
    el.tutProgress.textContent = `${state.completedTutorials.size} / ${tuts.length}`;
    el.tutorialList.innerHTML = "";
    for (const t of tuts) {
      const btn = document.createElement("button");
      btn.className = "tut-item" + (t.id === state.activeTutorialId ? " active" : "");
      const done = state.completedTutorials.has(t.id);
      btn.innerHTML = `<span class="tut-title">${escHtml(t.title)}</span><span class="tut-badge">${done ? "✓" : ""}</span>`;
      btn.onclick = () => {
        state.activeTutorialId = t.id;
        renderTutorials();
      };
      el.tutorialList.appendChild(btn);
    }

    const cur = tuts.find((t) => t.id === state.activeTutorialId);
    if (!cur) return;
    el.tutorialDetail.innerHTML = `
      <h3>${escHtml(cur.title)}</h3>
      <p>${escHtml(cur.summary)}</p>
      <div class="tut-actions">
        <button id="tut-open-btn" class="btn-tool">📝 Открыть в редакторе</button>
        <button id="tut-run-btn" class="btn-primary">▶ Запустить урок</button>
      </div>
      <div class="tut-code-preview">${highlightBlumScript(cur.code, ".blm")}</div>
    `;
    $("tut-open-btn").onclick = () => openScratchTab(`${cur.id}.blm`, cur.code);
    $("tut-run-btn").onclick = async () => {
      openScratchTab(`${cur.id}.blm`, cur.code);
      state.completedTutorials.add(cur.id);
      localStorage.setItem("blumstudio_tuts", JSON.stringify(Array.from(state.completedTutorials)));
      renderTutorials();
      await runCompiler("run");
    };
  }

  // Project Search
  async function runProjectSearch() {
    const q = el.searchInput.value.trim();
    if (!q) { el.searchResults.innerHTML = ""; return; }
    el.searchResults.textContent = "Поиск...";
    try {
      const res = await apiGet(`/api/search?q=${encodeURIComponent(q)}`);
      el.searchResults.innerHTML = "";
      if (res.matches.length === 0) {
        el.searchResults.textContent = "Совпадений не найдено.";
        return;
      }
      for (const hit of res.matches) {
        const div = document.createElement("div");
        div.className = "search-hit";
        div.innerHTML = `<div class="search-hit-file">${escHtml(hit.file)}:${hit.line}</div><div class="search-hit-line">${escHtml(hit.text)}</div>`;
        div.onclick = () => openFile(hit.file, hit.line);
        el.searchResults.appendChild(div);
      }
    } catch (err) {
      el.searchResults.textContent = `Ошибка: ${err.message}`;
    }
  }

  // In-file Find
  function updateFindMatches() {
    const q = el.findInput.value;
    if (!q) {
      state.findMatches = [];
      state.findIndex = -1;
      el.findCount.textContent = "0/0";
      return;
    }
    const text = el.codeInput.value.toLowerCase();
    const needle = q.toLowerCase();
    const matches = [];
    let pos = 0;
    while ((pos = text.indexOf(needle, pos)) !== -1) {
      matches.push(pos);
      pos += needle.length;
    }
    state.findMatches = matches;
    state.findIndex = matches.length ? 0 : -1;
    el.findCount.textContent = matches.length ? `1/${matches.length}` : "0/0";
    if (matches.length) selectFindMatch(0);
  }

  function selectFindMatch(idx) {
    if (!state.findMatches.length) return;
    state.findIndex = (idx + state.findMatches.length) % state.findMatches.length;
    const start = state.findMatches[state.findIndex];
    const len = el.findInput.value.length;
    el.findCount.textContent = `${state.findIndex + 1}/${state.findMatches.length}`;
    el.codeInput.focus();
    el.codeInput.setSelectionRange(start, start + len);
    const { line } = getCursorLineCol();
    el.codeInput.scrollTop = Math.max(0, (line - 5) * LINE_H);
    syncScroll();
  }

  // Textarea Editing Ergonomics (Indent, Auto-close pairs, Toggle comment)
  const PAIRS = { "(": ")", "[": "]", "{": "}", '"': '"', "'": "'" };

  el.codeInput.addEventListener("keydown", (e) => {
    if (!el.autocomplete.classList.contains("hidden")) {
      if (e.key === "ArrowDown") { e.preventDefault(); state.acIndex = (state.acIndex + 1) % state.acMatches.length; renderAutocomplete(); return; }
      if (e.key === "ArrowUp") { e.preventDefault(); state.acIndex = (state.acIndex - 1 + state.acMatches.length) % state.acMatches.length; renderAutocomplete(); return; }
      if (e.key === "Enter" || e.key === "Tab") { e.preventDefault(); applyAutocomplete(state.acIndex); return; }
      if (e.key === "Escape") { e.preventDefault(); hideAutocomplete(); return; }
    }

    if (e.ctrlKey && e.code === "Space") {
      e.preventDefault();
      showAutocomplete(true);
      return;
    }

    if (e.ctrlKey && e.key === "/") {
      e.preventDefault();
      const val = el.codeInput.value;
      const start = el.codeInput.selectionStart;
      const lineStart = val.lastIndexOf("\n", start - 1) + 1;
      const lineEndIdx = val.indexOf("\n", start);
      const lineEnd = lineEndIdx === -1 ? val.length : lineEndIdx;
      const line = val.slice(lineStart, lineEnd);
      let newLine;
      let delta;
      if (/^\s*\/\//.test(line)) {
        newLine = line.replace(/^(\s*)\/\/\s?/, "$1");
        delta = newLine.length - line.length;
      } else {
        newLine = line.replace(/^(\s*)/, "$1// ");
        delta = newLine.length - line.length;
      }
      el.codeInput.value = val.slice(0, lineStart) + newLine + val.slice(lineEnd);
      el.codeInput.setSelectionRange(start + delta, start + delta);
      updateEditorVisuals();
      renderTabs();
      return;
    }

    if (e.key === "Tab") {
      e.preventDefault();
      const start = el.codeInput.selectionStart;
      const end = el.codeInput.selectionEnd;
      const val = el.codeInput.value;
      el.codeInput.value = val.slice(0, start) + "    " + val.slice(end);
      el.codeInput.setSelectionRange(start + 4, start + 4);
      updateEditorVisuals();
      renderTabs();
      return;
    }

    if (e.key === "Enter") {
      const start = el.codeInput.selectionStart;
      const end = el.codeInput.selectionEnd;
      const val = el.codeInput.value;
      const lineStart = val.lastIndexOf("\n", start - 1) + 1;
      const curLine = val.slice(lineStart, start);
      const indentMatch = curLine.match(/^(\s*)/);
      let indent = indentMatch ? indentMatch[1] : "";
      const prevChar = val[start - 1];
      const nextChar = val[end];
      e.preventDefault();
      if (prevChar === "{" && nextChar === "}") {
        const insert = `\n${indent}    \n${indent}`;
        el.codeInput.value = val.slice(0, start) + insert + val.slice(end);
        const caret = start + indent.length + 5;
        el.codeInput.setSelectionRange(caret, caret);
      } else {
        if (prevChar === "{") indent += "    ";
        const insert = `\n${indent}`;
        el.codeInput.value = val.slice(0, start) + insert + val.slice(end);
        const caret = start + insert.length;
        el.codeInput.setSelectionRange(caret, caret);
      }
      updateEditorVisuals();
      renderTabs();
      return;
    }

    if (PAIRS[e.key] && !e.ctrlKey && !e.altKey) {
      const start = el.codeInput.selectionStart;
      const end = el.codeInput.selectionEnd;
      if (start === end) {
        const val = el.codeInput.value;
        e.preventDefault();
        el.codeInput.value = val.slice(0, start) + e.key + PAIRS[e.key] + val.slice(end);
        el.codeInput.setSelectionRange(start + 1, start + 1);
        updateEditorVisuals();
        renderTabs();
      }
    }
  });

  el.codeInput.addEventListener("input", () => {
    el.hoverCard.classList.add("hidden");
    updateEditorVisuals();
    renderTabs();
    showAutocomplete(false);
    scheduleLspSync(450);
  });
  el.codeInput.addEventListener("scroll", syncScroll);
  el.codeInput.addEventListener("click", () => {
    hideAutocomplete();
    el.hoverCard.classList.add("hidden");
    updateEditorVisuals();
  });
  el.codeInput.addEventListener("keyup", (e) => {
    if (["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"].includes(e.key)) {
      updateCursorUI();
    }
  });

  // Global Keyboard Shortcuts
  window.addEventListener("keydown", (e) => {
    if (e.ctrlKey && e.key.toLowerCase() === "s") { e.preventDefault(); saveActiveTab(); }
    else if (e.key === "F12") { e.preventDefault(); triggerLspDefinition(); }
    else if (e.ctrlKey && e.key.toLowerCase() === "k") { e.preventDefault(); triggerLspHover(); }
    else if (e.key === "F5" && e.shiftKey) { e.preventDefault(); runCompiler("run_noir"); }
    else if (e.key === "F5") { e.preventDefault(); runCompiler("run"); }
    else if (e.ctrlKey && e.key.toLowerCase() === "b") { e.preventDefault(); runCompiler("build"); }
    else if (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === "f") { e.preventDefault(); switchSideView("search"); el.searchInput.focus(); }
    else if (e.ctrlKey && e.key.toLowerCase() === "f") { e.preventDefault(); el.findBar.classList.remove("hidden"); el.findInput.focus(); el.findInput.select(); }
    else if (e.ctrlKey && e.key.toLowerCase() === "n") { e.preventDefault(); openScratchTab(`scratch_${state.scratchCounter}.blm`, `func main() -> int {\n    print("Hello, BlumScript!");\n    return 0;\n}\n`); }
    else if (e.key === "Escape") { el.findBar.classList.add("hidden"); el.ctxMenu.classList.add("hidden"); el.hoverCard.classList.add("hidden"); hideAutocomplete(); }
  });

  window.addEventListener("click", () => el.ctxMenu.classList.add("hidden"));

  // Sidebar & Panel switching
  function switchSideView(viewName) {
    document.querySelectorAll(".act-btn").forEach((b) => b.classList.toggle("active", b.dataset.view === viewName));
    document.querySelectorAll(".side-view").forEach((s) => s.classList.toggle("active", s.id === `view-${viewName}`));
  }
  document.querySelectorAll(".act-btn").forEach((btn) => {
    btn.onclick = () => switchSideView(btn.dataset.view);
  });
  document.querySelectorAll(".panel-tab").forEach((btn) => {
    btn.onclick = () => switchBottomPanel(btn.dataset.panel);
  });

  // Resizers
  function setupResizer(resizerId, onDrag) {
    const r = $(resizerId);
    r.onmousedown = (e) => {
      e.preventDefault();
      const move = (ev) => onDrag(ev);
      const up = () => { window.removeEventListener("mousemove", move); window.removeEventListener("mouseup", up); };
      window.addEventListener("mousemove", move);
      window.addEventListener("mouseup", up);
    };
  }
  setupResizer("resizer-v", (ev) => {
    const w = Math.max(200, Math.min(540, ev.clientX - 46));
    $("sidebar").style.width = `${w}px`;
  });
  setupResizer("resizer-h", (ev) => {
    const h = Math.max(90, Math.min(window.innerHeight - 200, window.innerHeight - ev.clientY - 24));
    $("bottom-panel").style.height = `${h}px`;
  });

  // Toolbar bindings
  $("btn-run").onclick = () => runCompiler("run");
  $("btn-run-noir").onclick = () => runCompiler("run_noir");
  $("btn-check").onclick = () => runCompiler("check");
  $("btn-build").onclick = () => runCompiler("build");
  $("btn-build-elf").onclick = () => runCompiler("build_elf");
  $("btn-ast").onclick = () => runCompiler("ast");
  $("btn-tokens").onclick = () => runCompiler("tokens");
  $("btn-save").onclick = saveActiveTab;
  $("btn-new-scratch").onclick = () => openScratchTab(`scratch_${state.scratchCounter}.blm`, `func main() -> int {\n    print("Hello, BlumScript!");\n    return 0;\n}\n`);
  $("btn-clear-out").onclick = () => setOutput("", "idle", "");
  $("btn-new-file").onclick = () => handleCreate("file", "");
  $("btn-new-dir").onclick = () => handleCreate("dir", "");
  $("btn-refresh-tree").onclick = refreshTree;
  el.treeFilter.oninput = renderTree;
  $("btn-project-search").onclick = runProjectSearch;
  el.searchInput.onkeydown = (e) => { if (e.key === "Enter") runProjectSearch(); };
  el.findInput.oninput = updateFindMatches;
  $("find-next").onclick = () => selectFindMatch(state.findIndex + 1);
  $("find-prev").onclick = () => selectFindMatch(state.findIndex - 1);
  $("find-close").onclick = () => el.findBar.classList.add("hidden");

  $("btn-switch-ws").onclick = async () => {
    const newPath = await showModal("Сменить папку проекта", "Введите путь к локальной папке:", state.info?.workspace || "");
    if (!newPath) return;
    try {
      const res = await apiPost("/api/workspace", { path: newPath });
      state.info = res;
      el.wsName.textContent = res.workspaceName;
      state.tabs = [];
      state.activeTabId = null;
      state.expandedDirs = new Set([""]);
      state.treeCache.clear();
      await refreshTree();
      renderTabs();
      updateEditorVisuals();
      setOutput(`Открыта папка: ${res.workspace}`, "idle");
    } catch (err) {
      setOutput(`Ошибка смены папки: ${err.message}`, "err");
    }
  };

  el.ctxMenu.onclick = async (e) => {
    const act = e.target.dataset?.ctx;
    const entry = state.ctxTarget;
    if (!act || !entry) return;
    el.ctxMenu.classList.add("hidden");
    const targetDir = entry.isDir ? entry.relPath : (entry.relPath.includes("/") ? entry.relPath.split("/").slice(0, -1).join("/") : "");
    if (act === "open") {
      if (!entry.isDir) openFile(entry.relPath);
    } else if (act === "new-file") {
      handleCreate("file", targetDir);
    } else if (act === "new-dir") {
      handleCreate("dir", targetDir);
    } else if (act === "rename") {
      handleRename(entry);
    } else if (act === "delete") {
      handleDelete(entry);
    }
  };

  $("btn-refresh-outline").onclick = runLspSync;

  // Boot
  async function init() {
    try {
      const info = await apiGet("/api/info");
      state.info = info;
      el.wsName.textContent = info.workspaceName;
      el.blumscBadge.textContent = info.blumscVersion || "blumsc";
      if (info.lspAvailable) {
        el.lspBadge.textContent = "LSP ✓";
        el.lspBadge.classList.remove("hidden");
      }
      renderTutorials();
      await refreshTree();
      if (state.tabs.length === 0) {
        openFile("examples/hello.blm").catch(() => {
          openScratchTab("hello.blm", window.BLUM_TUTORIALS[0].code);
        });
      }
      scheduleLspSync(150);
    } catch (err) {
      setOutput(`Ошибка инициализации студии: ${err.message}`, "err");
    }
  }

  init();
})();
