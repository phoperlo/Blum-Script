using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading.Tasks;
using System.Windows.Forms;
using Microsoft.Win32;

[assembly: AssemblyTitle("BlumScript Setup")]
[assembly: AssemblyProduct("BlumScript 1.1.0")]
[assembly: AssemblyCompany("BlumScript")]
[assembly: AssemblyVersion("1.1.0.0")]
[assembly: AssemblyFileVersion("1.1.0.0")]

namespace BlumScriptInstaller
{
    static class NativeMethods
    {
        [DllImport("user32.dll")]
        public static extern bool SetProcessDPIAware();

        [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Auto)]
        public static extern IntPtr SendMessageTimeout(
            IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam,
            uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);

        public static readonly IntPtr HWND_BROADCAST = new IntPtr(0xffff);
        public const uint WM_SETTINGCHANGE = 0x001A;
        public const uint SMTO_ABORTIFHUNG = 0x0002;

        public static void BroadcastEnvironmentChange()
        {
            UIntPtr res;
            SendMessageTimeout(HWND_BROADCAST, WM_SETTINGCHANGE, UIntPtr.Zero, "Environment", SMTO_ABORTIFHUNG, 2000, out res);
        }
    }

    static class InstallCore
    {
        public const string Version = "1.1.0";
        public const string RegUninstallKey = @"Software\Microsoft\Windows\CurrentVersion\Uninstall\BlumScript";

        private static string cachedEdition;
        private static bool? cachedIsSelfHost;

        private static void DetectEdition()
        {
            if (cachedEdition != null) return;
            string ed = null;
            bool hasSelfSources = false;
            try
            {
                Assembly asm = Assembly.GetExecutingAssembly();
                using (Stream s = asm.GetManifestResourceStream("payload.zip"))
                {
                    if (s != null)
                    {
                        using (ZipArchive zip = new ZipArchive(s, ZipArchiveMode.Read))
                        {
                            foreach (ZipArchiveEntry e in zip.Entries)
                            {
                                string norm = e.FullName.Replace('\\', '/');
                                if (norm.Equals("edition.txt", StringComparison.OrdinalIgnoreCase))
                                {
                                    using (Stream es = e.Open())
                                    using (StreamReader sr = new StreamReader(es, Encoding.UTF8))
                                    {
                                        ed = sr.ReadToEnd().Trim();
                                    }
                                }
                                else if (norm.StartsWith("selfhost/", StringComparison.OrdinalIgnoreCase) && !string.IsNullOrEmpty(e.Name))
                                {
                                    hasSelfSources = true;
                                }
                            }
                        }
                    }
                }
            }
            catch { }

            if (string.IsNullOrEmpty(ed))
                ed = hasSelfSources ? "Self-Hosted" : "Rust Stage0";

            cachedEdition = ed;
            cachedIsSelfHost = ed.IndexOf("Self", StringComparison.OrdinalIgnoreCase) >= 0;
        }

        public static string EditionLabel
        {
            get { DetectEdition(); return cachedEdition; }
        }

        public static bool IsSelfHosted
        {
            get { DetectEdition(); return cachedIsSelfHost == true; }
        }

        public static string DefaultInstallDir
        {
            get { return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "BlumScript"); }
        }

        public static string StartMenuDir
        {
            get { return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Programs), "BlumScript"); }
        }

        public sealed class Options
        {
            public string InstallDir = DefaultInstallDir;
            public bool AddToPath = true;
            public bool InstallSelfHostSources = true;
            public bool CreateShortcutsAndReg = true;
            public bool OpenSite = true;
        }

        public static void RunInstall(Options opt, Action<int, string> report)
        {
            string root = Path.GetFullPath(opt.InstallDir.Trim());
            string binDir = Path.Combine(root, "bin");
            string docsDir = Path.Combine(root, "docs");
            string exDir = Path.Combine(root, "examples");
            string stdDir = Path.Combine(root, "std");
            string siteDir = Path.Combine(root, "site");
            string selfDir = Path.Combine(root, "selfhost");

            report(5, "Подготовка каталогов установки (" + EditionLabel + ")...");
            Directory.CreateDirectory(root);
            Directory.CreateDirectory(binDir);
            Directory.CreateDirectory(docsDir);
            Directory.CreateDirectory(exDir);
            Directory.CreateDirectory(stdDir);
            Directory.CreateDirectory(siteDir);

            // Clean up legacy dual-binary or mismatched-edition remnants so only one clean version remains.
            string legacySelf = Path.Combine(binDir, "blumsc_self.exe");
            if (File.Exists(legacySelf))
            {
                try { File.Delete(legacySelf); } catch { }
            }
            if (!IsSelfHosted || !opt.InstallSelfHostSources)
            {
                if (Directory.Exists(selfDir))
                {
                    try { Directory.Delete(selfDir, true); } catch { }
                }
            }
            if (IsSelfHosted && opt.InstallSelfHostSources)
            {
                Directory.CreateDirectory(selfDir);
            }

            report(15, "Распаковка файлов (" + EditionLabel + ")...");
            long totalBytes = 0;
            Assembly asm = Assembly.GetExecutingAssembly();
            using (Stream resStream = asm.GetManifestResourceStream("payload.zip"))
            {
                if (resStream == null)
                    throw new InvalidOperationException("Встроенный архив payload.zip не найден в установщике.");

                using (ZipArchive zip = new ZipArchive(resStream, ZipArchiveMode.Read))
                {
                    int total = Math.Max(1, zip.Entries.Count);
                    int done = 0;
                    foreach (ZipArchiveEntry entry in zip.Entries)
                    {
                        done++;
                        if (string.IsNullOrEmpty(entry.Name)) continue;

                        string norm = entry.FullName.Replace('\\', '/');
                        string destPath = null;

                        if (norm.Equals("blumsc.exe", StringComparison.OrdinalIgnoreCase))
                        {
                            destPath = Path.Combine(binDir, "blumsc.exe");
                        }
                        else if (norm.StartsWith("selfhost/", StringComparison.OrdinalIgnoreCase))
                        {
                            if (!opt.InstallSelfHostSources) continue;
                            string rel = norm.Substring("selfhost/".Length).Replace('/', Path.DirectorySeparatorChar);
                            destPath = Path.Combine(selfDir, rel);
                        }
                        else if (norm.StartsWith("examples/", StringComparison.OrdinalIgnoreCase))
                        {
                            string rel = norm.Substring("examples/".Length).Replace('/', Path.DirectorySeparatorChar);
                            destPath = Path.Combine(exDir, rel);
                        }
                        else if (norm.StartsWith("std/", StringComparison.OrdinalIgnoreCase))
                        {
                            string rel = norm.Substring("std/".Length).Replace('/', Path.DirectorySeparatorChar);
                            destPath = Path.Combine(stdDir, rel);
                        }
                        else if (norm.StartsWith("site/", StringComparison.OrdinalIgnoreCase))
                        {
                            string rel = norm.Substring("site/".Length).Replace('/', Path.DirectorySeparatorChar);
                            destPath = Path.Combine(siteDir, rel);
                        }
                        else if (norm.Equals("README.md", StringComparison.OrdinalIgnoreCase) ||
                                 norm.Equals("DOCUMENTATION.md", StringComparison.OrdinalIgnoreCase))
                        {
                            destPath = Path.Combine(docsDir, Path.GetFileName(norm));
                        }
                        else if (norm.Equals("uninstall.ps1", StringComparison.OrdinalIgnoreCase))
                        {
                            destPath = Path.Combine(root, "uninstall.ps1");
                        }
                        else if (norm.Equals("install.ps1", StringComparison.OrdinalIgnoreCase) ||
                                 norm.Equals("install.bat", StringComparison.OrdinalIgnoreCase) ||
                                 norm.Equals("edition.txt", StringComparison.OrdinalIgnoreCase))
                        {
                            continue;
                        }

                        if (destPath == null) continue;
                        string parent = Path.GetDirectoryName(destPath);
                        if (!string.IsNullOrEmpty(parent)) Directory.CreateDirectory(parent);

                        using (Stream src = entry.Open())
                        using (FileStream dst = new FileStream(destPath, FileMode.Create, FileAccess.Write, FileShare.None))
                        {
                            src.CopyTo(dst);
                        }
                        totalBytes += entry.Length;

                        int pct = 15 + (int)(55.0 * done / total);
                        report(pct, "Извлечён: " + norm);
                    }
                }
            }

            report(75, "Сохранение деинсталлятора и метаданных...");
            string selfExeSrc = Process.GetCurrentProcess().MainModule.FileName;
            string selfExeDst = Path.Combine(root, "BlumScriptSetup.exe");
            if (!string.Equals(Path.GetFullPath(selfExeSrc), Path.GetFullPath(selfExeDst), StringComparison.OrdinalIgnoreCase))
            {
                File.Copy(selfExeSrc, selfExeDst, true);
            }

            string versionText = string.Format(
                "BlumScript\r\nversion: {0}\r\nedition: {1}\r\ninstalled: {2}\r\ncompiler: {3}\r\nsite: {4}\r\ndocs: {5}\r\n",
                Version,
                EditionLabel,
                DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss"),
                Path.Combine(binDir, "blumsc.exe"),
                Path.Combine(siteDir, "index.html"),
                docsDir);
            File.WriteAllText(Path.Combine(root, "version.txt"), versionText, new UTF8Encoding(false));

            if (opt.AddToPath)
            {
                report(84, "Обновление пользовательского PATH...");
                AddUserPath(binDir);
                NativeMethods.BroadcastEnvironmentChange();
            }

            if (opt.CreateShortcutsAndReg)
            {
                report(92, "Создание ярлыков в меню «Пуск» и регистрация в Windows...");
                CreateStartMenuShortcuts(root, siteDir, exDir, selfExeDst);
                RegisterUninstall(root, selfExeDst, totalBytes);
            }

            report(100, "Установка BlumScript " + Version + " (" + EditionLabel + ") завершена.");
        }

        public static string RunUninstall(string hintDir, bool scheduleDeferred)
        {
            string installDir = hintDir;
            try
            {
                using (RegistryKey k = Registry.CurrentUser.OpenSubKey(RegUninstallKey))
                {
                    if (k != null)
                    {
                        string loc = k.GetValue("InstallLocation") as string;
                        if (!string.IsNullOrEmpty(loc)) installDir = loc;
                    }
                }
            }
            catch { }

            if (string.IsNullOrEmpty(installDir)) installDir = DefaultInstallDir;
            installDir = Path.GetFullPath(installDir.Trim());
            string binDir = Path.Combine(installDir, "bin");

            RemoveUserPath(binDir);
            NativeMethods.BroadcastEnvironmentChange();

            try
            {
                if (Directory.Exists(StartMenuDir)) Directory.Delete(StartMenuDir, true);
            }
            catch { }

            try
            {
                Registry.CurrentUser.DeleteSubKeyTree(RegUninstallKey, false);
            }
            catch { }

            string currentExe = Path.GetFullPath(Process.GetCurrentProcess().MainModule.FileName);
            bool insideInstall = currentExe.StartsWith(installDir + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase);

            if (insideInstall)
            {
                try
                {
                    foreach (string sub in Directory.GetDirectories(installDir))
                        Directory.Delete(sub, true);
                    foreach (string f in Directory.GetFiles(installDir))
                    {
                        if (!string.Equals(Path.GetFullPath(f), currentExe, StringComparison.OrdinalIgnoreCase))
                            File.Delete(f);
                    }
                }
                catch { }
                if (scheduleDeferred) ScheduleSelfDelete(installDir);
                return installDir;
            }

            if (Directory.Exists(installDir))
            {
                try { Directory.Delete(installDir, true); } catch { }
            }
            return null;
        }

        public static void ScheduleSelfDelete(string installDir)
        {
            if (string.IsNullOrEmpty(installDir) || !Directory.Exists(installDir)) return;
            try
            {
                ProcessStartInfo psi = new ProcessStartInfo("cmd.exe",
                    "/c ping -n 2 127.0.0.1 >nul & rmdir /s /q \"" + installDir + "\"")
                {
                    CreateNoWindow = true,
                    UseShellExecute = false,
                    WorkingDirectory = Path.GetTempPath()
                };
                Process.Start(psi);
            }
            catch { }
        }

        private static void AddUserPath(string binDir)
        {
            string cur = Environment.GetEnvironmentVariable("Path", EnvironmentVariableTarget.User) ?? "";
            List<string> parts = new List<string>();
            bool exists = false;
            string normTarget = binDir.TrimEnd('\\');
            foreach (string raw in cur.Split(';'))
            {
                string s = raw.Trim();
                if (string.IsNullOrEmpty(s)) continue;
                if (string.Equals(s.TrimEnd('\\'), normTarget, StringComparison.OrdinalIgnoreCase)) exists = true;
                parts.Add(s);
            }
            if (!exists)
            {
                parts.Add(binDir);
                Environment.SetEnvironmentVariable("Path", string.Join(";", parts), EnvironmentVariableTarget.User);
            }
        }

        private static void RemoveUserPath(string binDir)
        {
            string cur = Environment.GetEnvironmentVariable("Path", EnvironmentVariableTarget.User);
            if (string.IsNullOrEmpty(cur)) return;
            List<string> kept = new List<string>();
            bool changed = false;
            string normTarget = binDir.TrimEnd('\\');
            foreach (string raw in cur.Split(';'))
            {
                string s = raw.Trim();
                if (string.IsNullOrEmpty(s)) continue;
                if (string.Equals(s.TrimEnd('\\'), normTarget, StringComparison.OrdinalIgnoreCase))
                {
                    changed = true;
                }
                else
                {
                    kept.Add(s);
                }
            }
            if (changed)
            {
                Environment.SetEnvironmentVariable("Path", string.Join(";", kept), EnvironmentVariableTarget.User);
            }
        }

        private static void CreateShortcut(string lnkPath, string targetPath, string args, string workDir, string description)
        {
            Type shellType = Type.GetTypeFromProgID("WScript.Shell");
            if (shellType == null) return;
            object shell = Activator.CreateInstance(shellType);
            try
            {
                object sc = shellType.InvokeMember("CreateShortcut", BindingFlags.InvokeMethod, null, shell, new object[] { lnkPath });
                Type scType = sc.GetType();
                scType.InvokeMember("TargetPath", BindingFlags.SetProperty, null, sc, new object[] { targetPath });
                if (!string.IsNullOrEmpty(args))
                    scType.InvokeMember("Arguments", BindingFlags.SetProperty, null, sc, new object[] { args });
                if (!string.IsNullOrEmpty(workDir))
                    scType.InvokeMember("WorkingDirectory", BindingFlags.SetProperty, null, sc, new object[] { workDir });
                if (!string.IsNullOrEmpty(description))
                    scType.InvokeMember("Description", BindingFlags.SetProperty, null, sc, new object[] { description });
                scType.InvokeMember("Save", BindingFlags.InvokeMethod, null, sc, null);
                Marshal.ReleaseComObject(sc);
            }
            finally
            {
                Marshal.ReleaseComObject(shell);
            }
        }

        private static void CreateStartMenuShortcuts(string root, string siteDir, string exDir, string setupExe)
        {
            Directory.CreateDirectory(StartMenuDir);
            string siteIndex = Path.Combine(siteDir, "index.html");
            if (File.Exists(siteIndex))
            {
                CreateShortcut(Path.Combine(StartMenuDir, "BlumScript — Обучающий сайт.lnk"),
                    siteIndex, "", siteDir, "Открыть интерактивный учебник BlumScript");
            }
            CreateShortcut(Path.Combine(StartMenuDir, "BlumScript — Примеры и файлы.lnk"),
                root, "", root, "Открыть папку установки BlumScript");
            CreateShortcut(Path.Combine(StartMenuDir, "Удалить BlumScript.lnk"),
                setupExe, "--uninstall", Path.GetTempPath(), "Удалить BlumScript " + Version);
        }

        private static void RegisterUninstall(string root, string setupExe, long totalBytes)
        {
            using (RegistryKey key = Registry.CurrentUser.CreateSubKey(RegUninstallKey))
            {
                if (key == null) return;
                key.SetValue("DisplayName", "BlumScript " + Version + " (" + EditionLabel + ")");
                key.SetValue("DisplayVersion", Version);
                key.SetValue("Publisher", "BlumScript");
                key.SetValue("InstallLocation", root);
                key.SetValue("UninstallString", "\"" + setupExe + "\" --uninstall");
                key.SetValue("DisplayIcon", Path.Combine(root, "bin", "blumsc.exe"));
                key.SetValue("URLInfoAbout", "https://github.com/phoperlo/Blum-Script");
                key.SetValue("EstimatedSize", Math.Max(1024, (int)(totalBytes / 1024)), RegistryValueKind.DWord);
                key.SetValue("NoModify", 1, RegistryValueKind.DWord);
                key.SetValue("NoRepair", 1, RegistryValueKind.DWord);
            }
        }
    }

    sealed class SetupForm : Form
    {
        private readonly Color bgMain = Color.FromArgb(11, 15, 20);
        private readonly Color bgCard = Color.FromArgb(17, 24, 33);
        private readonly Color borderCol = Color.FromArgb(31, 43, 56);
        private readonly Color textCol = Color.FromArgb(215, 226, 238);
        private readonly Color mutedCol = Color.FromArgb(138, 160, 182);
        private readonly Color accentCol = Color.FromArgb(79, 209, 197);
        private readonly Color accentDark = Color.FromArgb(6, 36, 32);

        private Panel pageOptions;
        private Panel pageProgress;
        private Panel pageDone;

        private TextBox txtPath;
        private CheckBox chkPath;
        private CheckBox chkSelfHost;
        private CheckBox chkStartMenu;
        private CheckBox chkOpenSite;
        private Button btnInstall;

        private ProgressBar progressBar;
        private Label lblStatus;
        private TextBox txtLog;

        private Label lblDoneInfo;
        private string installedDir;

        public SetupForm()
        {
            Text = "Установка BlumScript " + InstallCore.Version + " (" + InstallCore.EditionLabel + ")";
            ClientSize = new Size(640, 470);
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = false;
            StartPosition = FormStartPosition.CenterScreen;
            BackColor = bgMain;
            ForeColor = textCol;
            Font = new Font("Segoe UI", 9.5f);

            try { Icon = Icon.ExtractAssociatedIcon(Process.GetCurrentProcess().MainModule.FileName); } catch { }

            BuildHeader();
            BuildOptionsPage();
            BuildProgressPage();
            BuildDonePage();

            ShowPage(pageOptions);
        }

        private void BuildHeader()
        {
            Panel hdr = new Panel
            {
                Dock = DockStyle.Top,
                Height = 82,
                BackColor = bgCard,
                Padding = new Padding(24, 16, 24, 12)
            };
            hdr.Paint += (s, e) =>
            {
                using (Pen p = new Pen(borderCol)) e.Graphics.DrawLine(p, 0, hdr.Height - 1, hdr.Width, hdr.Height - 1);
                using (LinearGradientBrush br = new LinearGradientBrush(new Point(0, 0), new Point(hdr.Width, 0), accentCol, Color.FromArgb(99, 179, 237)))
                {
                    e.Graphics.FillRectangle(br, 0, 0, hdr.Width, 3);
                }
            };

            Label lblTitle = new Label
            {
                Text = "BlumScript " + InstallCore.Version + " — " + InstallCore.EditionLabel,
                Font = new Font("Segoe UI", 15.5f, FontStyle.Bold),
                ForeColor = textCol,
                Location = new Point(24, 15),
                AutoSize = true
            };
            Label lblSub = new Label
            {
                Text = InstallCore.IsSelfHosted
                    ? "Независимый self-hosted компилятор x86-64 (без Rust) и IR-интерпретатор"
                    : "Rust Stage0 компилятор x86-64 (PE32+ / COFF / ELF64) для сборки и bootstrap",
                Font = new Font("Segoe UI", 9.5f),
                ForeColor = mutedCol,
                Location = new Point(26, 48),
                AutoSize = true
            };
            hdr.Controls.Add(lblTitle);
            hdr.Controls.Add(lblSub);
            Controls.Add(hdr);
        }

        private void BuildOptionsPage()
        {
            pageOptions = new Panel { Left = 0, Top = 82, Width = 640, Height = 388, BackColor = bgMain };

            Label lblFolder = new Label
            {
                Text = "Папка установки:",
                Location = new Point(28, 22),
                AutoSize = true,
                ForeColor = textCol
            };
            txtPath = new TextBox
            {
                Text = InstallCore.DefaultInstallDir,
                Location = new Point(28, 48),
                Width = 472,
                BackColor = bgCard,
                ForeColor = textCol,
                BorderStyle = BorderStyle.FixedSingle,
                Font = new Font("Segoe UI", 10f)
            };
            Button btnBrowse = StyleGhostButton("Обзор...", 510, 46, 100, 29);
            btnBrowse.Click += (s, e) =>
            {
                using (FolderBrowserDialog fbd = new FolderBrowserDialog())
                {
                    fbd.Description = "Выберите папку для установки BlumScript";
                    fbd.SelectedPath = Directory.Exists(txtPath.Text) ? txtPath.Text : Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
                    if (fbd.ShowDialog(this) == DialogResult.OK)
                    {
                        string sel = fbd.SelectedPath;
                        if (!sel.EndsWith("BlumScript", StringComparison.OrdinalIgnoreCase))
                            sel = Path.Combine(sel, "BlumScript");
                        txtPath.Text = sel;
                    }
                }
            };

            Panel card = new Panel
            {
                Location = new Point(28, 92),
                Size = new Size(582, 212),
                BackColor = bgCard
            };
            card.Paint += (s, e) =>
            {
                using (Pen p = new Pen(borderCol)) e.Graphics.DrawRectangle(p, 0, 0, card.Width - 1, card.Height - 1);
            };

            Label lblOptHdr = new Label
            {
                Text = "Параметры установки",
                Font = new Font("Segoe UI", 10f, FontStyle.Bold),
                ForeColor = accentCol,
                Location = new Point(16, 14),
                AutoSize = true
            };

            chkPath = new CheckBox
            {
                Text = "Добавить в PATH пользователя (команда blumsc в терминале)",
                Checked = true,
                Location = new Point(16, 46),
                Size = new Size(548, 26),
                ForeColor = textCol
            };
            chkSelfHost = new CheckBox
            {
                Text = "Установить исходники self-hosted компилятора (selfhost/*.blm)",
                Checked = InstallCore.IsSelfHosted,
                Visible = InstallCore.IsSelfHosted,
                Location = new Point(16, 80),
                Size = new Size(548, 26),
                ForeColor = textCol
            };
            int yNext = InstallCore.IsSelfHosted ? 114 : 80;
            chkStartMenu = new CheckBox
            {
                Text = "Создать ярлыки в меню «Пуск» и запись в «Приложения и возможности»",
                Checked = true,
                Location = new Point(16, yNext),
                Size = new Size(548, 26),
                ForeColor = textCol
            };
            chkOpenSite = new CheckBox
            {
                Text = "Открыть локальный обучающий сайт после завершения",
                Checked = true,
                Location = new Point(16, yNext + 34),
                Size = new Size(548, 26),
                ForeColor = textCol
            };

            Label lblNote = new Label
            {
                Text = "Права администратора не требуются. Включает документацию, примеры и песочницу.",
                ForeColor = mutedCol,
                Font = new Font("Segoe UI", 8.5f),
                Location = new Point(16, 182),
                AutoSize = true
            };

            card.Controls.AddRange(new Control[] { lblOptHdr, chkPath, chkSelfHost, chkStartMenu, chkOpenSite, lblNote });

            btnInstall = StyleAccentButton("Установить", 470, 326, 140, 38);
            btnInstall.Click += OnInstallClick;

            Button btnCancel = StyleGhostButton("Отмена", 358, 326, 100, 38);
            btnCancel.Click += (s, e) => Close();

            pageOptions.Controls.AddRange(new Control[] { lblFolder, txtPath, btnBrowse, card, btnCancel, btnInstall });
            Controls.Add(pageOptions);
        }

        private void BuildProgressPage()
        {
            pageProgress = new Panel { Left = 0, Top = 82, Width = 640, Height = 388, BackColor = bgMain };

            lblStatus = new Label
            {
                Text = "Идёт установка...",
                Location = new Point(28, 26),
                Size = new Size(582, 24),
                ForeColor = textCol,
                Font = new Font("Segoe UI", 10.5f, FontStyle.Bold)
            };

            progressBar = new ProgressBar
            {
                Location = new Point(28, 58),
                Size = new Size(582, 22),
                Minimum = 0,
                Maximum = 100
            };

            txtLog = new TextBox
            {
                Location = new Point(28, 96),
                Size = new Size(582, 262),
                Multiline = true,
                ReadOnly = true,
                ScrollBars = ScrollBars.Vertical,
                BackColor = bgCard,
                ForeColor = mutedCol,
                BorderStyle = BorderStyle.FixedSingle,
                Font = new Font("Consolas", 9f)
            };

            pageProgress.Controls.AddRange(new Control[] { lblStatus, progressBar, txtLog });
            Controls.Add(pageProgress);
        }

        private void BuildDonePage()
        {
            pageDone = new Panel { Left = 0, Top = 82, Width = 640, Height = 388, BackColor = bgMain };

            Label lblDoneTitle = new Label
            {
                Text = "BlumScript " + InstallCore.Version + " (" + InstallCore.EditionLabel + ") установлен!",
                Font = new Font("Segoe UI", 13.5f, FontStyle.Bold),
                ForeColor = accentCol,
                Location = new Point(28, 24),
                AutoSize = true
            };

            lblDoneInfo = new Label
            {
                Text = "",
                Location = new Point(28, 66),
                Size = new Size(582, 220),
                ForeColor = textCol,
                Font = new Font("Segoe UI", 9.8f)
            };

            Button btnOpenFolder = StyleGhostButton("Открыть папку", 28, 326, 145, 38);
            btnOpenFolder.Click += (s, e) =>
            {
                if (!string.IsNullOrEmpty(installedDir) && Directory.Exists(installedDir))
                    Process.Start("explorer.exe", installedDir);
            };

            Button btnOpenSite = StyleGhostButton("Открыть сайт", 183, 326, 135, 38);
            btnOpenSite.Click += (s, e) =>
            {
                string idx = Path.Combine(installedDir ?? "", "site", "index.html");
                if (File.Exists(idx)) Process.Start(idx);
            };

            Button btnFinish = StyleAccentButton("Готово", 470, 326, 140, 38);
            btnFinish.Click += (s, e) => Close();

            pageDone.Controls.AddRange(new Control[] { lblDoneTitle, lblDoneInfo, btnOpenFolder, btnOpenSite, btnFinish });
            Controls.Add(pageDone);
        }

        private Button StyleAccentButton(string text, int x, int y, int w, int h)
        {
            Button b = new Button
            {
                Text = text,
                Location = new Point(x, y),
                Size = new Size(w, h),
                FlatStyle = FlatStyle.Flat,
                BackColor = accentCol,
                ForeColor = accentDark,
                Font = new Font("Segoe UI", 10f, FontStyle.Bold),
                Cursor = Cursors.Hand
            };
            b.FlatAppearance.BorderSize = 0;
            return b;
        }

        private Button StyleGhostButton(string text, int x, int y, int w, int h)
        {
            Button b = new Button
            {
                Text = text,
                Location = new Point(x, y),
                Size = new Size(w, h),
                FlatStyle = FlatStyle.Flat,
                BackColor = bgCard,
                ForeColor = textCol,
                Font = new Font("Segoe UI", 9.5f),
                Cursor = Cursors.Hand
            };
            b.FlatAppearance.BorderColor = borderCol;
            b.FlatAppearance.BorderSize = 1;
            return b;
        }

        private void ShowPage(Panel target)
        {
            pageOptions.Visible = (target == pageOptions);
            pageProgress.Visible = (target == pageProgress);
            pageDone.Visible = (target == pageDone);
        }

        private async void OnInstallClick(object sender, EventArgs e)
        {
            if (string.IsNullOrWhiteSpace(txtPath.Text))
            {
                MessageBox.Show(this, "Укажите папку установки.", Text, MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return;
            }

            InstallCore.Options opt = new InstallCore.Options
            {
                InstallDir = txtPath.Text.Trim(),
                AddToPath = chkPath.Checked,
                InstallSelfHostSources = InstallCore.IsSelfHosted && chkSelfHost.Checked,
                CreateShortcutsAndReg = chkStartMenu.Checked,
                OpenSite = chkOpenSite.Checked
            };
            installedDir = opt.InstallDir;

            ShowPage(pageProgress);
            ControlBox = false;

            try
            {
                await Task.Run(() =>
                {
                    InstallCore.RunInstall(opt, (pct, msg) =>
                    {
                        BeginInvoke((Action)(() =>
                        {
                            progressBar.Value = Math.Max(0, Math.Min(100, pct));
                            lblStatus.Text = msg;
                            txtLog.AppendText(msg + Environment.NewLine);
                        }));
                    });
                });

                ControlBox = true;
                string binDir = Path.Combine(installedDir, "bin");
                string exHello = Path.Combine(installedDir, "examples", "hello.blm");
                lblDoneInfo.Text =
                    "Версия:\r\n  BlumScript " + InstallCore.Version + " (" + InstallCore.EditionLabel + ")\r\n\r\n" +
                    "Каталог установки:\r\n  " + installedDir + "\r\n\r\n" +
                    "Компилятор:\r\n  " + Path.Combine(binDir, "blumsc.exe") + "\r\n\r\n" +
                    "Откройте новый терминал и проверьте:\r\n  blumsc --version\r\n  blumsc run \"" + exHello + "\"";

                ShowPage(pageDone);

                if (opt.OpenSite)
                {
                    string idx = Path.Combine(installedDir, "site", "index.html");
                    if (File.Exists(idx)) Process.Start(idx);
                }
            }
            catch (Exception ex)
            {
                ControlBox = true;
                MessageBox.Show(this, "Ошибка установки:\r\n" + ex.Message, Text, MessageBoxButtons.OK, MessageBoxIcon.Error);
                ShowPage(pageOptions);
            }
        }
    }

    static class Program
    {
        [STAThread]
        static int Main(string[] args)
        {
            NativeMethods.SetProcessDPIAware();
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);

            bool silent = false;
            bool uninstall = false;
            bool noPath = false;
            bool noSelfHost = false;
            string customDir = null;

            for (int i = 0; i < args.Length; i++)
            {
                string a = args[i];
                if (a.Equals("--silent", StringComparison.OrdinalIgnoreCase) || a.Equals("/S", StringComparison.OrdinalIgnoreCase))
                    silent = true;
                else if (a.Equals("--uninstall", StringComparison.OrdinalIgnoreCase))
                    uninstall = true;
                else if (a.Equals("--no-path", StringComparison.OrdinalIgnoreCase))
                    noPath = true;
                else if (a.Equals("--no-selfhost", StringComparison.OrdinalIgnoreCase))
                    noSelfHost = true;
                else if (a.Equals("--dir", StringComparison.OrdinalIgnoreCase) && i + 1 < args.Length)
                    customDir = args[++i];
            }

            if (uninstall)
            {
                string hint = customDir ?? Path.GetDirectoryName(Process.GetCurrentProcess().MainModule.FileName);
                if (!silent)
                {
                    DialogResult r = MessageBox.Show(
                        "Удалить BlumScript " + InstallCore.Version + " и убрать запись из PATH?",
                        "Удаление BlumScript",
                        MessageBoxButtons.YesNo,
                        MessageBoxIcon.Question);
                    if (r != DialogResult.Yes) return 0;
                }
                string deferredDir = InstallCore.RunUninstall(hint, false);
                if (!silent)
                {
                    MessageBox.Show("BlumScript удалён.", "Удаление BlumScript", MessageBoxButtons.OK, MessageBoxIcon.Information);
                }
                if (!string.IsNullOrEmpty(deferredDir)) InstallCore.ScheduleSelfDelete(deferredDir);
                return 0;
            }

            if (silent)
            {
                InstallCore.Options opt = new InstallCore.Options
                {
                    InstallDir = string.IsNullOrEmpty(customDir) ? InstallCore.DefaultInstallDir : customDir,
                    AddToPath = !noPath,
                    InstallSelfHostSources = InstallCore.IsSelfHosted && !noSelfHost,
                    CreateShortcutsAndReg = true,
                    OpenSite = false
                };
                InstallCore.RunInstall(opt, (p, m) => { });
                return 0;
            }

            Application.Run(new SetupForm());
            return 0;
        }
    }
}
