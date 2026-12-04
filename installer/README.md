# Установщик BlumScript

Основной поставкой является чистый **Self-Hosted** компилятор (написан на самом BlumScript, без зависимости от Rust):

| Редакция | Установщик | Архив | Что внутри |
|---|---|---|---|
| **Self-Hosted** *(основная)* | **`BlumScript-1.1.0-SelfHosted-Setup.exe`** | `blumscript-1.1.0-selfhosted-windows.zip` | `blumsc.exe` (self-hosted, без Rust), `selfhost/*.blm`, docs, examples, site |
| **Rust Stage0** *(legacy, deprecated)* | `BlumScript-1.1.0-Rust-Setup.exe` *(только по `-IncludeRust`)* | `blumscript-1.1.0-rust-windows.zip` | устаревшая затравка `Stage0` на Rust, docs, examples, site |

## 1. Удобный GUI-установщик

Запустите нужный `.exe`-мастер двойным кликом (права администратора и Rust не требуются):

- выбор папки установки (по умолчанию `%LOCALAPPDATA%\BlumScript`), автоочистка старой версии;
- добавление `bin` в пользовательский `PATH` (`WM_SETTINGCHANGE`);
- ярлыки в меню «Пуск» и регистрация в «Приложения и возможности» (`BlumScript 1.1.0 (Self-Hosted)` / `BlumScript 1.1.0 (Rust Stage0)`).

Тихий режим:

```powershell
.\BlumScript-1.1.0-SelfHosted-Setup.exe --silent
.\BlumScript-1.1.0-SelfHosted-Setup.exe --silent --dir "C:\Tools\BlumScript" --no-path
.\BlumScript-1.1.0-SelfHosted-Setup.exe --uninstall --silent
```

## 2. Альтернатива: `install.bat` / `install.ps1`

1. Если `BlumScriptSetup.exe` лежит рядом, `install.bat` открывает графический мастер.
   Иначе запускает консольный скрипт (из корня проекта по умолчанию ставит **Self-Hosted**):

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
   powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Edition Rust
   ```

| Параметр `install.ps1` | Описание |
|---|---|
| `-Edition SelfHosted \| Rust` | какую редакцию поставить при установке из исходников (по умолчанию `SelfHosted`) |
| `-Source <path>` | путь к проекту `blumscript_rust` |
| `-NoPath` | не менять пользовательский `PATH` |
| `-Build` | принудительно пересобрать компилятор |
| `-Open` | открыть обучающий сайт после установки |

## 3. Упаковка дистрибутива

```powershell
# По умолчанию собирает ТОЛЬКО SelfHosted через bootstrap.ps1 (без Rust):
powershell -NoProfile -ExecutionPolicy Bypass -File .\package.ps1

# Добавить устаревший пакет Rust Stage0 (deprecated):
powershell -NoProfile -ExecutionPolicy Bypass -File .\package.ps1 -IncludeRust
```

## 4. Удаление

- Через **Параметры Windows → Приложения и возможности → BlumScript 1.1.0 ...**;
- Либо через ярлык **«Удалить BlumScript»** в меню «Пуск»;
- Либо вручную:

```powershell
"%LOCALAPPDATA%\BlumScript\BlumScriptSetup.exe" --uninstall
```
