//! BlumScript compiler CLI (`blumsc`).
//!
//! The compiler emits x86-64 machine code directly and links the executable
//! itself: no C backend, no assembler, no LLVM, no external linker.
//!
//! Two object formats share the same code generator: PE32+ (Windows) and ELF64
//! (Linux).  `run` executes the optimised IR in-process; `build` writes either
//! format, chosen by the output extension.

mod abi;
mod ast;
mod codeview;
mod coff;
mod dwarf;
mod elf;
mod elfobj;
mod imports;
mod inline_asm;
mod interp;
mod ir;
mod ircg;
mod irgen;
mod lexer;
mod native;
mod opt;
mod regalloc;
mod parser;
mod pe;
mod runtime;
mod types;
mod x64;

use std::env;
use std::path::{Path, PathBuf};
use std::process;

fn usage() {
    eprintln!(
        r#"BlumScript compiler (blumsc) {}

USAGE:
  blumsc run   <file.blm>          interpret the program, no output file
  blumsc build <file.blm> [out]    compile to `out` (format by extension)
  blumsc check <file.blm>
  blumsc tokens <file.blm>
  blumsc ast    <file.blm>
  blumsc hex    <file.blm>

OPTIONS:
  -o <path>        output file (build); format comes from the extension:
                   .exe -> PE32+ executable, .dll -> PE32+ DLL,
                   .obj -> COFF object, .elf -> ELF64 executable,
                   .so -> ELF64 shared object, .o -> ELF64 object
  --format <fmt>   force `exe`/`pe`, `dll`, `obj`/`coff`, `elf`, `so` or `elfobj`
  --lib, --shared  build/check a shared library (no `main` required)
  --emit-bytes     print the emitted machine code as hex
  --no-ir          run through the native backend instead of the interpreter
  --emit-ir        print the optimised IR of every function
  -h, --help       show this help
  -V, --version    show version

`run` executes the optimised IR directly and writes no files; programs with
`asm` blocks fall back to a temporary native image.  `build` emits machine code
and a PE32+ / COFF / ELF64 file itself, with no external compiler, assembler or
linker.  With no `--format` or recognised extension it builds for the host.
Shared libraries export every top-level function and global; on Linux the
exported symbols use the same BlumScript (Microsoft x64) calling convention."#,
        env!("CARGO_PKG_VERSION")
    );
}

fn parse_source(path: &Path) -> Result<Vec<ast::Stmt>, String> {
    let src = imports::expand_imports(path)
        .map_err(|e| format!("{}: {}", path.display(), e))?;
    let toks = lexer::lex_lines(&src)
        .map_err(|e| format!("{}: {}", path.display(), e))?;
    let mut p = parser::Parser::with_lines(toks.0, toks.1);
    p.parse_program()
        .map_err(|e| format!("{}:{}: {}", path.display(), p.current_line(), e))
}

fn compile(input: &Path, opts: native::Options) -> Result<native::Output, String> {
    let program = parse_source(input)?;
    native::compile_with(&program, opts)
        .map_err(|e| format!("{}:{}", input.display(), e))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    /// PE32+ executable (Windows).
    Exe,
    /// PE32+ shared library (Windows DLL).
    Dll,
    /// COFF object (Windows).
    Obj,
    /// ELF64 executable (Linux).
    Elf,
    /// ELF64 shared object (Linux).
    So,
    /// ELF64 relocatable object (Linux).
    ElfObj,
}

impl OutputFormat {
    fn native() -> OutputFormat {
        if cfg!(windows) {
            OutputFormat::Exe
        } else {
            OutputFormat::Elf
        }
    }

    fn is_object(self) -> bool {
        matches!(self, OutputFormat::Obj | OutputFormat::ElfObj)
    }

    fn is_shared(self) -> bool {
        matches!(self, OutputFormat::Dll | OutputFormat::So)
    }

    fn target(self) -> native::Target {
        match self {
            OutputFormat::Exe | OutputFormat::Dll | OutputFormat::Obj => native::Target::Windows,
            OutputFormat::Elf | OutputFormat::So | OutputFormat::ElfObj => native::Target::Linux,
        }
    }
}

/// `build` picks the artifact from the output extension, so the same command
/// works for executables and object files.  `.obj` means COFF and `.o` means
/// ELF; an unknown/absent extension builds for the host.
fn format_of(path: &Path) -> OutputFormat {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("exe") | Some("pe") | Some("pe32") => OutputFormat::Exe,
        Some("dll") => OutputFormat::Dll,
        Some("obj") | Some("coff") => OutputFormat::Obj,
        Some("o") | Some("elfobj") => OutputFormat::ElfObj,
        Some("elf") | Some("elf64") => OutputFormat::Elf,
        Some("so") | Some("dylib") => OutputFormat::So,
        _ => OutputFormat::native(),
    }
}

fn default_output(input: &Path, fmt: OutputFormat) -> PathBuf {
    let mut p = input.to_path_buf();
    match fmt {
        OutputFormat::Exe => {
            p.set_extension("exe");
        }
        OutputFormat::Dll => {
            p.set_extension("dll");
        }
        OutputFormat::Obj => {
            p.set_extension("obj");
        }
        OutputFormat::Elf => {
            p.set_extension("");
        }
        OutputFormat::So => {
            p.set_extension("so");
        }
        OutputFormat::ElfObj => {
            p.set_extension("o");
        }
    }
    p
}

/// Temporary image used when `run` has to fall back to the native backend.
fn temp_image(fmt: OutputFormat) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let ext = if fmt == OutputFormat::Exe { ".exe" } else { "" };
    std::env::temp_dir().join(format!("blumsc-run-{}-{}{}", process::id(), nanos, ext))
}

fn shared_exports(out: &native::Output) -> Vec<(String, u32)> {
    out.fns
        .iter()
        .filter(|(n, _)| n != "main" && !n.starts_with("__"))
        .cloned()
        .collect()
}

fn hexdump(bytes: &[u8]) {
    for (i, chunk) in bytes.chunks(16).enumerate() {
        let mut line = format!("{:08x}  ", i * 16);
        for b in chunk {
            line.push_str(&format!("{:02x} ", b));
        }
        for _ in chunk.len()..16 {
            line.push_str("   ");
        }
        line.push(' ');
        for b in chunk {
            let c = *b;
            line.push(if (0x20..0x7f).contains(&c) { c as char } else { '.' });
        }
        println!("{}", line);
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        usage();
        process::exit(1);
    }

    let cmd = args[1].as_str();
    match cmd {
        "-h" | "--help" | "help" => {
            usage();
            return;
        }
        "-V" | "--version" | "version" => {
            println!("blumsc {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        _ => {}
    }

    if args.len() < 3 {
        eprintln!("error: missing input file");
        usage();
        process::exit(1);
    }

    let input = PathBuf::from(&args[2]);
    if !input.exists() {
        eprintln!("error: file not found: {}", input.display());
        process::exit(1);
    }

    let mut output: Option<PathBuf> = None;
    let mut emit_bytes = cmd == "hex";
    let mut emit_obj = cmd == "obj";
    let mut format: Option<OutputFormat> = None;
    let mut opts = native::Options::default();
    let mut ir_flag: Option<bool> = None;
    let mut library = false;
    let mut program_args: Vec<String> = Vec::new();
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--" => {
                program_args.extend_from_slice(&args[i + 1..]);
                break;
            }
            "-o" => {
                if i + 1 >= args.len() {
                    eprintln!("error: -o requires a path");
                    process::exit(1);
                }
                output = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--format" => {
                if i + 1 >= args.len() {
                    eprintln!("error: --format requires a value (exe|pe|dll|obj|coff|elf|so|elfobj)");
                    process::exit(1);
                }
                format = Some(match args[i + 1].to_ascii_lowercase().as_str() {
                    "exe" | "pe" | "pe32" => OutputFormat::Exe,
                    "dll" => OutputFormat::Dll,
                    "obj" | "coff" => OutputFormat::Obj,
                    "elf" | "elf64" => OutputFormat::Elf,
                    "so" | "shared" => OutputFormat::So,
                    "elfobj" | "elf-o" | "o" => OutputFormat::ElfObj,
                    other => {
                        eprintln!(
                            "error: unknown format '{}' (exe|pe|dll|obj|coff|elf|so|elfobj)",
                            other
                        );
                        process::exit(1);
                    }
                });
                i += 2;
            }
            "--lib" | "--shared" => {
                library = true;
                i += 1;
            }
            "--emit-bytes" | "--emit-asm" => {
                emit_bytes = true;
                i += 1;
            }
            "--emit-obj" => {
                emit_obj = true;
                i += 1;
            }
            "--no-ir" => {
                ir_flag = Some(false);
                i += 1;
            }
            "--emit-ir" => {
                ir_flag = Some(true);
                opts.dump_ir = true;
                i += 1;
            }
            other if !other.starts_with('-') && output.is_none() => {
                // `blumsc build hello.blm hello.exe`
                output = Some(PathBuf::from(other));
                i += 1;
            }
            other => {
                eprintln!("error: unknown option '{}'", other);
                process::exit(1);
            }
        }
    }
    if let Some(v) = ir_flag {
        opts.use_ir = v;
    }

    match cmd {
        "tokens" => match imports::expand_imports(&input).and_then(|s| lexer::lex(&s)) {
            Ok(toks) => {
                for t in toks {
                    println!("{:?}", t);
                }
            }
            Err(e) => {
                eprintln!("error: {}", e);
                process::exit(1);
            }
        },
        "ast" => match parse_source(&input) {
            Ok(program) => println!("{:#?}", program),
            Err(e) => {
                eprintln!("error: {}", e);
                process::exit(1);
            }
        },
        "check" => {
            let mut opts = opts;
            if let Some(f) = format {
                opts.target = f.target();
                opts.library = f.is_shared();
            }
            opts.library |= library;
            match compile(&input, opts) {
                Ok(_) => println!("ok: {}", input.display()),
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            }
        }
        "build" | "run" | "hex" | "obj" => {
            // `run` executes the IR directly and writes nothing.  Only inline
            // assembly (or an explicit --no-ir) needs the native backend.
            if cmd == "run" && opts.use_ir && !emit_obj && !emit_bytes && output.is_none() {
                let program = match parse_source(&input) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("error: {}", e);
                        process::exit(1);
                    }
                };
                if let Ok(module) = native::lower_module(&program) {
                    let mut pargs = vec![input.display().to_string()];
                    pargs.extend(program_args.iter().cloned());
                    match interp::run(module, opts.dump_ir, pargs) {
                        Ok(code) => process::exit(code),
                        Err(e) => {
                            eprintln!("error: {}", e);
                            process::exit(1);
                        }
                    }
                }
                // fall through: inline asm or a construct the IR backend does
                // not cover yet — the native path is the reference.
            }

            let mut fmt = format.unwrap_or_else(|| match (&output, cmd) {
                (Some(p), _) => format_of(p),
                (None, "obj") => {
                    if cfg!(windows) {
                        OutputFormat::Obj
                    } else {
                        OutputFormat::ElfObj
                    }
                }
                _ => OutputFormat::native(),
            });
            if emit_obj && !fmt.is_object() {
                fmt = if cfg!(windows) {
                    OutputFormat::Obj
                } else {
                    OutputFormat::ElfObj
                };
            }
            let mut opts = opts;
            opts.target = fmt.target();
            opts.library = library || fmt.is_shared();

            if cmd == "run" && opts.library {
                eprintln!("error: cannot run a shared library; use `build` instead");
                process::exit(1);
            }

            let out = match compile(&input, opts) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            };

            let source = input.to_string_lossy().to_string();
            if fmt.is_object() {
                let obj_path = output.unwrap_or_else(|| default_output(&input, fmt));
                let result = if fmt == OutputFormat::Obj {
                    let object = coff::Object {
                        asm: &out.asm,
                        rdata: &out.rdata,
                        data: &out.data,
                        fns: &out.fns,
                        globals: &out.globals,
                        imports: abi::IMPORTS,
                        entry: out.entry,
                        lines: &out.lines,
                        source: &source,
                    };
                    coff::write_obj(&obj_path, &object)
                } else {
                    let object = elfobj::Object {
                        asm: &out.asm,
                        rdata: &out.rdata,
                        data: &out.data,
                        fns: &out.fns,
                        globals: &out.globals,
                        entry: out.entry,
                        lines: &out.lines,
                        source: &source,
                    };
                    elfobj::write_obj(&obj_path, &object)
                };
                if let Err(e) = result {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
                println!("built: {}", obj_path.display());
                return;
            }

            let temporary = cmd == "run" && output.is_none();
            let image = output.unwrap_or_else(|| {
                if temporary {
                    temp_image(fmt)
                } else {
                    default_output(&input, fmt)
                }
            });

            let result = match fmt {
                OutputFormat::Exe => pe::write_exe(
                    &image,
                    &out.asm,
                    &out.rdata,
                    &out.data,
                    abi::IMPORTS,
                    out.entry,
                ),
                OutputFormat::Dll => {
                    let exports = shared_exports(&out);
                    let name = image
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("blumsc.dll");
                    pe::write_dll(
                        &image,
                        &out.asm,
                        &out.rdata,
                        &out.data,
                        abi::IMPORTS,
                        out.entry,
                        &exports,
                        &out.globals,
                        name,
                    )
                }
                OutputFormat::Elf => elf::write_exe(
                    &image,
                    &out.asm,
                    &out.rdata,
                    &out.data,
                    out.entry,
                    &out.fns,
                    &out.globals,
                    &out.lines,
                    &source,
                ),
                OutputFormat::So => {
                    let exports = shared_exports(&out);
                    let name = image
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("libblumsc.so");
                    elf::write_so(
                        &image,
                        &out.asm,
                        &out.rdata,
                        &out.data,
                        out.entry,
                        &exports,
                        &out.globals,
                        &out.lines,
                        &source,
                        name,
                    )
                }
                OutputFormat::Obj | OutputFormat::ElfObj => unreachable!(),
            };
            if let Err(e) = result {
                eprintln!("error: {}", e);
                process::exit(1);
            }

            if emit_bytes {
                let n = out.asm.code.len();
                eprintln!(
                    "; .text  {} bytes  entry +0x{:x}  rdata {}  data {}",
                    n,
                    out.entry,
                    out.rdata.len(),
                    out.data.len()
                );
                hexdump(&out.asm.code);
            }

            if !temporary {
                println!("built: {}", image.display());
            }

            if cmd == "run" {
                let code = match imports::run_exe(&image, &program_args) {
                    Ok(code) => code,
                    Err(e) => {
                        if temporary {
                            let _ = std::fs::remove_file(&image);
                        }
                        eprintln!("error: {}", e);
                        process::exit(1);
                    }
                };
                if temporary {
                    let _ = std::fs::remove_file(&image);
                }
                process::exit(code);
            }
        }
        other => {
            eprintln!("error: unknown command '{}'", other);
            usage();
            process::exit(1);
        }
    }
}
