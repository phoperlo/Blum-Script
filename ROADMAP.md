# BlumScript — дорожная карта и readiness-чеклист

**Версия:** 1.2.0
**Текущий статус:** компилятор полностью self-hosted (`selfhost/`), реализованы C-FFI (`extern`), function pointers (`func(...)`), методы структур (`impl` / `func (self)`), дженерики (`<T>`), срезы (`[]T`), `@packed`, `.rdata`, `[func_name]` в inline-asm и стандартная библиотека `std/`.
**Статус Rust-версии (`src/`):** Legacy Stage0 официально помечена как **устаревшая (deprecated archive)** после выхода `1.2.0`; вся дальнейшая разработка идёт исключительно на BlumScript (`selfhost/`).

---

## 1. Readiness-чеклист (обязателен до self-hosting)

Каждый пункт считается закрытым только если он работает одинаково в четырёх
режимах: `run` (IR-интерпретатор), `run --no-ir` (legacy AST → x64),
ELF (Linux, нативный запуск) и PE (Windows, Wine). Все пункты ниже проверены
именно так на `examples/modern.blm`.

| # | Возможность | Статус | Где реализовано | Проверка |
|---|-------------|--------|-----------------|----------|
| 1 | `switch` / `case` / `default`, fallthrough, `break` | ✅ | `parser.rs`, `irgen.rs` (`lower_switch`), `native.rs` (`switch_stmt`) | `examples/modern.blm` |
| 2 | Составное присваивание `+= -= *= /= %= &= |= ^= <<= >>=` | ✅ | `ast.rs` (`Expr::AssignOp`), `irgen.rs`, `native.rs` (`compound_assign`) | `examples/modern.blm` |
| 3 | `++` / `--` (prefix и postfix, старый/новый результат) | ✅ | `ast.rs` (`Expr::IncDec`), `irgen.rs`, `native.rs` | `examples/modern.blm` |
| 4 | `sizeof(expr)` и `sizeof(type)`, включая массивы и структуры | ✅ | `ast.rs` (`Expr::SizeofExpr`), `parser.rs`, `irgen.rs`, `native.rs` | `examples/modern.blm` |
| 5 | `enum` с явными/неявными значениями, константы в выражениях | ✅ | `ast.rs` (`Stmt::Enum`), `parser.rs` (`enum_types`) | `examples/modern.blm` |
| 6 | `do / while`, `continue` ведёт на проверку условия | ✅ | `ast.rs` (`Stmt::DoWhile`), `irgen.rs` (`lower_do_while`), `native.rs` (`do_while`) | `examples/modern.blm` |
| 7 | Литералы массивов `[a, b, c]` | ✅ | `ast.rs` (`Expr::ArrayLit`), `parser.rs`, `irgen.rs`, `native.rs` | `examples/modern.blm` |
| 8 | Литералы структур `T { f: v }`, вложенные, висячая запятая | ✅ | `ast.rs` (`Expr::StructLit`), `parser.rs`, `irgen.rs`, `native.rs` | `examples/modern.blm` |
| 9 | Статическая проверка `let` (присваивание, `+=`, `++/--`) | ✅ | `parser.rs` (`bindings`, `check_mutable`) | `parser::tests::rejects_assignment_to_let` |
| 10 | Memory/string stdlib: `memcpy`, `memset`, `memcmp`, `strcmp`, `strcpy` | ✅ | `runtime.rs`, `irgen.rs`, `native.rs`, `interp.rs` | `examples/modern.blm` |
| 11 | Диагностика с `file:line` для парсера и бэкенда | ✅ | `main.rs` (`parse_source`, `compile`), `irgen.rs` (`line`), `native.rs` (`cur_line`) | ошибки `check`/`run` |
| 12 | Автотесты парсера, кодогенератора и паритета | ✅ | `cargo test --release` — 16 unit-тестов + 7 интеграционных (`tests/parity.rs`) | `tests/parity.rs` |

Дополнительно закрыто ранее:

- Linux-порт: IR-интерпретатор, ELF64 executable/object, Linux runtime на
  `syscall`, `Target::Linux`, CLI-форматы, запуск ELF без Wine.
- DWARF (`.debug_info`/`.debug_line`/`.debug_str`) для ELF и ELF-object.
- CodeView (`.debug$S`) для COFF; `lld-link /debug` даёт PDB.
- `argc()` / `argv(i)` с Unicode-разбором командной строки Windows.
- Полный паритет примеров: `run` == ELF == PE/Wine для `hello`, `elseif`,
  `features`, `floats`, `lowlevel`, `structs_by_value`, `varargs`, `asm`,
  `imports`, `modern`.

---

## 2. Правила паритета

Любая новая языковая возможность обязана:

1. Иметь представление в AST.
2. Понижаться в IR (`irgen.rs`) — это основной путь `run` и `build`.
3. Поддерживаться в legacy-бэкенде (`native.rs`) для `--no-ir`.
4. Иметь реализацию в интерпретаторе, если это runtime-функция (`interp.rs`).
5. Давать идентичный вывод во всех четырёх режимах.
6. Иметь пример в `examples/` и, где возможно, unit-тест.

Регрессия паритета — блокер. Проверка:

```bash
export WINEPREFIX=/tmp/opencode/wineprefix WINEDEBUG=-all
blumsc run examples/modern.blm            > a
blumsc run examples/modern.blm --no-ir    > b
blumsc build examples/modern.blm -o m.elf && ./m.elf > c
blumsc build examples/modern.blm -o m.exe && wine m.exe > d
diff -q a b && diff -q a c && diff -q a d
```

---

## 3. Прогресс по языку и вытеснению Rust

Реализовано в **v1.1.0 → v1.2.0** (в `selfhost/` и `std/`):

- [x] `defer` (LIFO-очистка блоков, циклов, `switch` и `return` в IR, `--no-ir` и интерпретаторе).
- [x] Строки в heap: `s1 + s2`, `s += s2`, `substr`, `str_find`.
- [x] Произвольный файловый и байтовый I/O: `read_bytes`, `read_file`, `write_bytes`, `file_exists`, `delete_file`.
- [x] Подпроцессы, окружение и таймер: `exec`, `spawn`, `wait`, `exit`, `sleep_ms`, `ticks_ms`, `getenv`, `exe_path`.
- [x] Самодостаточный `blumsc run` в `selfhost` (включая `--no-ir`, `asm {}` и `extern`).
- [x] Автообновление с GitHub Releases (`selfhost/updater.blm`, `blumsc update`).
- [x] **v1.2.0 P.6:** `@packed` структуры, `.rdata` read-only секция, `[func_name]` в `asm { ... }`.
- [x] **v1.2.0 P.2:** Указатели на функции `func(T1, T2) -> Ret`, `&fn`, косвенные вызовы `cb(...)`.
- [x] **v1.2.0 P.3:** Методы структур (`impl Struct { ... }`, `func (self: *Struct) name(...)`, `.` и `->`).
- [x] **v1.2.0 P.5:** Срезы `[]T` (`arr[start..end]`, `s.len`, `s.ptr`, `s[i]`).
- [x] **v1.2.0 P.4:** Дженерики `<T>` (`struct Vec<T>`, `func name<T>(...)`) с AST-мономорфизацией (`selfhost/mono.blm`).
- [x] **v1.2.0 P.1:** C-FFI `extern "lib.dll" func ...` / `.so` (многобиблиотечный `.idata`, динамический ELF `.dynsym`/`.rela.dyn`/`.dynamic`/`.got`, Win64 + System V AMD64 ABI).
- [x] **v1.2.0 P.7:** Стандартная библиотека `std/` (`std/vec.blm`, `std/string.blm`, `std/io.blm`, `std/win32.blm`, `std/linux.blm`) + 3-ступенчатый self-hosted bootstrap fixpoint + тесты `tests/v1_2_features.blm`, `tests/v1_2_asm_ro.blm` и `tests/v1_2_linux.blm`.
- [x] **v1.2.0 Linux x86-64 Port:** нативный ELF64-компилятор `blumsc`, хост-режимы `run`/`build`/`update` под Linux, `std/linux.blm`, `installer/install.sh` + `installer/package-linux.ps1` (`blumscript-1.2.0-linux-x86_64.tar.gz`).
- [x] **Post-1.2.0 статус Rust (`src/`):** Rust Stage0 помечен как deprecated legacy; удаление `src/`/`Cargo.toml` возможно в следующем цикле после стабилизации 1.2.0.

---

## 4. Gate для self-hosting

Self-hosting разрешён только когда одновременно выполнено:

- [x] Все 12 пунктов readiness-чеклиста закрыты.
- [x] `cargo test --release` зелёный (16 unit + 8 интеграционных в `tests/parity.rs`).
- [x] `examples/modern.blm` совпадает во всех четырёх режимах.
- [x] Нет известных регрессий паритета на остальных примерах.
- [x] Диагностика содержит `file:line`.
- [x] Есть стабильный memory/string stdlib.

**Следующий шаг после gate (полностью выполнен — `selfhost/`):** компилятор BlumScript
полностью переписан на самом BlumScript (`selfhost/std.blm`, `imports.blm`, `lexer.blm`,
`types.blm`, `ast.blm`, `parser.blm`, `x64.blm`, `pe.blm`, `dwarf.blm`,
`elf.blm`, `codeview.blm`, `coff.blm`, `elfobj.blm`, `runtime.blm`,
`inline_asm.blm`, `ir.blm`, `irgen.blm`, `opt.blm`, `regalloc.blm`,
`ircg.blm`, `interp.blm`, `codegen.blm`, `main.blm`), включает трёхадресное IR,
оптимизатор, linear-scan regalloc, IR-интерпретатор (`run` / `-- <args>`), `hex` /
`--emit-bytes` / `--emit-ir` / `--no-ir`, inline `asm`, `.exe`/`.dll`/`.obj`/`.elf`/`.so`/`.o`
и проходит трёхэтапный bootstrap fixpoint (`stage1` → `stage2` == `stage3` побайтово)
в `tests/parity.rs`.
