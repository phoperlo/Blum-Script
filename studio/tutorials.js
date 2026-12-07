// Interactive BlumScript v1.2.0 Tutorials built into BlumStudio

window.BLUM_TUTORIALS = [
  {
    id: "01-hello",
    title: "01. Первая программа и типы",
    summary: "Точка входа func main() -> int, неизменяемые let и изменяемые var переменные, базовые типы int, uint, float, bool, string и встроенный вывод print(...).",
    code: `// Урок 1: Первая программа на BlumScript
func main() -> int {
    let language: string = "BlumScript";
    let version: int = 120;
    var counter: int = 1;
    let pi: float = 3.14159;
    let ready: bool = true;

    counter += 41;
    print("Язык: ", language, " v", version);
    print("counter = ", counter, ", pi = ", pi, ", ready = ", ready);
    return 0;
}
`
  },
  {
    id: "02-control-flow",
    title: "02. Условия, циклы и switch",
    summary: "Ветвления if / else if / else, циклы for, while, do/while, оператор switch/case/default и логические операторы.",
    code: `// Урок 2: Управляющие конструкции
func classify(n: int) -> string {
    switch (n) {
        case 0: return "ноль";
        case 1: return "единица";
        default: return "много";
    }
}

func main() -> int {
    var sum: int = 0;
    for (var i: int = 1; i <= 10; i++) {
        if (i % 2 == 0) {
            sum += i;
        }
    }
    print("Сумма чётных 1..10 = ", sum);
    for (var k: int = 0; k < 3; k++) {
        print(k, " -> ", classify(k));
    }
    return 0;
}
`
  },
  {
    id: "03-functions-defer",
    title: "03. Функции, varargs и defer",
    summary: "Рекурсия, передача параметров, отложенное выполнение defer при выходе из функции, а также вариативные функции (...), где слоты 0..N читаются через va_int(i) (1..count для аргументов после count).",
    code: `// Урок 3: Функции, defer и varargs
func sum_var(count: int, ...) -> int {
    var total: int = 0;
    for (var i: int = 1; i <= count; i++) {
        total += va_int(i);
    }
    return total;
}

func demo_defer() {
    let buf: *byte = malloc(64);
    defer free(buf);
    print("Память выделена и освободится через defer автоматически");
}

func main() -> int {
    demo_defer();
    print("sum_var(4, 10, 20, 30, 40) = ", sum_var(4, 10, 20, 30, 40));
    return 0;
}
`
  },
  {
    id: "04-structs-packed",
    title: "04. Структуры, enum и @packed",
    summary: "Определение структур (поля разделяются точкой с запятой ';'), перечисления enum и атрибут @packed для бинарных структур без выравнивания.",
    code: `// Урок 4: Структуры, enum и @packed
enum Status {
    OK = 0,
    ERR = 1
}

@packed
struct PacketHeader {
    magic: byte;
    seq: int;
    flags: uint;
}

struct Point {
    x: int;
    y: int;
}

func add_points(a: Point, b: Point) -> Point {
    return Point { x: a.x + b.x, y: a.y + b.y };
}

func main() -> int {
    let p: Point = add_points(Point { x: 3, y: 4 }, Point { x: 7, y: 6 });
    print("Point = (", p.x, ", ", p.y, ")");
    print("sizeof(PacketHeader) = ", sizeof(PacketHeader), " байт");
    print("Status OK = ", OK);
    return 0;
}
`
  },
  {
    id: "05-pointers-mem",
    title: "05. Указатели, malloc и cast<T>",
    summary: "Низкоуровневая работа с памятью: указатели *T, взятие адреса &x, разыменование *p, malloc/free, sizeof(T) и приведение cast<T>(...).",
    code: `// Урок 5: Указатели и ручное управление памятью
func swap(a: *int, b: *int) {
    let tmp: int = *a;
    *a = *b;
    *b = tmp;
}

func main() -> int {
    var x: int = 100;
    var y: int = 200;
    swap(&x, &y);
    print("После swap: x=", x, ", y=", y);

    let arr: *int = cast<*int>(malloc(4 * sizeof(int)));
    defer free(arr);
    for (var i: int = 0; i < 4; i++) {
        *(arr + i) = (i + 1) * 10;
    }
    print("arr[2] = ", *(arr + 2));
    return 0;
}
`
  },
  {
    id: "06-methods",
    title: "06. Методы структур (impl)",
    summary: "Блоки impl для объявления статических конструкторов Type.new() и методов с получателем self: *Type.",
    code: `// Урок 6: Методы структур (v1.2.0)
struct Counter {
    value: int;
}

impl Counter {
    func new(start: int) -> Counter {
        return Counter { value: start };
    }

    func inc(self: *Counter, delta: int) {
        self->value += delta;
    }

    func get(self: *Counter) -> int {
        return self->value;
    }
}

func main() -> int {
    var c: Counter = Counter.new(10);
    c.inc(5);
    c.inc(27);
    print("Counter = ", c.get());
    return 0;
}
`
  },
  {
    id: "07-generics",
    title: "07. Дженерики <T> и std/vec.blm",
    summary: "Обобщённые структуры struct Box<T> и функции с компиляционной мономорфизацией, а также динамический массив Vec<T> из стандартной библиотеки.",
    code: `// Урок 7: Дженерики <T> и Vec<T>
import "std/vec.blm";

struct Box<T> {
    item: T;
}

impl Box<T> {
    func make(v: T) -> Box<T> {
        return Box<T> { item: v };
    }
}

func main() -> int {
    let bi: Box<int> = Box<int>.make(42);
    let bs: Box<string> = Box<string>.make("Blum");
    print("Box: ", bi.item, ", ", bs.item);

    var v: Vec<int> = Vec<int>.with_cap(4);
    defer v.destroy();
    v.push(11);
    v.push(22);
    v.push(33);
    print("Vec len=", v.len, ", get(1)=", v.get(1));
    return 0;
}
`
  },
  {
    id: "08-slices-strings",
    title: "08. Срезы []T и StringBuilder",
    summary: "Безопасная работа с диапазонами памяти через []T (arr[start..end], s.len, s[i]) и построитель строк StringBuilder из std/string.blm.",
    code: `// Урок 8: Срезы []T и StringBuilder
import "std/string.blm";

func sum_slice(s: []int) -> int {
    var total: int = 0;
    for (var i: int = 0; i < s.len; i++) {
        total += s[i];
    }
    return total;
}

func main() -> int {
    var nums: int[5];
    for (var i: int = 0; i < 5; i++) {
        nums[i] = (i + 1) * 10;
    }
    let mid: []int = nums[1..4];
    print("Сумма nums[1..4] = ", sum_slice(mid));

    var sb: StringBuilder = StringBuilder.new();
    defer sb.destroy();
    sb.push_str("Срезы работают: ");
    sb.push_int(sum_slice(mid));
    print(sb.as_str());
    return 0;
}
`
  },
  {
    id: "09-callbacks-ffi",
    title: "09. Коллбэки и C-FFI (extern)",
    summary: "Указатели на функции func(int) -> int и прямое подключение системных DLL / .so библиотек через extern (кнопка ⚡ --no-ir нативно собирает бинарник).",
    code: `// Урок 9: Указатели на функции + C-FFI (Windows)
import "std/win32.blm";

func apply(x: int, cb: func(int) -> int) -> int {
    return cb(cb(x));
}

func triple(n: int) -> int {
    return n * 3;
}

func main() -> int {
    print("apply(2, &triple) = ", apply(2, &triple));
    print("PID (kernel32.dll) = ", win32_pid());
    return 0;
}
`
  },
  {
    id: "10-inline-asm",
    title: "10. Встроенный x86-64 asm { ... }",
    summary: "Прямые вставки машинных инструкций x86-64 внутри кода с обращением к переменным [local] и функциям [fn] (работает в нативном режиме Run / Build).",
    code: `// Урок 10: Встроенный x86-64 ассемблер
func mul_add_asm(a: int, b: int, c: int) -> int {
    var out: int = 0;
    asm {
        mov rax, [a]
        imul rax, [b]
        add rax, [c]
        mov [out], rax
    }
    return out;
}

func main() -> int {
    let res: int = mul_add_asm(6, 7, 8);
    print("6 * 7 + 8 через x86-64 asm = ", res);
    return 0;
}
`
  }
];
