# BlumScript

Компилируемый язык с английскими ключевыми словами и возможностями C: от высокоуровневых функций и структур до указателей, `malloc/free`, `sizeof`, `cast<T>` и сырых вставок машинного кода. Написан на Rust и **сам генерирует x86-64 машинный код и PE32+ / ELF64 образы** — без C, без ассемблера, без LLVM, без внешнего линковщика. На Windows это `.exe`, на Linux — статический ELF, который общается с ядром напрямую через `syscall`.

## Сборка компилятора

```powershell
cargo build --release
```

Бинарник: `target\release\blumsc.exe`.

Нужен только Rust. C-компилятор и линковщик не требуются: бэкенд пишет байты инструкций и собирает образ сам.

## Быстрый старт

`hello.blm`:

```blumscript
func main() -> int {
    print("Hello, BlumScript!");
    return 0;
}
```

```powershell
blumsc run hello.blm
```

```
Hello, BlumScript!
```

`run` исполняет IR напрямую и ничего не пишет на диск. Файлы создаются
только командой `build`:

```powershell
blumsc build hello.blm hello.exe   # PE32+ исполняемый файл
blumsc build hello.blm hello       # ELF64 (на Linux) / PE (на Windows)
blumsc build hello.blm hello.obj   # COFF объектный файл
blumsc build hello.blm hello.o     # ELF64 объектный файл
blumsc build hello.blm hello.dll   # PE32+ разделяемая библиотека
blumsc build hello.blm hello.so    # ELF64 разделяемая библиотека
```

Оба объектных формата несут отладочную информацию, поэтому шаг по исходнику
работает и после линковки:

* COFF `.obj` — CodeView `.debug$S` (`S_GPROC32`, таблицы строк, имя файла);
* ELF `.o` — DWARF `.debug_info`/`.debug_line`/`.debug_str`.

Исполняемые ELF-файлы тоже содержат DWARF-секции и символы, так что `gdb`
показывает строки `.blm` без пересборки:

```
blumsc build hello.blm hello.elf
gdb hello.elf
(gdb) break hello.blm:15
(gdb) run
```

## CLI

```
blumsc run   <file.blm> [--emit-ir]
blumsc build <file.blm> [out] [-o out] [--format exe|dll|obj|elf|so|elfobj] [--lib] [--emit-bytes] [--no-ir] [--emit-ir]
blumsc check <file.blm> [--lib] [--no-ir] [--emit-ir]
blumsc tokens <file.blm>
blumsc ast    <file.blm>
blumsc hex    <file.blm>
```

`--emit-bytes` / `hex` печатают сгенерированный машинный код hex-дампом.
`--emit-ir` показывает оптимизированное IR, карту регистров и спиллы,
`--no-ir` собирает тела функций старым прямым путём AST → x64 (A/B-сравнение).
На Linux `run --no-ir` и программы с `asm {}` собираются в ELF и запускаются
напрямую, без Wine; PE-образы по-прежнему запускаются через Wine.

## Разделяемые библиотеки

`build` умеет собирать `.dll` (PE32+) и `.so` (ELF64 `ET_DYN`). У библиотеки
не требуется `main`, а все функции и глобалы верхнего уровня попадают в
таблицу экспорта:

```powershell
blumsc build examples/lib.blm libblumscript.so
blumsc build examples/lib.blm blumscript.dll
blumsc check examples/lib.blm --lib
```

На Windows загрузчик вызывает `DllMain` (`DLL_PROCESS_ATTACH`), на Linux —
`DT_INIT`; глобальные инициализаторы выполняются один раз. Экспортируемые
функции сохраняют соглашение BlumScript (Microsoft x64) на обоих таргетах,
поэтому C-хост на Linux вызывает их через `__attribute__((ms_abi))`:

```c
typedef int (*fn2)(int, int) __attribute__((ms_abi));
void *h = dlopen("./libblumscript.so", RTLD_NOW);
fn2 add = (fn2)dlsym(h, "add");
printf("%d\n", add(2, 3));   // 5
```

`int` в BlumScript 64-битный, поэтому при передаче структур из C используйте
`long long`/`int64_t`, а не `int`.

## Возможности

- `let` / `var`, вывод типов, явные аннотации `name: type`; `let` защищён от переприсваивания на этапе компиляции
- `func` с типизированными параметрами и `-> тип`
- `if` / `else` / `else if`, `while`, `do/while`, трёхчастный `for`, `switch` с fallthrough, `break`, `continue`, `return`, `defer` (отложенное выполнение в порядке LIFO при выходе из блока, `return`, `break`, `continue`)
- составное присваивание `+= -= *= /= %= &= |= ^= <<= >>=`, префиксные и постфиксные `++`/`--`
- `enum` с явными и неявными значениями; константы подставляются в выражения
- литералы массивов `[1, 2, 3]` и структур `Point { x: 1, y: 2 }`, включая вложенные
- `sizeof(тип)` и `sizeof(выражение)`
- `struct` с доступом `.` и `->`, вложенные структуры, выравнивание полей
- структуры и массивы по значению: аргументы, возврат, копирование (ABI-классификатор, скрытый указатель возврата)
- указатели `*T`, `&`, `*`, арифметика указателей, индексация `[]`
- `malloc` / `free` (через `HeapAlloc` / `HeapFree`), `sizeof`, `cast<T>(...)`
- строки и встроенные: `s1 + s2`, `s += s2`, `substr`, `str_find`, `print`, `len`, `strlen`, `to_int`, `to_float`, `memcpy`, `memset`, `memcmp`, `strcmp`, `strcpy`
- консольный ввод: `read_str()`, `read_int()`, `read_char()`
- файлы и байты (включая произвольные существующие файлы с `\0`): `open`, `read`, `write`, `file_size`, `close`, `read_bytes`, `read_file`, `write_bytes`, `file_exists`, `delete_file`
- подпроцессы и тайминг: `exec(cmd)`, `spawn(cmd)`, `wait(handle)`, `exit(code)`, `sleep_ms(ms)`, `ticks_ms()`
- вещественные числа `float` (IEEE-754 double) на SSE2: арифметика, сравнения, `XMM0..3` в ABI, печать 6 знаков, `nan`/`inf`
- `import "file.blm"` с рекурсивным раскрытием
- `asm { ... }` — текстовый inline-ассемблер (мнемоники, метки, доступ к локальным и глобальным переменным) плюс совместимый режим raw hex-байтов
- вариативные функции `func f(a: int, ...)` с C-совместимым varargs ABI: дублирование float в GP-слоты, home space, `va_int`/`va_float`
- трёхадресное IR с оптимизациями (свёртка констант, тождества, DCE, strength reduction) и линейной регистровой аллокацией — локалы и промежуточные значения живут в регистрах, спиллы только при нехватке
- собственный рантайм на машинном коде: печать чисел/строк/символов/bool, `strlen`, heap
- разделяемые библиотеки: PE32+ `.dll` с таблицей экспорта и ELF64 `.so` с `.dynsym`/`.hash`/`DT_INIT`; `main` не обязателен
- соглашение вызова Microsoft x64, импорт только из `kernel32.dll`

## Примеры

Смотрите `examples/`:

- `hello.blm` — приветствие, фибоначчи, циклы;
- `lowlevel.blm` — структуры, указатели, `malloc`, разыменование;
- `imports.blm` — импорт модуля, рекурсия, raw-вставка машинного кода;
- `elseif.blm` — цепочка `else if`;
- `io.blm` — консольный ввод и работа с файлами;
- `floats.blm` — вещественные числа: арифметика, структуры, массивы, преобразования, `nan`/`inf`;
- `structs_by_value.blm` — структуры и массивы по значению: аргументы, возврат, копирование, рекурсия;
- `asm.blm` — inline-ассемблер: регистры, локальные метки, `[local]`/`[global]`, вызов функций, SSE;
- `varargs.blm` — вариативные функции, дублирование float в GP-слоты, `va_int`/`va_float`;
- `features.blm` — вложенные структуры, массивы, `malloc`, `sizeof`;
- `modern.blm` — enum, `switch`, `do/while`, `+=`/`++`, `sizeof(expr)`, литералы, memory-stdlib;
- `lib.blm` — разделяемая библиотека без `main`: экспорт функций и глобалов, `DllMain`/`DT_INIT`;
- `utils.blm` — модуль с функциями.

```powershell
blumsc run .\examples\hello.blm
blumsc run .\examples\lowlevel.blm
blumsc run .\examples\imports.blm
blumsc run .\examples\floats.blm
blumsc run .\examples\structs_by_value.blm
blumsc run .\examples\asm.blm
blumsc run .\examples\varargs.blm
blumsc run .\examples\modern.blm
```

## Документация

Полное описание языка, типов, синтаксиса, стандартной библиотеки, архитектуры компилятора и ограничений: **[DOCUMENTATION.md](DOCUMENTATION.md)**.

## Обучающий сайт

Интерактивный курс с примерами и встроенной песочницей (мини-интерпретатор подмножества языка):

```
site/index.html
```

Откройте файл в браузере. Разделы: введение, установка, первая программа, переменные и типы, операторы, условия и циклы, функции, структуры, указатели и память, импорты и `asm`, песочница, шпаргалка.

## Установщик (две раздельные редакции)

Компилятор поставляется в двух независимых графических установщиках (в каждом устанавливается **только один** бинарник `bin\blumsc.exe`):

- **`BlumScript-1.1.0-SelfHosted-Setup.exe`** *(рекомендуется)* — полностью self-hosted компилятор (написан на BlumScript, не зависит от Rust) + исходники `selfhost/*.blm`, документация, примеры и сайт;
- **`BlumScript-1.1.0-Rust-Setup.exe`** — начальная реализация `Stage0` на Rust (для разработки, сравнения и первичного bootstrap).

Оба мастера не требуют прав администратора, добавляют `bin` в пользовательский `PATH` (`WM_SETTINGCHANGE`), создают ярлыки в меню «Пуск» и регистрируются в «Приложения и возможности».

Сборка обоих пакетов:

```
installer/BlumScriptSetup.cs # исходник Windows GUI-мастера (.NET 4.x WinForms)
installer/package.ps1        # собирает dist/selfhosted, dist/rust, оба Setup.exe и zip
installer/install.bat        # запускает BlumScriptSetup.exe (или install.ps1)
installer/install.ps1        # консольный режим: -Edition SelfHosted|Rust, -NoPath, -Build, -Open
installer/uninstall.ps1      # удаление через PowerShell
```

Подробности: **[installer/README.md](installer/README.md)**.

## Структура проекта

```
blumscript_rust/
├── Cargo.toml
├── DOCUMENTATION.md
├── LINUX_HANDOFF.md
├── README.md
├── ROADMAP.md
├── src/
│   ├── main.rs       # CLI (run, build, check, tokens, ast, hex)
│   ├── lexer.rs      # токенизация и номера строк
│   ├── ast.rs        # AST
│   ├── parser.rs     # рекурсивный спуск, проверка mutability (`let`)
│   ├── types.rs      # система типов
│   ├── x64.rs        # кодировщик инструкций x86-64, метки, фиксапы
│   ├── inline_asm.rs # двухпроходный текстовый и raw-hex inline-ассемблер
│   ├── ir.rs         # трёхадресное IR: инструкции, терминаторы, блоки, Builder
│   ├── irgen.rs      # AST → IR: типы, места, агрегаты, вызовы, builtins
│   ├── opt.rs        # оптимизации IR
│   ├── regalloc.rs   # линейный скан, клоббер-маски, спиллы
│   ├── ircg.rs       # IR → x86-64: пролог/эпилог, вызовы, терминаторы
│   ├── interp.rs     # интерпретатор IR (`blumsc run` без артефактов)
│   ├── native.rs     # драйвер проходов + legacy-кодоген (AST → машинный код)
│   ├── runtime.rs    # рантайм на машинном коде (Windows WinAPI + Linux syscall)
│   ├── abi.rs        # смещения, индексы IAT, импорты kernel32
│   ├── pe.rs         # PE32+ writer (.exe и .dll с таблицей экспорта)
│   ├── coff.rs       # COFF .obj writer
│   ├── codeview.rs   # CodeView .debug$S для COFF
│   ├── elf.rs        # ELF64 writer (ET_EXEC и ET_DYN .so)
│   ├── elfobj.rs     # ELF64 ET_REL .o writer
│   ├── dwarf.rs      # DWARF v4 (.debug_info/.debug_line/.debug_str)
│   └── imports.rs    # раскрытие import + запуск образа
├── tests/            # интеграционные тесты паритета, CLI, I/O, DLL/SO и self-hosting
├── selfhost/         # полный компилятор BlumScript на самом BlumScript (IR-пайплайн, интерпретатор `run`, `hex`, exe/dll/obj/elf/so/o, inline asm; stage1 -> stage2 == stage3)
├── examples/         # примеры .blm
├── site/             # обучающий HTML-сайт с песочницей
└── installer/        # установщик, деинсталлятор, упаковка
```

## Лицензия

Учебный/исследовательский проект. Используйте свободно.
