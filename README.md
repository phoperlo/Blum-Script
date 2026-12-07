# BlumScript

Самодостаточный компилируемый язык с английскими ключевыми словами и возможностями C: от высокоуровневых функций, структур и `defer` до указателей, `malloc/free`, `sizeof`, `cast<T>`, подпроцессов и вставок машинного кода `asm { ... }`. Компилятор полностью **написан на самом BlumScript (`selfhost/`)** и сам генерирует x86-64 машинный код и образы `PE32+` / `ELF64` / `COFF` — без C, без ассемблера, без LLVM и без Rust при обычной разработке. На Windows это `.exe`/`.dll`, на Linux — статический ELF, общающийся с ядром напрямую через `syscall`.

## Сборка компилятора (Self-Hosted, без Rust)

```powershell
.\bootstrap.ps1
```

Собирает `target\release\blumsc_self.exe` из `selfhost\main.blm`, проверяет трёхэтапный fixpoint (`stage2 == stage3` по SHA-256) и прогоняет self-hosted тесты.

> **BlumScript v1.2.0** — полностью self-hosted компилятор без зависимости от Rust при разработке. Реализация в `src/` на Rust официально переведена в статус **Legacy Stage0 (deprecated archive, заморожена на v1.1.0)** и используется только как исторический seed при холодном старте (`.\bootstrap.ps1 -SeedRust`).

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
blumsc run    <file.blm> [--emit-ir] [--no-ir] [--no-update] [-- <args>...]
blumsc build  <file.blm> [out] [-o out] [--format exe|dll|obj|elf|so|elfobj] [--lib] [--emit-bytes] [--no-ir] [--emit-ir] [--no-update]
blumsc check  <file.blm> [--lib] [--no-ir] [--emit-ir] [--no-update]
blumsc update                       # проверить обновления на GitHub и обновиться вручную
blumsc tokens <file.blm>
blumsc ast    <file.blm>
blumsc hex    <file.blm>
```

Установленный `blumsc` автоматически проверяет наличие новой версии на GitHub Releases (с кэшем раз в 30 минут) при запуске `run` / `build` / `check` / `obj` / `hex`, скачивает свежую `Self-Hosted` сборку, подменяет бинарник и сразу продолжает выполнение команды уже новой версией. Отключить проверку можно флагом `--no-update` или переменной `BLUMSC_NO_UPDATE=1`.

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
- подпроцессы, окружение и тайминг: `exec(cmd)`, `spawn(cmd)`, `wait(handle)`, `exit(code)`, `sleep_ms(ms)`, `ticks_ms()`, `getenv(name)`, `exe_path()`
- вещественные числа `float` (IEEE-754 double) на SSE2: арифметика, сравнения, `XMM0..3` в ABI, печать 6 знаков, `nan`/`inf`
- `import "file.blm"` с рекурсивным раскрытием
- `asm { ... }` — текстовый inline-ассемблер (мнемоники, метки, доступ к локальным и глобальным переменным) плюс совместимый режим raw hex-байтов
- вариативные функции `func f(a: int, ...)` с C-совместимым varargs ABI: дублирование float в GP-слоты, home space, `va_int`/`va_float`
- трёхадресное IR с оптимизациями (свёртка констант, тождества, DCE, strength reduction) и линейной регистровой аллокацией — локалы и промежуточные значения живут в регистрах, спиллы только при нехватке
- собственный рантайм на машинном коде: печать чисел/строк/символов/bool, `strlen`, heap
- **C-FFI / `extern`:** `extern "user32.dll" func MessageBoxA(...) -> int;` и `.so` на Linux — многобиблиотечный `.idata` (PE32+) и `.dynsym`/`.rela.dyn`/`.dynamic`/`.got` (ELF64) по Win64 ABI и System V AMD64 ABI (включая variadic)
- **Указатели на функции и коллбэки:** тип `func(T1, T2) -> Ret`, взятие адреса `&fn` (и `fn`), косвенные вызовы `cb(...)`, поля структур и массивы указателей
- **Методы структур:** блоки `impl Struct { ... }` и Go-приёмники `func (self: *Struct) name(...)`, вызовы `obj.method()` и `ptr->method()`
- **Дженерики `<T>`:** обобщённые структуры `struct Vec<T>` и функции `func swap<T>(...)` с мономорфизацией на этапе компиляции
- **Срезы `[]T`:** жирный указатель `{ ptr: *T, len: int }`, `arr[start..end]` (`..end`, `start..`, `..`), поля `s.len`/`s.ptr` и индексация `s[i]`
- **Низкоуровневые улучшения:** `@packed struct`, секция `.rdata` только для чтения для строк и констант, `[func_name]` в `asm { ... }` (`lea`/`mov`/`call`/`jmp`)
- **Стандартная библиотека `std/`:** `std/vec.blm`, `std/string.blm`, `std/io.blm`, `std/win32.blm`, `std/linux.blm` (резолвятся автоматически рядом с бинарником)
- **разделяемые библиотеки:** PE32+ `.dll` с таблицей экспорта и ELF64 `.so` с `.dynsym`/`.hash`/`DT_INIT`; `main` не обязателен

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
- `v1_2_showcase.blm` — возможности v1.2.0 (`Vec<T>`, срезы `[]T`, методы, коллбэки, `@packed`, `extern` / `std/`);
- `linux_ffi.blm` — нативный пример под Linux x86-64 (`std/linux.blm`, C-FFI `libc.so.6`, `Vec<T>`, `Str`);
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

## Установка (Windows и Linux)

Основная поставка не зависит от Rust (`bin/blumsc` или `bin\blumsc.exe`, `std/*.blm`, `selfhost/*.blm`, документация, примеры, обучающий сайт):

- **Windows x64 — `BlumScript-1.2.0-SelfHosted-Setup.exe`** (плюс portable `blumscript-1.2.0-selfhosted-windows.zip`): не требует прав администратора, добавляет `bin` в `PATH`, создаёт ярлыки и запись в «Приложения и возможности».
- **Linux x86-64 — `blumscript-1.2.0-linux-x86_64.tar.gz`**: нативный ELF64-компилятор (`bin/blumsc`), `std/*.blm` (включая `std/linux.blm`), `selfhost/*.blm`, `install.sh` и `uninstall.sh`. На Linux `blumsc` по умолчанию собирает ELF64, сам ставит `+x` и поддерживает автообновление (`blumsc update`):

```sh
tar -xzf blumscript-1.2.0-linux-x86_64.tar.gz
sh blumscript/install.sh
# или установка в один шаг:
curl -fsSL https://raw.githubusercontent.com/phoperlo/Blum-Script/main/installer/install.sh | sh
```

Устаревший `BlumScript-1.1.0-Rust-Setup.exe` (**Legacy Stage0**, deprecated) собирается только при явном флаге `.\installer\package.ps1 -IncludeRust`.

```
bootstrap.ps1                # сборка и проверка selfhost (stage2 == stage3) + кросс-компиляция ELF64
installer/install.sh         # установщик для Linux x86-64 (~/.local/share/blumscript + ~/.local/bin/blumsc)
installer/uninstall.sh       # удаление для Linux
installer/package-linux.ps1  # сборка архива blumscript-1.2.0-linux-x86_64.tar.gz
installer/BlumScriptSetup.cs # исходник Windows GUI-мастера (.NET 4.x WinForms)
installer/package.ps1        # по умолчанию пакует только SelfHosted; -IncludeRust для legacy Stage0
installer/install.bat        # запускает BlumScriptSetup.exe (или install.ps1)
installer/install.ps1        # консольный режим: -Edition SelfHosted|Rust, -NoPath, -Build, -Open
installer/uninstall.ps1      # удаление через PowerShell
```

Подробности: **[installer/README.md](installer/README.md)**.

## Структура проекта

```
blumscript_rust/
├── VERSION           # единый файл версии (1.2.0)
├── bootstrap.ps1     # self-hosted сборка stage1->stage2==stage3 и проверки PE + ELF64 без Rust
├── DOCUMENTATION.md
├── LINUX_HANDOFF.md
├── README.md
├── ROADMAP.md
├── std/              # стандартная библиотека v1.2.0 (vec, string, io, win32, linux)
├── selfhost/         # ОСНОВНОЙ компилятор BlumScript на самом BlumScript (24 модуля .blm)
├── examples/         # примеры .blm (включая v1_2_showcase.blm и linux_ffi.blm)
├── site/             # обучающий HTML-сайт с песочницей
├── installer/        # установщики и упаковщики для Windows (.exe/.zip) и Linux (.tar.gz/install.sh)
├── src/              # [LEGACY / DEPRECATED] старая реализация Stage0 на Rust (заморожена на 1.1.0)
├── Cargo.toml        # [LEGACY / DEPRECATED] манифест Stage0 на Rust
└── tests/            # интеграционные тесты v1.2.0 (Windows + Linux ELF64) и legacy-паритета
```

## Лицензия

Учебный/исследовательский проект. Используйте свободно.
