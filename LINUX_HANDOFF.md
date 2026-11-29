# Состояние проекта на момент переезда на Linux

Версия: 1.1.0 (в `Cargo.toml` уже поднята, релиз ещё не создан).
Последний коммит Windows-этапа: `193fd88` — «COFF object writer: sections,
symbols, relocations; source line markers (block 7, part 1)».

## Что готово и проверено

| Блок | Состояние |
|------|-----------|
| 1–5 | ввод/файлы, float/double, агрегаты по значению, текстовый `asm`, varargs — готово |
| 6 | IR: три-адресное представление, оптимизатор, linear-scan regalloc — готово, `--no-ir` даёт побайтово тот же вывод |
| 7.1 | COFF `.obj`: `.text`/`.rdata`/`.data`, таблица символов, `REL32`/`ADDR64`, `__imp_*`, `__blumsc_entry_ptr` — готово |
| 7.2 | CodeView `.debug$S` — **не начато** (сделан только сбор номеров строк) |
| 7.3 | `S_LOCAL`/`S_DEFRANGE` для локалов — не начато |

### Проверка блока 7.1 (Windows)

```
blumsc build examples\hello.blm --emit-obj
rust-lld -flavor link /subsystem:console /entry:blumsc_start /nodefaultlib ^
    /libpath:"C:\Program Files (x86)\Windows Kits\10\Lib\10.0.26100.0\um\x64" ^
    /out:hello.exe hello.obj kernel32.lib
```

Все 10 примеров с `main` дают идентичный вывод в трёх режимах:
`blumsc run`, `--no-ir`, и `.obj` + `rust-lld`. Единственное расхождение —
`examples/io.blm`: печатается значение handle (`0x90` против `0xa8`),
это разные адреса кучи у двух линковщиков, не баг.

## Что сделано в последнем коммите (заготовка под CodeView)

Номера строк протянуты через весь конвейер, но пока **никуда не пишутся**:

* `lexer::lex_lines(src) -> (Vec<Tok>, Vec<u32>)` — параллельный вектор строк,
  `lex()` остался обёрткой;
* `parser::Parser::with_lines(toks, lines)`, в `parse_program`/`parse_block`
  перед каждым оператором вставляется `Stmt::Line(n)`;
* `Asm::mark_line(line)` + `Asm::lines: Vec<(u32 offset, u32 line)>` —
  смещения уже финальные (патчи `patch_u32` длину кода не меняют);
* legacy-эмиттер: `Stmt::Line(n) => asm.mark_line(n)`;
* IR: `Inst::Line(u32)` (не имеет def/uses/эффектов), `irgen` кладёт его в
  поток, `ircg` вызывает `asm.mark_line`, оптимизатор его не трогает;
* `Output.lines` собирается в `native::compile_with`.

## Следующий шаг: `.debug$S`

План (всё уже посчитано, осталось записать байты в `src/coff.rs`):

1. Четвёртая секция `.debug$S`, `IMAGE_SCN_CNT_INITIALIZED_DATA |
   MEM_READ | MEM_DISCARDABLE | ALIGN_1BYTES`.
2. Подсекции (`u32 kind`, `u32 len`, payload, паддинг до 4):
   * `0xF3` STRINGTABLE — имя исходника;
   * `0xF4` FILECHKSMS — одна запись `{offFileName=0, cbChecksum=0, kind=0}`
     (6 байт + 2 паддинга);
   * `0xF1` SYMBOLS — `S_OBJNAME (0x1101)`, `S_COMPILE3 (0x113C,
     machine=0xD0, lang=C++)`, затем на каждую функцию
     `S_GPROC32 (0x1110)` + `S_END (0x0006)`;
   * `0xF2` LINES — по одной подсекции на функцию:
     `{offCon, segCon=1, flags=0, cbCon}` +
     `{offFile=0, nLines, cbBlock=8*nLines}` +
     записи `{offset (относительно offCon), flags = line | (1<<31)}`.
3. Границы функций: `blumsc_start` = `[0, entry)`, далее `obj.fns`
   отсортировать по смещению, размер = следующее смещение − текущее,
   последняя = до `text_len`.
4. Строки из `Output.lines` разложить по этим диапазонам; если у функции нет
   ни одной метки — подсекцию не писать.

Валидация: `rust-lld -flavor link /debug /pdb:hello.pdb ...` — lld сам
разбирает CodeView и падает на кривой структуре; плюс юнит-тест в
`coff.rs`, который парсит собственный `.debug$S` обратно.

## Переезд на Linux: что именно меняется

Фронтенд (`lexer`, `parser`, `ast`, `types`, `imports`) переносится **как есть**.
Меняются три слоя:

| Слой | Windows (сейчас) | Linux |
|------|------------------|-------|
| ABI | Microsoft x64: RCX/RDX/R8/R9, shadow space 32, home space для varargs | SysV AMD64: RDI/RSI/RDX/RCX/R8/R9, XMM0-7, AL = число векторных аргументов для varargs, red zone 128 |
| Runtime | `kernel32.dll`: GetStdHandle/WriteFile/ReadFile/ExitProcess/GetCommandLineA/VirtualAlloc | прямой `syscall`: `write`(1)/`read`(0)/`exit_group`(231)/`mmap`(9)/`brk`(12), либо libc через `extern "C"` |
| Вывод | PE32+ writer (`pe.rs`) + COFF (`coff.rs`) | ELF64 ET_EXEC writer + ELF64 ET_REL (`.o`) + DWARF `.debug_line`/`.debug_info` |

Порядок работ, чтобы дерево не ломалось:

1. `abi.rs`: таблица импортов → таблица символов libc (`write`, `read`,
   `exit`, `mmap`, `brk`, `malloc` не нужен — свой арендатор в `runtime.rs`).
2. `x64.rs`: кодировщик уже почти нейтрален; убрать `Fixup::Iat` в пользу
   `Fixup::Plt`/`Fixup::Got` (R_X86_64_PLT32), добавить `mov` в RDI/RSI.
3. `native.rs`/`ircg.rs`: регистры аргументов и `staging` под SysV
   (нет shadow space, но нужен `al` для variadic и выравнивание 16 на входе
   в `call`; red zone можно не использовать).
4. `runtime.rs`: `bs_print_*` через `write(1, ...)`, чтение через `read(0,...)`,
   `exit_group` вместо `ExitProcess`.
5. `elf.rs` — новый writer, по образцу `pe.rs` (2 PT_LOAD: R+X и R+W,
   `.interp` не нужен для статики, entry = `_start`).
6. `elfobj.rs` — ET_REL: секции `.text/.rodata/.data/.bss`, символы
   GLOBAL/FUNC/OBJECT, релокации `R_X86_64_PC32`/`PLT32`/`64`,
   `.rela.text` с явными addend'ами (в ELF addend **не** лежит в поле).
7. Отладка: DWARF `.debug_line` (state machine: `DW_LNS_copy`,
   `DW_LNS_advance_pc`, `DW_LNS_advance_line`) вместо CodeView — номера строк
   уже собраны, менять только сериализатор.

Ключевое отличие ELF-релокаций от COFF: `S + A - P` для `PC32`/`PLT32`
с addend'ом **в записи** `.rela`, а не в поле инструкции. `Fixup`-семантику
из `pe.rs`/`coff.rs` можно переиспользовать, поменяв только место хранения
addend'а.

## Сборка и запуск

```
cargo build --release
./target/release/blumsc run examples/hello.blm
./target/release/blumsc run examples/hello.blm --no-ir   # A/B
./target/release/blumsc build examples/hello.blm --emit-obj
cargo test --release
```

`--emit-ir` печатает IR каждой функции в stderr.

## Тесты вне репозитория

`%TEMP%\opencode\t1..t4.blm` — регрессии блока 6 (7 параметров, float+int
микс, возврат агрегатов, вложенные циклы с break/continue, сдвиги,
знаковое div/mod); `n1..n3.blm` — негативные (varargs вне variadic,
неверное число аргументов). При переезде их надо пересоздать или
перенести в `tests/`.
