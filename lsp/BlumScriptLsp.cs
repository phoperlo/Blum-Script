using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;
using System.Web.Script.Serialization;

namespace BlumScriptLsp
{
    internal sealed class SymbolInfo
    {
        public string Name;
        public string Kind;      // func, method, struct, enum, extern, var, field
        public string Owner;     // struct name for methods/fields
        public string Signature;
        public string Doc;
        public string FilePath;
        public int Line;         // 0-based
        public int Col;          // 0-based
        public int EndCol;
        public string[] Params;
        public List<SymbolInfo> Children = new List<SymbolInfo>();
    }

    internal static class Program
    {
        private static readonly JavaScriptSerializer Json = new JavaScriptSerializer { MaxJsonLength = 67108864 };
        private static readonly object WriteLock = new object();
        private static readonly Dictionary<string, string> OpenDocs = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        private static string WorkspaceRoot = "";
        private static string BlumscPath = "";

        private static readonly Dictionary<string, string> BuiltinDocs = new Dictionary<string, string>
        {
            { "print", "func print(...) -> void\nВыводит значения в stdout с переводом строки." },
            { "input", "func input() -> string\nЧитает строку из stdin." },
            { "len", "func len(s: string) -> int\nВозвращает длину строки в байтах." },
            { "malloc", "func malloc(size: int) -> *void\nВыделяет блок памяти в куче." },
            { "free", "func free(ptr: *void) -> void\nОсвобождает память, выделенную через malloc." },
            { "memcpy", "func memcpy(dst: *void, src: *void, n: int) -> *void\nКопирует n байт из src в dst." },
            { "memset", "func memset(dst: *void, val: int, n: int) -> *void\nЗаполняет n байт значением val." },
            { "memcmp", "func memcmp(a: *void, b: *void, n: int) -> int\nСравнивает n байт памяти." },
            { "strlen", "func strlen(s: string) -> int\nДлина C-строки." },
            { "strcmp", "func strcmp(a: string, b: string) -> int\nЛексикографическое сравнение строк." },
            { "open", "func open(path: string, mode: int) -> *void\nОткрывает файл (0 = read, 1 = write/create)." },
            { "read", "func read(h: *void, buf: *byte, n: int) -> int\nЧитает до n байт из файлового дескриптора." },
            { "write", "func write(h: *void, buf: *byte, n: int) -> int\nЗаписывает n байт в файловый дескриптор." },
            { "close", "func close(h: *void) -> void\nЗакрывает файловый дескриптор." },
            { "file_size", "func file_size(h: *void) -> int\nРазмер открытого файла в байтах." },
            { "read_file", "func read_file(path: string) -> string\nЧитает весь файл в строку (освобождать через free)." },
            { "write_file", "func write_file(path: string, data: string) -> bool\nЗаписывает строку в файл." },
            { "file_exists", "func file_exists(path: string) -> bool\nПроверяет существование файла." },
            { "delete_file", "func delete_file(path: string) -> bool\nУдаляет файл." },
            { "exec", "func exec(cmd: string) -> int\nВыполняет команду синхронно и возвращает код выхода." },
            { "spawn", "func spawn(cmd: string) -> *void\nЗапускает подпроцесс асинхронно." },
            { "wait", "func wait(proc: *void) -> int\nОжидает завершения подпроцесса." },
            { "exit", "func exit(code: int) -> void\nНемедленно завершает процесс с кодом code." },
            { "sleep_ms", "func sleep_ms(ms: int) -> void\nПриостанавливает поток на ms миллисекунд." },
            { "ticks_ms", "func ticks_ms() -> int\nМонотонный счётчик миллисекунд." },
            { "getenv", "func getenv(name: string) -> string\nЧитает переменную окружения." },
            { "exe_path", "func exe_path() -> string\nПуть к текущему исполняемому файлу." },
            { "argc", "func argc() -> int\nЧисло аргументов командной строки." },
            { "argv", "func argv(i: int) -> string\nАргумент командной строки с индексом i." },
            { "to_int", "func to_int(v: float|bool|char) -> int\nПреобразование в int." },
            { "to_float", "func to_float(v: int) -> float\nПреобразование в float." },
            { "sizeof", "sizeof(Type | expr) -> int\nРазмер типа или выражения в байтах." },
            { "cast", "cast<TargetType>(expr)\nЯвное приведение типа." },
            { "va_int", "func va_int(slot: int) -> int\nЧтение целочисленного varargs-слота." },
            { "va_float", "func va_float(slot: int) -> float\nЧтение float varargs-слота." }
        };

        private static readonly string[] Keywords = {
            "let", "var", "func", "if", "else", "while", "do", "for", "switch", "case",
            "default", "enum", "return", "break", "continue", "defer", "struct", "impl",
            "import", "extern", "asm", "sizeof", "cast", "and", "or", "not", "true", "false", "null", "self"
        };

        private static readonly string[] PrimTypes = {
            "void", "bool", "char", "byte", "int", "uint", "float", "string"
        };

        public static int Main(string[] args)
        {
            for (int i = 0; i < args.Length; i++)
            {
                if (args[i] == "--version")
                {
                    Console.WriteLine("blumsc-lsp 1.2.0");
                    return 0;
                }
                if (args[i] == "--blumsc" && i + 1 < args.Length)
                {
                    BlumscPath = args[++i];
                }
            }

            Stream input = Console.OpenStandardInput();
            Stream output = Console.OpenStandardOutput();
            bool exitRequested = false;

            while (!exitRequested)
            {
                string payload = ReadMessage(input);
                if (payload == null) break;

                Dictionary<string, object> msg;
                try
                {
                    msg = Json.DeserializeObject(payload) as Dictionary<string, object>;
                }
                catch
                {
                    continue;
                }
                if (msg == null) continue;

                string method = msg.ContainsKey("method") ? Convert.ToString(msg["method"]) : null;
                object id = msg.ContainsKey("id") ? msg["id"] : null;
                var parms = msg.ContainsKey("params") ? msg["params"] as Dictionary<string, object> : null;

                if (method == null) continue;

                try
                {
                    switch (method)
                    {
                        case "initialize":
                            HandleInitialize(output, id, parms);
                            break;
                        case "initialized":
                            break;
                        case "shutdown":
                            SendResponse(output, id, null);
                            break;
                        case "exit":
                            exitRequested = true;
                            break;
                        case "textDocument/didOpen":
                            HandleDidOpen(output, parms);
                            break;
                        case "textDocument/didChange":
                            HandleDidChange(output, parms);
                            break;
                        case "textDocument/didSave":
                            HandleDidSave(output, parms);
                            break;
                        case "textDocument/didClose":
                            HandleDidClose(output, parms);
                            break;
                        case "textDocument/completion":
                            HandleCompletion(output, id, parms);
                            break;
                        case "textDocument/hover":
                            HandleHover(output, id, parms);
                            break;
                        case "textDocument/definition":
                            HandleDefinition(output, id, parms);
                            break;
                        case "textDocument/documentSymbol":
                            HandleDocumentSymbol(output, id, parms);
                            break;
                        case "textDocument/signatureHelp":
                            HandleSignatureHelp(output, id, parms);
                            break;
                        default:
                            if (id != null) SendResponse(output, id, null);
                            break;
                    }
                }
                catch (Exception ex)
                {
                    if (id != null)
                    {
                        SendError(output, id, -32603, ex.Message);
                    }
                }
            }
            return 0;
        }

        private static string ReadMessage(Stream s)
        {
            var headerBytes = new List<byte>(128);
            int state = 0;
            while (true)
            {
                int b = s.ReadByte();
                if (b < 0) return null;
                headerBytes.Add((byte)b);
                if (b == '\r' && (state == 0 || state == 2)) state++;
                else if (b == '\n' && (state == 1 || state == 3))
                {
                    state++;
                    if (state == 4) break;
                }
                else state = 0;
            }

            string headers = Encoding.ASCII.GetString(headerBytes.ToArray());
            int contentLength = -1;
            foreach (string line in headers.Split(new[] { "\r\n" }, StringSplitOptions.RemoveEmptyEntries))
            {
                int colon = line.IndexOf(':');
                if (colon > 0 && line.Substring(0, colon).Trim().Equals("Content-Length", StringComparison.OrdinalIgnoreCase))
                {
                    int.TryParse(line.Substring(colon + 1).Trim(), out contentLength);
                }
            }
            if (contentLength < 0) return null;

            byte[] buf = new byte[contentLength];
            int read = 0;
            while (read < contentLength)
            {
                int n = s.Read(buf, read, contentLength - read);
                if (n <= 0) return null;
                read += n;
            }
            return Encoding.UTF8.GetString(buf);
        }

        private static void WriteMessage(Stream output, Dictionary<string, object> msg)
        {
            string json = Json.Serialize(msg);
            byte[] body = Encoding.UTF8.GetBytes(json);
            byte[] header = Encoding.ASCII.GetBytes("Content-Length: " + body.Length + "\r\n\r\n");
            lock (WriteLock)
            {
                output.Write(header, 0, header.Length);
                output.Write(body, 0, body.Length);
                output.Flush();
            }
        }

        private static void SendResponse(Stream output, object id, object result)
        {
            WriteMessage(output, new Dictionary<string, object> {
                { "jsonrpc", "2.0" },
                { "id", id },
                { "result", result }
            });
        }

        private static void SendError(Stream output, object id, int code, string message)
        {
            WriteMessage(output, new Dictionary<string, object> {
                { "jsonrpc", "2.0" },
                { "id", id },
                { "error", new Dictionary<string, object> { { "code", code }, { "message", message } } }
            });
        }

        private static void SendNotification(Stream output, string method, object parms)
        {
            WriteMessage(output, new Dictionary<string, object> {
                { "jsonrpc", "2.0" },
                { "method", method },
                { "params", parms }
            });
        }

        private static string UriToPath(string uri)
        {
            if (string.IsNullOrEmpty(uri)) return "";
            if (!uri.StartsWith("file://", StringComparison.OrdinalIgnoreCase)) return uri;
            try
            {
                return new Uri(uri).LocalPath;
            }
            catch
            {
                return uri;
            }
        }

        private static string PathToUri(string path)
        {
            if (string.IsNullOrEmpty(path)) return "";
            try
            {
                return new Uri(Path.GetFullPath(path)).AbsoluteUri;
            }
            catch
            {
                return path;
            }
        }

        private static string ResolveBlumsc()
        {
            if (!string.IsNullOrEmpty(BlumscPath) && File.Exists(BlumscPath)) return BlumscPath;
            var candidates = new List<string>();
            if (!string.IsNullOrEmpty(WorkspaceRoot))
            {
                candidates.Add(Path.Combine(WorkspaceRoot, @"target\release\blumsc_self.exe"));
                candidates.Add(Path.Combine(WorkspaceRoot, @"target\release\blumsc.exe"));
            }
            string selfDir = Path.GetDirectoryName(typeof(Program).Assembly.Location) ?? "";
            if (!string.IsNullOrEmpty(selfDir))
            {
                candidates.Add(Path.Combine(selfDir, "blumsc.exe"));
                candidates.Add(Path.Combine(selfDir, "blumsc_self.exe"));
                var dp = Directory.GetParent(selfDir);
                string parent = dp != null ? dp.FullName : "";
                if (!string.IsNullOrEmpty(parent))
                {
                    candidates.Add(Path.Combine(parent, @"target\release\blumsc_self.exe"));
                    candidates.Add(Path.Combine(parent, @"bin\blumsc.exe"));
                }
            }
            string localApp = Environment.GetEnvironmentVariable("LOCALAPPDATA") ?? "";
            if (!string.IsNullOrEmpty(localApp))
            {
                candidates.Add(Path.Combine(localApp, @"BlumScript\bin\blumsc.exe"));
            }
            foreach (string c in candidates)
            {
                if (!string.IsNullOrEmpty(c) && File.Exists(c))
                {
                    BlumscPath = c;
                    return c;
                }
            }
            string pathEnv = Environment.GetEnvironmentVariable("PATH") ?? "";
            foreach (string dir in pathEnv.Split(';'))
            {
                if (string.IsNullOrWhiteSpace(dir)) continue;
                string p = Path.Combine(dir.Trim(), "blumsc.exe");
                if (File.Exists(p))
                {
                    BlumscPath = p;
                    return p;
                }
            }
            return null;
        }

        private static void HandleInitialize(Stream output, object id, Dictionary<string, object> parms)
        {
            if (parms != null)
            {
                if (parms.ContainsKey("rootUri") && parms["rootUri"] != null)
                    WorkspaceRoot = UriToPath(Convert.ToString(parms["rootUri"]));
                else if (parms.ContainsKey("rootPath") && parms["rootPath"] != null)
                    WorkspaceRoot = Convert.ToString(parms["rootPath"]);
            }
            ResolveBlumsc();

            var capabilities = new Dictionary<string, object>
            {
                { "textDocumentSync", new Dictionary<string, object> {
                    { "openClose", true },
                    { "change", 1 }, // Full text sync
                    { "save", new Dictionary<string, object> { { "includeText", true } } }
                }},
                { "completionProvider", new Dictionary<string, object> {
                    { "triggerCharacters", new[] { ".", ">", ":" } },
                    { "resolveProvider", false }
                }},
                { "hoverProvider", true },
                { "definitionProvider", true },
                { "documentSymbolProvider", true },
                { "signatureHelpProvider", new Dictionary<string, object> {
                    { "triggerCharacters", new[] { "(", "," } }
                }}
            };

            SendResponse(output, id, new Dictionary<string, object> {
                { "capabilities", capabilities },
                { "serverInfo", new Dictionary<string, object> {
                    { "name", "blumsc-lsp" },
                    { "version", "1.2.0" }
                }}
            });
        }

        private static string GetDocText(string uri)
        {
            string text;
            if (OpenDocs.TryGetValue(uri, out text)) return text;
            string p = UriToPath(uri);
            if (!string.IsNullOrEmpty(p) && File.Exists(p)) return File.ReadAllText(p, Encoding.UTF8);
            return "";
        }

        private static Dictionary<string, object> GetDict(Dictionary<string, object> d, string key)
        {
            return d != null && d.ContainsKey(key) ? d[key] as Dictionary<string, object> : null;
        }

        private static string GetStr(Dictionary<string, object> d, string key, string def = "")
        {
            return d != null && d.ContainsKey(key) && d[key] != null ? Convert.ToString(d[key]) : def;
        }

        private static int GetInt(Dictionary<string, object> d, string key, int def = 0)
        {
            return d != null && d.ContainsKey(key) && d[key] != null ? Convert.ToInt32(d[key]) : def;
        }

        private static void HandleDidOpen(Stream output, Dictionary<string, object> parms)
        {
            var td = GetDict(parms, "textDocument");
            if (td == null) return;
            string uri = GetStr(td, "uri");
            string text = GetStr(td, "text");
            OpenDocs[uri] = text;
            PublishDiagnostics(output, uri, text);
        }

        private static void HandleDidChange(Stream output, Dictionary<string, object> parms)
        {
            var td = GetDict(parms, "textDocument");
            var changes = parms != null && parms.ContainsKey("contentChanges") ? parms["contentChanges"] as ArrayList : null;
            if (td == null || changes == null || changes.Count == 0) return;
            string uri = GetStr(td, "uri");
            var last = changes[changes.Count - 1] as Dictionary<string, object>;
            if (last == null || !last.ContainsKey("text")) return;
            string text = GetStr(last, "text");
            OpenDocs[uri] = text;
            PublishDiagnostics(output, uri, text);
        }

        private static void HandleDidSave(Stream output, Dictionary<string, object> parms)
        {
            var td = GetDict(parms, "textDocument");
            if (td == null) return;
            string uri = GetStr(td, "uri");
            string text = parms != null && parms.ContainsKey("text") && parms["text"] != null
                ? Convert.ToString(parms["text"])
                : GetDocText(uri);
            OpenDocs[uri] = text;
            PublishDiagnostics(output, uri, text);
        }

        private static void HandleDidClose(Stream output, Dictionary<string, object> parms)
        {
            var td = GetDict(parms, "textDocument");
            if (td == null) return;
            string uri = GetStr(td, "uri");
            OpenDocs.Remove(uri);
            SendNotification(output, "textDocument/publishDiagnostics", new Dictionary<string, object> {
                { "uri", uri },
                { "diagnostics", new object[0] }
            });
        }

        private static void PublishDiagnostics(Stream output, string uri, string text)
        {
            string compiler = ResolveBlumsc();
            var diags = new List<Dictionary<string, object>>();
            if (string.IsNullOrEmpty(compiler))
            {
                SendNotification(output, "textDocument/publishDiagnostics", new Dictionary<string, object> {
                    { "uri", uri },
                    { "diagnostics", diags.ToArray() }
                });
                return;
            }

            string origPath = UriToPath(uri);
            string baseDir = !string.IsNullOrEmpty(origPath) && Directory.Exists(Path.GetDirectoryName(origPath))
                ? Path.GetDirectoryName(origPath)
                : Path.GetTempPath();
            string tmpPath = Path.Combine(baseDir, ".blumsc_lsp_" + Process.GetCurrentProcess().Id + ".blm");

            try
            {
                File.WriteAllText(tmpPath, text.Replace("\r\n", "\n"), new UTF8Encoding(false));
                var psi = new ProcessStartInfo
                {
                    FileName = compiler,
                    Arguments = "check \"" + tmpPath + "\" --no-update",
                    WorkingDirectory = !string.IsNullOrEmpty(WorkspaceRoot) && Directory.Exists(WorkspaceRoot) ? WorkspaceRoot : baseDir,
                    UseShellExecute = false,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    CreateNoWindow = true,
                    StandardOutputEncoding = Encoding.UTF8,
                    StandardErrorEncoding = Encoding.UTF8
                };
                psi.EnvironmentVariables["BLUMSC_NO_UPDATE"] = "1";
                using (var proc = Process.Start(psi))
                {
                    string stdout = proc.StandardOutput.ReadToEnd();
                    string stderr = proc.StandardError.ReadToEnd();
                    proc.WaitForExit(8000);
                    string combined = stdout + "\n" + stderr;
                    if (proc.ExitCode != 0)
                    {
                        var rx = new Regex(@"^(?:error:\s*)?(.+?):(\d+):\s*(.+)$", RegexOptions.Multiline);
                        string[] lines = text.Split('\n');
                        foreach (Match m in rx.Matches(combined))
                        {
                            int ln = 1;
                            int.TryParse(m.Groups[2].Value, out ln);
                            int zeroLn = Math.Max(0, Math.Min(lines.Length - 1, ln - 1));
                            int lineLen = zeroLn >= 0 && zeroLn < lines.Length ? lines[zeroLn].TrimEnd('\r').Length : 1;
                            diags.Add(new Dictionary<string, object> {
                                { "range", new Dictionary<string, object> {
                                    { "start", new Dictionary<string, object> { { "line", zeroLn }, { "character", 0 } } },
                                    { "end", new Dictionary<string, object> { { "line", zeroLn }, { "character", Math.Max(1, lineLen) } } }
                                }},
                                { "severity", 1 },
                                { "source", "blumsc" },
                                { "message", m.Groups[3].Value.Trim() }
                            });
                        }
                    }
                }
            }
            catch
            {
                // Keep LSP resilient
            }
            finally
            {
                try { if (File.Exists(tmpPath)) File.Delete(tmpPath); } catch { }
            }

            SendNotification(output, "textDocument/publishDiagnostics", new Dictionary<string, object> {
                { "uri", uri },
                { "diagnostics", diags.ToArray() }
            });
        }

        private static string ResolveImportPath(string currentFile, string importRel)
        {
            var searchRoots = new List<string>();
            if (!string.IsNullOrEmpty(currentFile)) searchRoots.Add(Path.GetDirectoryName(currentFile) ?? "");
            if (!string.IsNullOrEmpty(WorkspaceRoot)) searchRoots.Add(WorkspaceRoot);
            string compiler = ResolveBlumsc();
            if (!string.IsNullOrEmpty(compiler))
            {
                string d0 = Path.GetDirectoryName(compiler) ?? "";
                var dp1 = Directory.GetParent(d0);
                string d1 = dp1 != null ? dp1.FullName : "";
                var dp2 = string.IsNullOrEmpty(d1) ? null : Directory.GetParent(d1);
                string d2 = dp2 != null ? dp2.FullName : "";
                searchRoots.Add(d0);
                searchRoots.Add(d1);
                searchRoots.Add(d2);
            }
            string clean = importRel.Replace('/', Path.DirectorySeparatorChar);
            foreach (string r in searchRoots)
            {
                if (string.IsNullOrEmpty(r)) continue;
                string cand = Path.Combine(r, clean);
                if (File.Exists(cand)) return Path.GetFullPath(cand);
                if (File.Exists(cand + ".blm")) return Path.GetFullPath(cand + ".blm");
            }
            return null;
        }

        private static List<SymbolInfo> ParseDocumentSymbols(string filePath, string text)
        {
            var syms = new List<SymbolInfo>();
            string[] lines = text.Split('\n');
            SymbolInfo currentContainer = null;
            int containerDepth = -1;
            int braceDepth = 0;

            var fnRx = new Regex(@"^\s*(?:extern\s+""[^""]*""\s+)?func\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]*>)?\s*\(([^)]*)\)\s*(?:->\s*([^\{\;]+))?");
            var extRx = new Regex(@"^\s*extern\s+""([^""]*)""\s+func\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(([^)]*)\)\s*(?:->\s*([^\;]+))?");
            var structRx = new Regex(@"^\s*(?:@\w+\s+)*struct\s+([A-Za-z_][A-Za-z0-9_]*)(?:<([^>]*)>)?");
            var implRx = new Regex(@"^\s*impl\s+([A-Za-z_][A-Za-z0-9_]*)(?:<([^>]*)>)?");
            var enumRx = new Regex(@"^\s*enum\s+([A-Za-z_][A-Za-z0-9_]*)");
            var varRx = new Regex(@"^\s*(?:let|var)\s+([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^=;]+)");
            var fieldRx = new Regex(@"^\s*([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^;]+);");

            for (int i = 0; i < lines.Length; i++)
            {
                string raw = lines[i].TrimEnd('\r');
                string trimmed = raw.Trim();

                // Collect leading // comments for docstrings
                Func<int, string> collectDoc = (idx) => {
                    var docLines = new List<string>();
                    for (int k = idx - 1; k >= 0; k--)
                    {
                        string t = lines[k].Trim();
                        if (t.StartsWith("//")) docLines.Insert(0, t.Substring(2).Trim());
                        else break;
                    }
                    return string.Join("\n", docLines);
                };

                Match em = extRx.Match(raw);
                if (em.Success)
                {
                    string name = em.Groups[2].Value;
                    int col = raw.IndexOf(name, StringComparison.Ordinal);
                    syms.Add(new SymbolInfo {
                        Name = name, Kind = "extern", FilePath = filePath, Line = i, Col = col, EndCol = col + name.Length,
                        Signature = trimmed.TrimEnd(';'),
                        Doc = collectDoc(i),
                        Params = SplitParams(em.Groups[3].Value)
                    });
                }
                else
                {
                    Match fm = fnRx.Match(raw);
                    if (fm.Success)
                    {
                        string name = fm.Groups[1].Value;
                        int col = raw.IndexOf(name, StringComparison.Ordinal);
                        bool inImpl = currentContainer != null && currentContainer.Kind == "impl";
                        var sym = new SymbolInfo {
                            Name = name,
                            Kind = inImpl ? "method" : "func",
                            Owner = inImpl ? currentContainer.Name : null,
                            FilePath = filePath,
                            Line = i, Col = col, EndCol = col + name.Length,
                            Signature = trimmed.TrimEnd('{').Trim(),
                            Doc = collectDoc(i),
                            Params = SplitParams(fm.Groups[2].Value)
                        };
                        if (inImpl) currentContainer.Children.Add(sym);
                        syms.Add(sym);
                    }
                }

                Match sm = structRx.Match(raw);
                if (sm.Success)
                {
                    string name = sm.Groups[1].Value;
                    int col = raw.IndexOf(name, StringComparison.Ordinal);
                    var sym = new SymbolInfo {
                        Name = name, Kind = "struct", FilePath = filePath, Line = i, Col = col, EndCol = col + name.Length,
                        Signature = "struct " + name + (sm.Groups[2].Success ? "<" + sm.Groups[2].Value + ">" : ""),
                        Doc = collectDoc(i)
                    };
                    syms.Add(sym);
                    currentContainer = sym;
                    containerDepth = braceDepth + 1;
                }
                else
                {
                    Match im = implRx.Match(raw);
                    if (im.Success)
                    {
                        string name = im.Groups[1].Value;
                        int col = raw.IndexOf(name, StringComparison.Ordinal);
                        var sym = new SymbolInfo {
                            Name = name, Kind = "impl", FilePath = filePath, Line = i, Col = col, EndCol = col + name.Length,
                            Signature = "impl " + name + (im.Groups[2].Success ? "<" + im.Groups[2].Value + ">" : ""),
                            Doc = collectDoc(i)
                        };
                        syms.Add(sym);
                        currentContainer = sym;
                        containerDepth = braceDepth + 1;
                    }
                    else
                    {
                        Match enm = enumRx.Match(raw);
                        if (enm.Success)
                        {
                            string name = enm.Groups[1].Value;
                            int col = raw.IndexOf(name, StringComparison.Ordinal);
                            var sym = new SymbolInfo {
                                Name = name, Kind = "enum", FilePath = filePath, Line = i, Col = col, EndCol = col + name.Length,
                                Signature = "enum " + name, Doc = collectDoc(i)
                            };
                            syms.Add(sym);
                            currentContainer = sym;
                            containerDepth = braceDepth + 1;
                        }
                        else if (currentContainer != null && currentContainer.Kind == "struct")
                        {
                            Match fld = fieldRx.Match(raw);
                            if (fld.Success)
                            {
                                string fname = fld.Groups[1].Value;
                                int col = raw.IndexOf(fname, StringComparison.Ordinal);
                                var fs = new SymbolInfo {
                                    Name = fname, Kind = "field", Owner = currentContainer.Name,
                                    FilePath = filePath, Line = i, Col = col, EndCol = col + fname.Length,
                                    Signature = fname + ": " + fld.Groups[2].Value.Trim()
                                };
                                currentContainer.Children.Add(fs);
                                syms.Add(fs);
                            }
                        }
                    }
                }

                Match vm = varRx.Match(raw);
                if (vm.Success && braceDepth <= 1)
                {
                    string name = vm.Groups[1].Value;
                    int col = raw.IndexOf(name, StringComparison.Ordinal);
                    syms.Add(new SymbolInfo {
                        Name = name, Kind = "var", FilePath = filePath, Line = i, Col = col, EndCol = col + name.Length,
                        Signature = trimmed.TrimEnd(';')
                    });
                }

                foreach (char ch in raw)
                {
                    if (ch == '{') braceDepth++;
                    else if (ch == '}')
                    {
                        braceDepth--;
                        if (currentContainer != null && braceDepth < containerDepth)
                        {
                            currentContainer = null;
                            containerDepth = -1;
                        }
                    }
                }
            }
            return syms;
        }

        private static string[] SplitParams(string paramList)
        {
            if (string.IsNullOrWhiteSpace(paramList)) return new string[0];
            var parts = new List<string>();
            foreach (string p in paramList.Split(','))
            {
                string t = p.Trim();
                if (!string.IsNullOrEmpty(t)) parts.Add(t);
            }
            return parts.ToArray();
        }

        private static List<SymbolInfo> CollectWorkspaceAndImportSymbols(string uri, string text)
        {
            string filePath = UriToPath(uri);
            var all = new List<SymbolInfo>();
            var visited = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            Action<string, string, int> walk = null;
            walk = (fpath, src, depth) =>
            {
                if (depth > 8) return;
                string key = string.IsNullOrEmpty(fpath) ? uri : Path.GetFullPath(fpath);
                if (visited.Contains(key)) return;
                visited.Add(key);

                all.AddRange(ParseDocumentSymbols(fpath, src));
                var impRx = new Regex(@"^\s*import\s+""([^""]+)""\s*;", RegexOptions.Multiline);
                foreach (Match m in impRx.Matches(src))
                {
                    string resolved = ResolveImportPath(fpath, m.Groups[1].Value);
                    if (!string.IsNullOrEmpty(resolved) && File.Exists(resolved))
                    {
                        walk(resolved, File.ReadAllText(resolved, Encoding.UTF8), depth + 1);
                    }
                }
            };

            walk(filePath, text, 0);
            return all;
        }

        private static string GetWordAt(string text, int line, int character, out string beforeCursor)
        {
            string[] lines = text.Split('\n');
            beforeCursor = "";
            if (line < 0 || line >= lines.Length) return "";
            string ln = lines[line].TrimEnd('\r');
            int col = Math.Max(0, Math.Min(character, ln.Length));
            beforeCursor = ln.Substring(0, col);
            int start = col;
            while (start > 0 && IsIdentChar(ln[start - 1])) start--;
            int end = col;
            while (end < ln.Length && IsIdentChar(ln[end])) end++;
            return ln.Substring(start, end - start);
        }

        private static bool IsIdentChar(char c)
        {
            return char.IsLetterOrDigit(c) || c == '_';
        }

        private static string GuessVarType(string text, string varName)
        {
            var rx = new Regex(@"\b(?:let|var)\s+" + Regex.Escape(varName) + @"\s*:\s*([A-Za-z_][A-Za-z0-9_<>*]*)");
            Match m = rx.Match(text);
            if (!m.Success) return null;
            string t = m.Groups[1].Value.TrimStart('*');
            int lt = t.IndexOf('<');
            return lt > 0 ? t.Substring(0, lt) : t;
        }

        private static void HandleCompletion(Stream output, object id, Dictionary<string, object> parms)
        {
            var td = GetDict(parms, "textDocument");
            var pos = GetDict(parms, "position");
            string uri = GetStr(td, "uri");
            int line = GetInt(pos, "line", 0);
            int ch = GetInt(pos, "character", 0);

            string text = GetDocText(uri);
            string before;
            GetWordAt(text, line, ch, out before);

            var allSyms = CollectWorkspaceAndImportSymbols(uri, text);
            var items = new List<Dictionary<string, object>>();
            var seen = new HashSet<string>();

            // Check dot/arrow member access: e.g., v. or self-> or Vec<int>.
            Match dotM = Regex.Match(before, @"([A-Za-z_][A-Za-z0-9_]*)(?:<[^>]*>)?\s*(\.|->)\s*([A-Za-z_0-9]*)$");
            if (dotM.Success)
            {
                string recv = dotM.Groups[1].Value;
                string ownerType = GuessVarType(text, recv) ?? recv;
                foreach (SymbolInfo s in allSyms)
                {
                    if ((s.Kind == "method" || s.Kind == "field") &&
                        string.Equals(s.Owner, ownerType, StringComparison.Ordinal))
                    {
                        if (seen.Add(s.Name + ":" + s.Kind))
                        {
                            items.Add(new Dictionary<string, object> {
                                { "label", s.Name },
                                { "kind", s.Kind == "method" ? 2 : 5 },
                                { "detail", s.Signature },
                                { "documentation", s.Doc ?? "" }
                            });
                        }
                    }
                }
                SendResponse(output, id, items.ToArray());
                return;
            }

            foreach (SymbolInfo s in allSyms)
            {
                if (s.Kind == "impl" || s.Kind == "field") continue;
                if (!seen.Add(s.Name)) continue;
                int lspKind = s.Kind == "func" || s.Kind == "extern" ? 3 :
                              s.Kind == "method" ? 2 :
                              s.Kind == "struct" ? 22 :
                              s.Kind == "enum" ? 13 : 6;
                items.Add(new Dictionary<string, object> {
                    { "label", s.Name },
                    { "kind", lspKind },
                    { "detail", s.Signature },
                    { "documentation", s.Doc ?? "" }
                });
            }

            foreach (var kv in BuiltinDocs)
            {
                if (!seen.Add(kv.Key)) continue;
                items.Add(new Dictionary<string, object> {
                    { "label", kv.Key },
                    { "kind", 3 },
                    { "detail", "builtin" },
                    { "documentation", kv.Value }
                });
            }
            foreach (string kw in Keywords)
            {
                if (!seen.Add(kw)) continue;
                items.Add(new Dictionary<string, object> { { "label", kw }, { "kind", 14 }, { "detail", "keyword" } });
            }
            foreach (string pt in PrimTypes)
            {
                if (!seen.Add(pt)) continue;
                items.Add(new Dictionary<string, object> { { "label", pt }, { "kind", 25 }, { "detail", "primitive type" } });
            }

            SendResponse(output, id, items.ToArray());
        }

        private static void HandleHover(Stream output, object id, Dictionary<string, object> parms)
        {
            var td = GetDict(parms, "textDocument");
            var pos = GetDict(parms, "position");
            string uri = GetStr(td, "uri");
            int line = GetInt(pos, "line", 0);
            int ch = GetInt(pos, "character", 0);

            string text = GetDocText(uri);
            string before;
            string word = GetWordAt(text, line, ch, out before);
            if (string.IsNullOrEmpty(word))
            {
                SendResponse(output, id, null);
                return;
            }

            var allSyms = CollectWorkspaceAndImportSymbols(uri, text);
            SymbolInfo match = allSyms.Find(s => s.Name == word && s.Kind != "impl");
            if (match != null)
            {
                string md = "```blumscript\n" + match.Signature + "\n```";
                if (!string.IsNullOrEmpty(match.Doc)) md += "\n\n" + match.Doc;
                if (!string.IsNullOrEmpty(match.FilePath)) md += "\n\n*" + Path.GetFileName(match.FilePath) + ":" + (match.Line + 1) + "*";
                SendResponse(output, id, new Dictionary<string, object> {
                    { "contents", new Dictionary<string, object> { { "kind", "markdown" }, { "value", md } } }
                });
                return;
            }

            string bdoc;
            if (BuiltinDocs.TryGetValue(word, out bdoc))
            {
                SendResponse(output, id, new Dictionary<string, object> {
                    { "contents", new Dictionary<string, object> { { "kind", "markdown" }, { "value", "```blumscript\n" + bdoc + "\n```" } } }
                });
                return;
            }

            SendResponse(output, id, null);
        }

        private static void HandleDefinition(Stream output, object id, Dictionary<string, object> parms)
        {
            var td = GetDict(parms, "textDocument");
            var pos = GetDict(parms, "position");
            string uri = GetStr(td, "uri");
            int line = GetInt(pos, "line", 0);
            int ch = GetInt(pos, "character", 0);

            string text = GetDocText(uri);
            string before;
            string word = GetWordAt(text, line, ch, out before);
            if (string.IsNullOrEmpty(word))
            {
                SendResponse(output, id, null);
                return;
            }

            var allSyms = CollectWorkspaceAndImportSymbols(uri, text);
            SymbolInfo target = allSyms.Find(s => s.Name == word && s.Kind != "impl");
            if (target == null)
            {
                SendResponse(output, id, null);
                return;
            }

            string targetUri = string.IsNullOrEmpty(target.FilePath) ? uri : PathToUri(target.FilePath);
            SendResponse(output, id, new Dictionary<string, object> {
                { "uri", targetUri },
                { "range", new Dictionary<string, object> {
                    { "start", new Dictionary<string, object> { { "line", target.Line }, { "character", Math.Max(0, target.Col) } } },
                    { "end", new Dictionary<string, object> { { "line", target.Line }, { "character", Math.Max(1, target.EndCol) } } }
                }}
            });
        }

        private static void HandleDocumentSymbol(Stream output, object id, Dictionary<string, object> parms)
        {
            var td = GetDict(parms, "textDocument");
            string uri = GetStr(td, "uri");
            string text = GetDocText(uri);
            var syms = ParseDocumentSymbols(UriToPath(uri), text);

            var outList = new List<Dictionary<string, object>>();
            foreach (SymbolInfo s in syms)
            {
                if (s.Kind == "method" || s.Kind == "field") continue; // included as children when under struct/impl
                int lspKind = s.Kind == "struct" ? 23 :
                              s.Kind == "impl" ? 5 :
                              s.Kind == "enum" ? 10 :
                              s.Kind == "var" ? 13 : 12;
                var range = new Dictionary<string, object> {
                    { "start", new Dictionary<string, object> { { "line", s.Line }, { "character", Math.Max(0, s.Col) } } },
                    { "end", new Dictionary<string, object> { { "line", s.Line }, { "character", Math.Max(1, s.EndCol) } } }
                };
                var entry = new Dictionary<string, object> {
                    { "name", s.Kind == "impl" ? "impl " + s.Name : s.Name },
                    { "detail", s.Signature },
                    { "kind", lspKind },
                    { "range", range },
                    { "selectionRange", range }
                };
                if (s.Children.Count > 0)
                {
                    var kids = new List<Dictionary<string, object>>();
                    foreach (SymbolInfo c in s.Children)
                    {
                        var cr = new Dictionary<string, object> {
                            { "start", new Dictionary<string, object> { { "line", c.Line }, { "character", Math.Max(0, c.Col) } } },
                            { "end", new Dictionary<string, object> { { "line", c.Line }, { "character", Math.Max(1, c.EndCol) } } }
                        };
                        kids.Add(new Dictionary<string, object> {
                            { "name", c.Name },
                            { "detail", c.Signature },
                            { "kind", c.Kind == "method" ? 6 : 8 },
                            { "range", cr },
                            { "selectionRange", cr }
                        });
                    }
                    entry["children"] = kids.ToArray();
                }
                outList.Add(entry);
            }
            SendResponse(output, id, outList.ToArray());
        }

        private static void HandleSignatureHelp(Stream output, object id, Dictionary<string, object> parms)
        {
            var td = GetDict(parms, "textDocument");
            var pos = GetDict(parms, "position");
            string uri = GetStr(td, "uri");
            int line = GetInt(pos, "line", 0);
            int ch = GetInt(pos, "character", 0);

            string text = GetDocText(uri);
            string before;
            GetWordAt(text, line, ch, out before);

            Match m = Regex.Match(before, @"([A-Za-z_][A-Za-z0-9_]*)\(([^()]*)$");
            if (!m.Success)
            {
                SendResponse(output, id, null);
                return;
            }
            string fnName = m.Groups[1].Value;
            string argStr = m.Groups[2].Value;
            int activeParam = string.IsNullOrEmpty(argStr) ? 0 : argStr.Split(',').Length - 1;

            var allSyms = CollectWorkspaceAndImportSymbols(uri, text);
            SymbolInfo fn = allSyms.Find(s => s.Name == fnName && (s.Kind == "func" || s.Kind == "method" || s.Kind == "extern"));
            if (fn == null)
            {
                SendResponse(output, id, null);
                return;
            }
            var paramInfos = new List<Dictionary<string, object>>();
            if (fn.Params != null)
            {
                foreach (string p in fn.Params) paramInfos.Add(new Dictionary<string, object> { { "label", p } });
            }
            SendResponse(output, id, new Dictionary<string, object> {
                { "signatures", new[] {
                    new Dictionary<string, object> {
                        { "label", fn.Signature },
                        { "documentation", fn.Doc ?? "" },
                        { "parameters", paramInfos.ToArray() }
                    }
                }},
                { "activeSignature", 0 },
                { "activeParameter", activeParam }
            });
        }
    }
}
