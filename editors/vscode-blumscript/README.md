# BlumScript Syntax Highlighting (VS Code / Cursor / Linguist Grammar)

TextMate-грамматика (`syntaxes/blumscript.tmLanguage.json`) для языка **BlumScript** (`.blm`), совместимая с VS Code, Cursor, Antigravity IDE и стандартом GitHub Linguist.

## Локальная установка в VS Code / Cursor

Скопируйте или сделайте симлинк папки `editors/vscode-blumscript` в каталог расширений:

- **Windows (PowerShell):**
  ```powershell
  Copy-Item -Recurse -Force .\editors\vscode-blumscript "$env:USERPROFILE\.vscode\extensions\blumscript-1.2.0"
  ```
- **Linux / macOS:**
  ```sh
  mkdir -p ~/.vscode/extensions
  ln -s "$(pwd)/editors/vscode-blumscript" ~/.vscode/extensions/blumscript-1.2.0
  ```

После перезапуска редактора все файлы `*.blm` будут подсвечиваться автоматически.
