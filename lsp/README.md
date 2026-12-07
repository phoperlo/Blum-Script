# BlumScript Language Server (`blumsc-lsp`)

Полноценный LSP-сервер (`LSP 3.17` по JSON-RPC 2.0 `stdio`) для языка **BlumScript** (`.blm`):

- **Windows:** `lsp/blumsc-lsp.exe` (нативный бинарник .NET без внешних зависимостей)
- **Linux / macOS:** `lsp/blumsc-lsp` (`lsp/blumsc-lsp.py`, Python 3 stdlib)

## Поддерживаемые возможности LSP
- `textDocument/publishDiagnostics` — проверка кода в реальном времени через `blumsc check --no-update` при открытии/редактировании/сохранении
- `textDocument/completion` — умное автодополнение (ключевые слова, типы, встроенные функции, символы файла + импортов `std/*.blm`, методы/поля после `.` и `->`)
- `textDocument/hover` — сигнатуры и комментарии к символам и встроенным функциям
- `textDocument/definition` — переход к определению (`F12`), включая переходы в `std/` и локальные `import`
- `textDocument/documentSymbol` — дерево символов (`struct`, `impl`, `func`, `enum`, `var`, поля и методы)
- `textDocument/signatureHelp` — подсказка параметров при вводе `fn(...)`

## Пример подключения (Neovim / Helix / Zed)
```sh
blumsc-lsp.exe          # Windows
./lsp/blumsc-lsp        # Linux
```
