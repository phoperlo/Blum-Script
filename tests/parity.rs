//! Integration parity and toolchain gate tests for BlumScript.
//!
//! Guards the self-hosting gate from `ROADMAP.md`: every language feature must
//! produce identical output in `run` (IR interpreter), `run --no-ir` (legacy
//! native backend), and a compiled native executable, while object/shared
//! outputs and negative diagnostics must stay intact.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn blumsc() -> &'static str {
    env!("CARGO_BIN_EXE_blumsc")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

struct TempPath(PathBuf);

impl TempPath {
    fn new(prefix: &str, ext: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let name = if ext.is_empty() {
            format!("blumsc_{}_{}_{}", prefix, std::process::id(), id)
        } else {
            format!("blumsc_{}_{}_{}.{}", prefix, std::process::id(), id, ext)
        };
        TempPath(std::env::temp_dir().join(name.replace(['/', '\\'], "_")))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn run_cmd(bin: &Path, args: &[&str]) -> Output {
    Command::new(bin)
        .current_dir(repo_root())
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("failed to execute '{}': {}", bin.display(), e))
}

fn assert_ok(out: &Output, ctx: &str) -> String {
    assert!(
        out.status.success(),
        "{} failed (code {:?}):\nstdout:\n{}\nstderr:\n{}",
        ctx,
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn assert_three_way_parity(source: &Path, program_args: &[&str]) {
    let src_str = source.to_str().expect("utf8 path");
    let mut run_args = vec!["run", src_str];
    let mut noir_args = vec!["run", src_str, "--no-ir"];
    if !program_args.is_empty() {
        run_args.push("--");
        run_args.extend_from_slice(program_args);
        noir_args.push("--");
        noir_args.extend_from_slice(program_args);
    }

    let bin_path = TempPath::new("parity", if cfg!(windows) { "exe" } else { "elf" });
    let bin_str = bin_path.path().to_str().expect("utf8 path");

    let out_ir = assert_ok(&run_cmd(Path::new(blumsc()), &run_args), "run");
    let out_noir = assert_ok(&run_cmd(Path::new(blumsc()), &noir_args), "run --no-ir");
    assert_ok(
        &run_cmd(Path::new(blumsc()), &["build", src_str, bin_str]),
        "build",
    );
    let out_bin = assert_ok(&run_cmd(bin_path.path(), program_args), "native binary");

    assert_eq!(out_ir, out_noir, "IR vs --no-ir mismatch for {}", src_str);
    assert_eq!(out_ir, out_bin, "IR vs native binary mismatch for {}", src_str);
}

#[test]
fn examples_parity() {
    let examples = [
        "hello",
        "elseif",
        "features",
        "floats",
        "lowlevel",
        "structs_by_value",
        "varargs",
        "asm",
        "imports",
        "modern",
    ];
    for name in examples {
        let p = repo_root().join("examples").join(format!("{}.blm", name));
        assert_three_way_parity(&p, &[]);
    }
}

#[test]
fn block6_regressions_parity() {
    let src = TempPath::new("reg", "blm");
    fs::write(
        src.path(),
        r#"
struct Pair { a: int; b: int; }
struct Big { a: int; b: int; c: int; }

func mix7(a: int, b: float, c: int, d: float, e: int, f: float, g: int) -> float {
    return to_float(a + c + e + g) + b + d + f;
}

func make_big(x: int) -> Big {
    return Big { a: x, b: x * 2, c: x * 3 };
}

func main() -> int {
    print("mix7=", mix7(1, 0.5, 2, 1.5, 3, 2.5, 4));
    let b: Big = make_big(7);
    print("big=", b.a, b.b, b.c);

    var acc: int = 0;
    for (var i: int = 0; i < 6; i++) {
        for (var j: int = 0; j < 6; j++) {
            if (j == 2) { continue; }
            if (j == 4) { break; }
            acc += i * 10 + j;
        }
    }
    print("acc=", acc);

    var neg: int = -19;
    print("div=", neg / 4, "mod=", neg % 4, "shl=", 3 << 4, "shr=", -32 >> 2);
    return 0;
}
"#,
    )
    .unwrap();
    assert_three_way_parity(src.path(), &[]);
}

#[test]
fn argc_argv_and_file_io_parity() {
    let data_file = TempPath::new("io", "txt");
    let data_path = data_file.path().to_str().unwrap().replace('\\', "/");
    let src = TempPath::new("cli_io", "blm");
    let program = format!(
        r#"
func main() -> int {{
    print("argc=", argc());
    for (var i: int = 1; i < argc(); i++) {{
        print("arg=", argv(i));
    }}
    let h: *void = open("{p}", 1);
    let msg: string = "self-host-ok";
    let w: int = write(h, msg, len(msg));
    close(h);

    let h2: *void = open("{p}", 0);
    let sz: int = file_size(h2);
    let buf: *byte = cast<*byte>(malloc(32));
    let r: int = read(h2, buf, 31);
    buf[r] = 0;
    close(h2);
    print("w=", w, "sz=", sz, "data=", cast<string>(buf));
    free(buf);
    return 0;
}}
"#,
        p = data_path
    );
    fs::write(src.path(), program).unwrap();
    assert_three_way_parity(src.path(), &["alpha", "beta"]);
}

#[test]
fn negative_diagnostics_include_file_and_line() {
    let cases = [
        (
            "func main() -> int {\n    let x: int = 1;\n    x = 2;\n    return x;\n}\n",
            "immutable binding",
        ),
        (
            "func f(x: int) -> int {\n    return va_int(0);\n}\nfunc main() -> int { return f(1); }\n",
            "variadic",
        ),
        (
            "func f(a: int, b: int) -> int { return a + b; }\nfunc main() -> int { return f(1); }\n",
            "expects 2 argument(s)",
        ),
        (
            "func helper() -> int { return 1; }\n",
            "no `main` function found",
        ),
        (
            "func main() -> int { return file_size(\"file.txt\"); }\n",
            "file_size() expects a file handle",
        ),
    ];

    for (idx, (code, needle)) in cases.iter().enumerate() {
        let src = TempPath::new(&format!("neg{}", idx), "blm");
        fs::write(src.path(), code).unwrap();
        let out = run_cmd(Path::new(blumsc()), &["check", src.path().to_str().unwrap()]);
        assert!(
            !out.status.success(),
            "expected failure for negative case {}",
            idx
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(needle),
            "case {} stderr missing '{}':\n{}",
            idx,
            needle,
            stderr
        );
        let out_noir = run_cmd(
            Path::new(blumsc()),
            &["check", "--no-ir", src.path().to_str().unwrap()],
        );
        assert!(
            !out_noir.status.success(),
            "expected --no-ir failure for negative case {}",
            idx
        );
    }
}

#[test]
fn builds_shared_libraries_and_objects() {
    let lib = repo_root().join("examples").join("lib.blm");
    let lib_str = lib.to_str().unwrap();

    assert_ok(&run_cmd(Path::new(blumsc()), &["check", lib_str, "--lib"]), "check --lib");
    let run_lib = run_cmd(Path::new(blumsc()), &["run", lib_str]);
    assert!(!run_lib.status.success(), "running a library without main must fail");

    let dll = TempPath::new("lib", "dll");
    let so = TempPath::new("lib", "so");
    assert_ok(
        &run_cmd(Path::new(blumsc()), &["build", lib_str, dll.path().to_str().unwrap()]),
        "build dll",
    );
    assert_ok(
        &run_cmd(Path::new(blumsc()), &["build", lib_str, so.path().to_str().unwrap()]),
        "build so",
    );
    assert!(fs::read(dll.path()).unwrap().starts_with(b"MZ"));
    assert!(fs::read(so.path()).unwrap().starts_with(b"\x7fELF"));

    let hello = repo_root().join("examples").join("hello.blm");
    let hello_str = hello.to_str().unwrap();
    let obj = TempPath::new("hello", "obj");
    let elfobj = TempPath::new("hello", "o");
    assert_ok(
        &run_cmd(Path::new(blumsc()), &["build", hello_str, obj.path().to_str().unwrap()]),
        "build obj",
    );
    assert_ok(
        &run_cmd(Path::new(blumsc()), &["build", hello_str, elfobj.path().to_str().unwrap()]),
        "build elfobj",
    );
    assert!(fs::read(elfobj.path()).unwrap().starts_with(b"\x7fELF"));
}

#[cfg(windows)]
fn verify_lib_dll(dll: &Path) {
    use std::ffi::CString;

    #[repr(C)]
    struct Pair {
        a: i64,
        b: i64,
    }

    extern "system" {
        fn LoadLibraryA(lpLibFileName: *const u8) -> *mut std::ffi::c_void;
        fn GetProcAddress(hModule: *mut std::ffi::c_void, lpProcName: *const i8) -> *const std::ffi::c_void;
        fn FreeLibrary(hLibModule: *mut std::ffi::c_void) -> i32;
    }

    let c_path = CString::new(dll.to_str().unwrap()).unwrap();
    unsafe {
        let h = LoadLibraryA(c_path.as_ptr() as *const u8);
        assert!(!h.is_null(), "LoadLibraryA failed");

        let p_add = GetProcAddress(h, c"add".as_ptr());
        let p_mul = GetProcAddress(h, c"mul".as_ptr());
        let p_cnt = GetProcAddress(h, c"call_count".as_ptr());
        let p_calls = GetProcAddress(h, c"calls".as_ptr());
        let p_pair_sum = GetProcAddress(h, c"pair_sum".as_ptr());
        let p_scale = GetProcAddress(h, c"scale".as_ptr());
        assert!(
            !p_add.is_null()
                && !p_mul.is_null()
                && !p_cnt.is_null()
                && !p_calls.is_null()
                && !p_pair_sum.is_null()
                && !p_scale.is_null()
        );

        let add: extern "win64" fn(i64, i64) -> i64 = std::mem::transmute(p_add);
        let mul: extern "win64" fn(i64, i64) -> i64 = std::mem::transmute(p_mul);
        let call_count: extern "win64" fn() -> i64 = std::mem::transmute(p_cnt);
        let pair_sum: extern "win64" fn(*const Pair) -> i64 = std::mem::transmute(p_pair_sum);
        let scale: extern "win64" fn(*mut f64, f64) = std::mem::transmute(p_scale);

        assert_eq!(add(2, 3), 5);
        assert_eq!(mul(4, 5), 20);
        assert_eq!(call_count(), 2);
        assert_eq!(*(p_calls as *const i64), 2);
        let pair = Pair { a: 17, b: 25 };
        assert_eq!(pair_sum(&pair), 42);
        let mut v: f64 = 2.5;
        scale(&mut v, 4.0);
        assert!((v - 10.0).abs() < 1e-12);

        FreeLibrary(h);
    }
}

#[cfg(windows)]
#[test]
fn windows_dll_loads_and_exports_functions_and_globals() {
    let lib = repo_root().join("examples").join("lib.blm");
    let dll = TempPath::new("load_test", "dll");
    assert_ok(
        &run_cmd(
            Path::new(blumsc()),
            &["build", lib.to_str().unwrap(), dll.path().to_str().unwrap()],
        ),
        "build load_test.dll",
    );
    verify_lib_dll(dll.path());
}

#[test]
fn selfhost_primitives_parity() {
    let helper = TempPath::new("sh_helper", "blm");
    let main_src = TempPath::new("sh_main", "blm");
    let bin_out = TempPath::new("sh_bin", "bin");
    let helper_name = helper
        .path()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let bin_path = bin_out.path().to_str().unwrap().replace('\\', "/");

    fs::write(
        helper.path(),
        r#"
struct ByteBuf {
    data: *byte;
    len: int;
    cap: int;
}

func buf_new(cap: int) -> ByteBuf {
    return ByteBuf { data: cast<*byte>(malloc(cap)), len: 0, cap: cap };
}

func buf_push(b: *ByteBuf, v: byte) {
    if (b->len >= b->cap) {
        let ncap: int = b->cap * 2;
        let ndata: *byte = cast<*byte>(malloc(ncap));
        memcpy(ndata, b->data, b->len);
        free(b->data);
        b->data = ndata;
        b->cap = ncap;
    }
    *(b->data + b->len) = v;
    b->len++;
}

func buf_free(b: *ByteBuf) {
    free(b->data);
}
"#,
    )
    .unwrap();

    fs::write(
        main_src.path(),
        format!(
            r#"
import "{helper}";

enum NodeKind {{ NK_NUM = 1, NK_ADD = 2, NK_MUL = 3 }}

struct AstNode {{
    kind: int;
    val: int;
    left: *AstNode;
    right: *AstNode;
}}

struct Arena {{
    mem: *byte;
    used: int;
}}

func arena_new(sz: int) -> Arena {{
    return Arena {{ mem: cast<*byte>(malloc(sz)), used: 0 }};
}}

func arena_alloc_node(a: *Arena) -> *AstNode {{
    let p: *AstNode = cast<*AstNode>(a->mem + a->used);
    a->used += sizeof(AstNode);
    return p;
}}

func mk_num(a: *Arena, v: int) -> *AstNode {{
    let n: *AstNode = arena_alloc_node(a);
    n->kind = NK_NUM;
    n->val = v;
    n->left = null;
    n->right = null;
    return n;
}}

func mk_bin(a: *Arena, kind: int, l: *AstNode, r: *AstNode) -> *AstNode {{
    let n: *AstNode = arena_alloc_node(a);
    n->kind = kind;
    n->val = 0;
    n->left = l;
    n->right = r;
    return n;
}}

func eval_node(n: *AstNode) -> int {{
    switch (n->kind) {{
        case NK_NUM:
            return n->val;
        case NK_ADD:
            return eval_node(n->left) + eval_node(n->right);
        case NK_MUL:
            return eval_node(n->left) * eval_node(n->right);
        default:
            return -1;
    }}
}}

// Mutual recursion (forward call before definition)
func ping(n: int) -> int {{
    if (n <= 0) {{ return 0; }}
    return 1 + pong(n - 1);
}}

func pong(n: int) -> int {{
    if (n <= 0) {{ return 0; }}
    return 2 + ping(n - 1);
}}

func main() -> int {{
    var arena: Arena = arena_new(4096);
    // (2 + 3) * (4 + 5) = 45
    let tree: *AstNode = mk_bin(
        &arena,
        NK_MUL,
        mk_bin(&arena, NK_ADD, mk_num(&arena, 2), mk_num(&arena, 3)),
        mk_bin(&arena, NK_ADD, mk_num(&arena, 4), mk_num(&arena, 5))
    );
    print("ast=", eval_node(tree), "ping=", ping(4));

    var buf: ByteBuf = buf_new(4);
    buf_push(&buf, 0x4D);
    buf_push(&buf, 0x5A);
    buf_push(&buf, 0x00);
    buf_push(&buf, 0xFF);
    buf_push(&buf, 0x2A);
    buf_push(&buf, 0x00);

    let h: *void = open("{bin_path}", 1);
    let written: int = write(h, buf.data, buf.len);
    close(h);

    let h2: *void = open("{bin_path}", 0);
    let fsz: int = file_size(h2);
    let rbuf: *byte = cast<*byte>(malloc(16));
    let rd: int = read(h2, rbuf, 16);
    close(h2);

    print("bin=", written, fsz, rd, memcmp(buf.data, rbuf, buf.len), rbuf[0], rbuf[2], rbuf[4]);

    free(rbuf);
    buf_free(&buf);
    free(arena.mem);
    return 0;
}}
"#,
            helper = helper_name,
            bin_path = bin_path
        ),
    )
    .unwrap();

    assert_three_way_parity(main_src.path(), &[]);
}

#[cfg(windows)]
#[test]
fn selfhost_bootstrap_fixpoint() {
    let sh_main = repo_root().join("selfhost").join("main.blm");
    let sh_str = sh_main.to_str().unwrap();

    let s1 = TempPath::new("sh_stage1", "exe");
    let s2 = TempPath::new("sh_stage2", "exe");
    let s3 = TempPath::new("sh_stage3", "exe");

    assert_ok(
        &run_cmd(Path::new(blumsc()), &["build", sh_str, s1.path().to_str().unwrap()]),
        "rust builds stage1",
    );
    assert_ok(
        &run_cmd(s1.path(), &["build", sh_str, s2.path().to_str().unwrap()]),
        "stage1 builds stage2",
    );
    assert_ok(
        &run_cmd(s2.path(), &["build", sh_str, s3.path().to_str().unwrap()]),
        "stage2 builds stage3",
    );

    let b2 = fs::read(s2.path()).unwrap();
    let b3 = fs::read(s3.path()).unwrap();
    assert_eq!(b2, b3, "stage2 and stage3 binaries must be byte-for-byte identical");

    // Verify stage2 compiles and matches Rust output on all runnable examples
    for name in [
        "hello",
        "elseif",
        "features",
        "floats",
        "lowlevel",
        "structs_by_value",
        "modern",
        "asm",
        "imports",
        "varargs",
    ] {
        let ex = repo_root().join("examples").join(format!("{}.blm", name));
        let ex_str = ex.to_str().unwrap();
        let out_bin = TempPath::new(&format!("sh_ex_{}", name), "exe");
        assert_ok(
            &run_cmd(s2.path(), &["build", ex_str, out_bin.path().to_str().unwrap()]),
            &format!("stage2 build {}", name),
        );
        let self_out = assert_ok(&run_cmd(out_bin.path(), &[]), &format!("stage2 run built {}", name));
        let rust_out = assert_ok(&run_cmd(Path::new(blumsc()), &["run", ex_str]), "rust run");
        assert_eq!(self_out, rust_out, "stage2 build parity mismatch for {}", name);
        if name != "asm" && name != "imports" && name != "varargs" {
            let interp_out = assert_ok(
                &run_cmd(s2.path(), &["run", ex_str]),
                &format!("stage2 interp run {}", name),
            );
            assert_eq!(interp_out, rust_out, "stage2 interp parity mismatch for {}", name);
        }
    }

    // Also verify stage2 compiles variadic functions (`va_int` / `va_float`)
    let va_src = TempPath::new("sh_va", "blm");
    let va_bin = TempPath::new("sh_va", "exe");
    fs::write(
        va_src.path(),
        r#"
func sum_mixed(n: int, ...) -> float {
    var acc: float = 0.0;
    for (var i: int = 1; i <= n; i++) {
        if ((i % 2) == 1) {
            acc = acc + to_float(va_int(i));
        } else {
            acc = acc + va_float(i);
        }
    }
    return acc;
}
func main() -> int {
    print("va=", sum_mixed(4, 10, 2.5, 20, 3.25));
    return 0;
}
"#,
    )
    .unwrap();
    assert_ok(
        &run_cmd(
            s2.path(),
            &["build", va_src.path().to_str().unwrap(), va_bin.path().to_str().unwrap()],
        ),
        "stage2 build varargs",
    );
    let self_va = assert_ok(&run_cmd(va_bin.path(), &[]), "stage2 run varargs");
    let rust_va = assert_ok(
        &run_cmd(Path::new(blumsc()), &["run", va_src.path().to_str().unwrap()]),
        "rust run varargs",
    );
    assert_eq!(self_va, rust_va);
    let interp_va = assert_ok(
        &run_cmd(s2.path(), &["run", va_src.path().to_str().unwrap()]),
        "stage2 interp varargs",
    );
    assert_eq!(interp_va, rust_va);

    // Verify stage2 supports all target formats (.dll, .obj, .elf, .so, .o)
    let lib = repo_root().join("examples").join("lib.blm");
    let lib_str = lib.to_str().unwrap();
    let hello = repo_root().join("examples").join("hello.blm");
    let hello_str = hello.to_str().unwrap();

    assert_ok(&run_cmd(s2.path(), &["check", lib_str, "--lib"]), "stage2 check --lib");

    let sh_dll = TempPath::new("sh_lib", "dll");
    let sh_obj = TempPath::new("sh_hello", "obj");
    let sh_elf = TempPath::new("sh_hello", "elf");
    let sh_so = TempPath::new("sh_lib", "so");
    let sh_o = TempPath::new("sh_hello", "o");

    assert_ok(&run_cmd(s2.path(), &["build", lib_str, "-o", sh_dll.path().to_str().unwrap()]), "stage2 build dll");
    assert_ok(&run_cmd(s2.path(), &["build", hello_str, "-o", sh_obj.path().to_str().unwrap()]), "stage2 build obj");
    assert_ok(&run_cmd(s2.path(), &["build", hello_str, "--format", "elf", "-o", sh_elf.path().to_str().unwrap()]), "stage2 build elf");
    assert_ok(&run_cmd(s2.path(), &["build", lib_str, "-o", sh_so.path().to_str().unwrap()]), "stage2 build so");
    assert_ok(&run_cmd(s2.path(), &["build", hello_str, "-o", sh_o.path().to_str().unwrap()]), "stage2 build elfobj");

    verify_lib_dll(sh_dll.path());

    let b_obj = fs::read(sh_obj.path()).unwrap();
    assert_eq!(&b_obj[0..2], &[0x64, 0x86]); // IMAGE_FILE_MACHINE_AMD64

    let b_elf = fs::read(sh_elf.path()).unwrap();
    assert!(b_elf.starts_with(b"\x7fELF") && b_elf[16] == 2); // ET_EXEC

    let b_so = fs::read(sh_so.path()).unwrap();
    assert!(b_so.starts_with(b"\x7fELF") && b_so[16] == 3); // ET_DYN

    let b_o = fs::read(sh_o.path()).unwrap();
    assert!(b_o.starts_with(b"\x7fELF") && b_o[16] == 1); // ET_REL

    // Verify stage2 --no-ir, hex, --emit-ir, --version, and -- args
    let noir_bin = TempPath::new("sh_hello_noir", "exe");
    assert_ok(
        &run_cmd(s2.path(), &["build", hello_str, "--no-ir", "-o", noir_bin.path().to_str().unwrap()]),
        "stage2 build --no-ir",
    );
    let noir_out = assert_ok(&run_cmd(noir_bin.path(), &[]), "stage2 run --no-ir");
    let ref_hello = assert_ok(&run_cmd(Path::new(blumsc()), &["run", hello_str]), "rust run hello");
    assert_eq!(noir_out, ref_hello);

    let hex_out = assert_ok(&run_cmd(s2.path(), &["hex", hello_str]), "stage2 hex");
    assert!(hex_out.contains("; .text") && hex_out.contains("00000000  "));

    let ir_out = assert_ok(&run_cmd(s2.path(), &["check", hello_str, "--emit-ir"]), "stage2 --emit-ir");
    assert!(ir_out.contains("func fib") && ir_out.contains("func main"));

    let ver_out = assert_ok(&run_cmd(s2.path(), &["--version"]), "stage2 --version");
    assert!(ver_out.contains("blumsc 1.1.0"));

    // QA regression checks on both stage0 (Rust) and stage2 (self-hosted):
    // 1) BUG-01: inline asm `add/sub/cmp reg, [global]` & `[local]` direction bit
    // 2) BUG-02 + EX_ASSIGN: `v->data[i] = val` and chained `a = b = val`
    let qa_src = TempPath::new("sh_qa_reg", "blm");
    let qa_bin_s0 = TempPath::new("sh_qa_s0", "exe");
    let qa_bin_s2 = TempPath::new("sh_qa_s2", "exe");
    fs::write(
        qa_src.path(),
        r#"
var g_asm_val: int = 10;
struct QaVec { data: *int; }

func cb_add1(x: int) -> int { return x + 1; }
func apply_fn(fp: int, x: int) -> int {
    var r: int = 0;
    asm {
        mov rcx, [x]
        mov rax, [fp]
        call rax
        mov [r], rax
    }
    return r;
}

func main() -> int {
    var loc: int = 5;
    var res: int = 0;
    asm {
        mov rax, 31
        add rax, [g_asm_val]
        sub rax, [loc]
        mov [res], rax
    }
    var fp: int = 0;
    asm {
        lea rax, [cb_add1]
        mov [fp], rax
    }
    let cb_out: int = apply_fn(fp, 41);
    var v: *QaVec = cast<*QaVec>(malloc(sizeof(QaVec)));
    v->data = cast<*int>(malloc(16));
    v->data[0] = 42;
    var a: int = 0;
    var b: int = 0;
    a = b = 7;
    print(res, " ", g_asm_val, " ", v->data[0], " ", a, " ", b, " ", cb_out);
    free(v->data);
    free(v);
    return 0;
}
"#,
    )
    .unwrap();
    assert_ok(
        &run_cmd(
            Path::new(blumsc()),
            &["build", qa_src.path().to_str().unwrap(), qa_bin_s0.path().to_str().unwrap()],
        ),
        "stage0 build qa regression",
    );
    assert_ok(
        &run_cmd(
            s2.path(),
            &["build", qa_src.path().to_str().unwrap(), qa_bin_s2.path().to_str().unwrap()],
        ),
        "stage2 build qa regression",
    );
    let qa_out_s0 = assert_ok(&run_cmd(qa_bin_s0.path(), &[]), "run qa_s0");
    let qa_out_s2 = assert_ok(&run_cmd(qa_bin_s2.path(), &[]), "run qa_s2");
    assert_eq!(qa_out_s0.trim(), "36 10 42 7 7 42");
    assert_eq!(qa_out_s2, qa_out_s0);

    // 3) BUG-03: stage2 rejects string passed to file_size()
    let bad_fsz = TempPath::new("sh_bad_fsz", "blm");
    fs::write(bad_fsz.path(), "func main() -> int { return file_size(\"nope.txt\"); }\n").unwrap();
    let bad_res = run_cmd(s2.path(), &["check", bad_fsz.path().to_str().unwrap()]);
    assert!(!bad_res.status.success(), "stage2 must reject string in file_size()");

    // 4) RUNTIME-01: read(0, ...) / write(1, ...) via piped stdin/stdout
    let io0_src = TempPath::new("sh_stdin", "blm");
    let io0_s0 = TempPath::new("sh_stdin_s0", "exe");
    let io0_s2 = TempPath::new("sh_stdin_s2", "exe");
    fs::write(
        io0_src.path(),
        r#"
func main() -> int {
    var buf: *byte = cast<*byte>(malloc(32));
    let n: int = read(0, buf, 16);
    write(1, buf, n);
    free(buf);
    return 0;
}
"#,
    )
    .unwrap();
    assert_ok(
        &run_cmd(
            Path::new(blumsc()),
            &["build", io0_src.path().to_str().unwrap(), io0_s0.path().to_str().unwrap()],
        ),
        "stage0 build stdin",
    );
    assert_ok(
        &run_cmd(
            s2.path(),
            &["build", io0_src.path().to_str().unwrap(), io0_s2.path().to_str().unwrap()],
        ),
        "stage2 build stdin",
    );
    for exe in [io0_s0.path(), io0_s2.path()] {
        use std::io::Write;
        let mut child = Command::new(exe)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn stdin test");
        child.stdin.as_mut().unwrap().write_all(b"ping").unwrap();
        drop(child.stdin.take());
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "stdin exe failed");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ping");
    }

    // 5) New stdlib & language features on stage2 (native IR, --no-ir, and stage2 `run` interp)
    let ext_bin = TempPath::new("sh_ext_child", "exe");
    let ext_child_src = TempPath::new("sh_ext_child_src", "blm");
    fs::write(
        ext_child_src.path(),
        "func main() -> int { exit(37); return 0; }\n",
    )
    .unwrap();
    assert_ok(
        &run_cmd(
            s2.path(),
            &[
                "build",
                ext_child_src.path().to_str().unwrap(),
                "-o",
                ext_bin.path().to_str().unwrap(),
            ],
        ),
        "stage2 build child exit exe",
    );

    let f_in = TempPath::new("sh_ext_in", "bin");
    let f_out = TempPath::new("sh_ext_out", "bin");
    fs::write(f_in.path(), b"AB\x00CD!").unwrap();

    let ext_src = TempPath::new("sh_ext_feat", "blm");
    fs::write(
        ext_src.path(),
        r#"
func defer_ret(log: *int) -> int {
    var x: int = 10;
    defer *log = *log * 10 + 1;
    defer *log = *log * 10 + 2;
    {
        defer *log = *log * 10 + 3;
        if (x == 10) {
            defer *log = *log * 10 + 4;
            return x + 5;
        }
        defer *log = *log * 10 + 9;
    }
    return 0;
}

func defer_loops() -> int {
    var sum: int = 0;
    for (var i: int = 0; i < 4; i++) {
        defer sum = sum + 1;
        if (i == 1) {
            defer sum = sum + 10;
            continue;
        }
        if (i == 2) {
            defer sum = sum + 100;
            break;
        }
        sum = sum + 1000;
    }
    var sw: int = 0;
    switch (2) {
        case 2:
            defer sw = sw + 7;
            break;
        default:
            sw = 99;
            break;
    }
    return sum * 100 + sw;
}

func main() -> int {
    let in_p: string = argv(1);
    let out_p: string = argv(2);
    let child_p: string = argv(3);

    var n: int = 0;
    let raw: *byte = read_bytes(in_p, &n);
    var ok_rw: bool = false;
    if (raw != null && n == 6 && raw[2] == 0 && raw[5] == 33) {
        ok_rw = write_bytes(out_p, raw, n);
    }
    free(raw);
    let txt: string = read_file(in_p);
    let ex1: bool = file_exists(out_p);
    let del_ok: bool = delete_file(out_p);
    let ex2: bool = file_exists(out_p);

    var s: string = "hi";
    s += " ";
    let full: string = s + "blum";
    let sub: string = substr(full, 3, 4);
    let pos: int = str_find(full, "lu");

    var log: int = 0;
    let rval: int = defer_ret(&log);
    let lval: int = defer_loops();

    let ec1: int = exec(child_p);
    let h: int = spawn(child_p);
    let ec2: int = wait(h);
    let t0: int = ticks_ms();
    sleep_ms(5);
    let t1: int = ticks_ms();
    let ev: string = getenv("SYSTEMROOT");
    let ep: string = exe_path();
    let has_env: bool = len(ev) > 0;
    let has_exe: bool = len(ep) > 0;
    free(cast<*byte>(ev));
    free(cast<*byte>(ep));

    print(ok_rw, ":", n, ":", txt, ":", ex1, ":", del_ok, ":", ex2, "|");
    print(full, ":", sub, ":", pos, "|");
    print(rval, ":", log, ":", lval, "|");
    print(ec1, ":", ec2, ":", t1 >= t0, ":", has_env, ":", has_exe);
    return 0;
}
"#,
    )
    .unwrap();

    let ext_args = [
        f_in.path().to_str().unwrap(),
        f_out.path().to_str().unwrap(),
        ext_bin.path().to_str().unwrap(),
    ];
    let ext_s0_bin = TempPath::new("sh_ext_s0", "exe");
    let ext_s2_bin = TempPath::new("sh_ext_s2", "exe");
    let ext_s2_noir = TempPath::new("sh_ext_s2_noir", "exe");
    assert_ok(
        &run_cmd(
            Path::new(blumsc()),
            &["build", ext_src.path().to_str().unwrap(), "-o", ext_s0_bin.path().to_str().unwrap()],
        ),
        "stage0 build ext features",
    );
    assert_ok(
        &run_cmd(
            s2.path(),
            &["build", ext_src.path().to_str().unwrap(), "-o", ext_s2_bin.path().to_str().unwrap()],
        ),
        "stage2 build ext features",
    );
    assert_ok(
        &run_cmd(
            s2.path(),
            &[
                "build",
                ext_src.path().to_str().unwrap(),
                "--no-ir",
                "-o",
                ext_s2_noir.path().to_str().unwrap(),
            ],
        ),
        "stage2 build ext features --no-ir",
    );

    let o_s0 = assert_ok(&run_cmd(ext_s0_bin.path(), &ext_args), "run ext s0");
    assert_eq!(
        o_s0,
        "true:6:AB:true:true:false|\nhi blum:blum:4|\n15:4321:111307|\n37:37:true:true:true\n"
    );
    let _ = fs::remove_file(f_out.path());
    let o_s2 = assert_ok(&run_cmd(ext_s2_bin.path(), &ext_args), "run ext s2");
    assert_eq!(o_s2, o_s0);
    let _ = fs::remove_file(f_out.path());
    let o_s2_noir = assert_ok(&run_cmd(ext_s2_noir.path(), &ext_args), "run ext s2 --no-ir");
    assert_eq!(o_s2_noir, o_s0);
    let _ = fs::remove_file(f_out.path());
    let o_s2_interp = assert_ok(
        &run_cmd(
            s2.path(),
            &[
                "run",
                ext_src.path().to_str().unwrap(),
                "--",
                ext_args[0],
                ext_args[1],
                ext_args[2],
            ],
        ),
        "stage2 interp ext features",
    );
    assert_eq!(o_s2_interp, o_s0);

    // Negative check: `return` inside `defer` rejected cleanly
    let bad_def = TempPath::new("sh_bad_defer", "blm");
    fs::write(bad_def.path(), "func main() -> int { defer return 1; return 0; }\n").unwrap();
    let bad_def_s0 = run_cmd(Path::new(blumsc()), &["check", bad_def.path().to_str().unwrap()]);
    assert!(!bad_def_s0.status.success(), "stage0 must reject return inside defer");
    let bad_def_s2 = run_cmd(s2.path(), &["check", bad_def.path().to_str().unwrap()]);
    assert!(!bad_def_s2.status.success(), "stage2 must reject return inside defer");

    // 6) Verify stage2 `run --no-ir` and `run` on inline `asm {}` work directly without Rust
    let s2_run_noir = assert_ok(
        &run_cmd(s2.path(), &["run", hello_str, "--no-ir"]),
        "stage2 run --no-ir hello",
    );
    assert_eq!(s2_run_noir, ref_hello);
    let asm_ex = repo_root().join("examples").join("asm.blm");
    let s2_run_asm = assert_ok(
        &run_cmd(s2.path(), &["run", asm_ex.to_str().unwrap()]),
        "stage2 run asm.blm",
    );
    let s0_run_asm = assert_ok(
        &run_cmd(Path::new(blumsc()), &["run", asm_ex.to_str().unwrap()]),
        "stage0 run asm.blm",
    );
    assert_eq!(s2_run_asm, s0_run_asm);

    let s2_noup = assert_ok(
        &run_cmd(s2.path(), &["check", hello_str, "--no-update"]),
        "stage2 check --no-update",
    );
    assert!(s2_noup.contains("ok:"));
}

#[test]
fn parity_files_strings_defer_and_subprocesses() {
    let child_src = TempPath::new("p_child_src", "blm");
    let child_bin = TempPath::new("p_child", if cfg!(windows) { "exe" } else { "elf" });
    fs::write(child_src.path(), "func main() -> int { exit(23); return 0; }\n").unwrap();
    assert_ok(
        &run_cmd(
            Path::new(blumsc()),
            &["build", child_src.path().to_str().unwrap(), "-o", child_bin.path().to_str().unwrap()],
        ),
        "build child helper",
    );

    let bin_in = TempPath::new("p_bin_in", "dat");
    let bin_out = TempPath::new("p_bin_out", "dat");
    fs::write(bin_in.path(), b"\x01\x00\x02hello").unwrap();

    let src = TempPath::new("p_feat", "blm");
    fs::write(
        src.path(),
        r#"
struct Pair { a: int; b: int; c: int; }

func make_pair(out_flag: *int) -> Pair {
    var p: Pair = Pair { a: 7, b: 8, c: 9 };
    defer {
        p.a = 99;
        *out_flag = 1;
    }
    return p;
}

func main() -> int {
    let in_p: string = argv(1);
    let out_p: string = argv(2);
    let ch_p: string = argv(3);

    var sz: int = 0;
    let bytes: *byte = read_bytes(in_p, &sz);
    let w_ok: bool = write_bytes(out_p, bytes, sz);
    free(bytes);
    let exists_before: bool = file_exists(out_p);
    let del_ok: bool = delete_file(out_p);
    let exists_after: bool = file_exists(out_p);

    var flag: int = 0;
    let p: Pair = make_pair(&flag);

    var s: string = "bl";
    s += "um";
    let t: string = s + "_v1";
    let sub: string = substr(t, 2, 2);
    let idx: int = str_find(t, "_v");

    let e1: int = exec(ch_p);
    let pid: int = spawn(ch_p);
    let e2: int = wait(pid);
    let ev: string = getenv("SYSTEMROOT");
    let ep: string = exe_path();
    let ok_ev: bool = len(ev) > 0;
    let ok_ep: bool = len(ep) > 0;
    free(cast<*byte>(ev));
    free(cast<*byte>(ep));

    print(sz, ":", w_ok, ":", exists_before, ":", del_ok, ":", exists_after, "|");
    print(p.a, ":", p.b, ":", p.c, ":", flag, "|");
    print(t, ":", sub, ":", idx, "|", e1, ":", e2, "|", ok_ev, ":", ok_ep);
    return 0;
}
"#,
    )
    .unwrap();

    assert_three_way_parity(
        src.path(),
        &[
            bin_in.path().to_str().unwrap(),
            bin_out.path().to_str().unwrap(),
            child_bin.path().to_str().unwrap(),
        ],
    );
}
