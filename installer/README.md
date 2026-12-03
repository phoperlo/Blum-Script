# Установщик BlumScript

## 1. Удобный GUI-установщик (рекомендуется)

Запустите **`BlumScript-1.1.0-Setup.exe`** двойным кликом (или `BlumScriptSetup.exe` внутри дистрибутива):

- единый `.exe`-мастер со встроенными бинарниками и материалами (не требует Rust/Cargo и прав администратора);
- выбор папки установки (по умолчанию `%LOCALAPPDATA%\BlumScript`), чекбоксы для `PATH`, self-hosted компилятора (`blumsc_self.exe` + `selfhost/*.blm`), ярлыков в меню «Пуск» и открытия обучающего сайта;
- автоматическое обновление пользовательского `PATH` с уведомлением `WM_SETTINGCHANGE`;
- регистрация в «Приложения и возможности» (Settings → Apps) для удаления в один клик.

Что устанавливается:

```
BlumScript\
├── bin\
│   ├── blumsc.exe
│   └── blumsc_self.exe
├── selfhost\*.blm
├── docs\README.md
├── docs\DOCUMENTATION.md
├── examples\*.blm
├── site\index.html
├── BlumScriptSetup.exe
├── uninstall.ps1
└── version.txt
```

Тихий режим (для CI / скриптов):

```powershell
.\BlumScript-1.1.0-Setup.exe --silent
.\BlumScript-1.1.0-Setup.exe --silent --dir "C:\Tools\BlumScript" --no-path
.\BlumScript-1.1.0-Setup.exe --uninstall --silent
```

## 2. Альтернатива: `install.bat` / `install.ps1`

1. Если `BlumScriptSetup.exe` лежит рядом, `install.bat` автоматически открывает графический мастер.
   Иначе запускает консольный скрипт:

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
   ```

| Параметр `install.ps1` | Описание |
|------------------------|----------|
| `-Source <path>` | путь к проекту `blumscript_rust` (по умолчанию — родитель каталога `installer`) |
| `-NoPath` | не менять пользовательский `PATH` |
| `-Build` | принудительно пересобрать `blumsc.exe` и `blumsc_self.exe` |
| `-Open` | открыть обучающий сайт после установки |

## 3. Упаковка дистрибутива

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\package.ps1
```

Соберёт `blumsc.exe` + self-hosted `blumsc_self.exe`, подготовит `..\dist\`, скомпилирует GUI-мастер `..\BlumScript-1.1.0-Setup.exe` (via `.NET 4.x csc.exe`) и упакует `..\blumscript-1.1.0-windows.zip`.

## 4. Удаление

- Через **Параметры Windows → Приложения и возможности → BlumScript Compiler**;
- Либо через ярлык **«Удалить BlumScript»** в меню «Пуск»;
- Либо вручную:

```powershell
"%LOCALAPPDATA%\BlumScript\BlumScriptSetup.exe" --uninstall
```
