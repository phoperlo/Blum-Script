//! Native x86-64 code generator: BlumScript AST -> machine code.
//!
//! Calling convention: Microsoft x64 (RCX, RDX, R8, R9 + shadow space).
//! Every expression leaves its value in RAX.  Locals live at negative offsets
//! from RBP; the frame size is patched into the prologue after the body has
//! been generated.

use std::collections::HashMap;

use crate::abi::*;
use crate::ast::*;
use crate::types::Type;
use crate::x64::*;

pub struct StructInfo {
    pub fields: Vec<(String, Type, usize)>,
    pub size: usize,
}

pub struct Output {
    pub asm: Asm,
    pub rdata: Vec<u8>,
    pub data: Vec<u8>,
    pub entry: u32,
    /// `(name, .text offset)` for every user function, in declaration order.
    pub fns: Vec<(String, u32)>,
    /// `(name, .data offset)` for every global variable.
    pub globals: Vec<(String, u32)>,
    /// `(code offset, source line)` markers for the whole `.text`.
    #[allow(dead_code)]
    pub lines: Vec<(u32, u32)>,
}

/// Where an argument/parameter lives under the Microsoft x64 ABI.
#[derive(Clone, Copy, Debug)]
pub enum AbiSlot {
    Gpr(usize),
    Xmm(usize),
    Stack(usize),
}

pub fn abi_assign(tys: &[Type], gpr_start: usize) -> Vec<AbiSlot> {
    let mut out = Vec::with_capacity(tys.len());
    for (i, t) in tys.iter().enumerate() {
        let pos = gpr_start + i;
        if pos < 4 {
            if matches!(t, Type::Float) {
                out.push(AbiSlot::Xmm(pos));
            } else {
                out.push(AbiSlot::Gpr(pos));
            }
        } else {
            out.push(AbiSlot::Stack(pos - 4));
        }
    }
    out
}

pub fn is_ptr(t: &Type) -> bool {
    matches!(t, Type::Ptr(_) | Type::String)
}

fn pointee(t: &Type) -> Result<Type, String> {
    match t {
        Type::Ptr(inner) => Ok((**inner).clone()),
        Type::String => Ok(Type::Char),
        _ => Err(format!("cannot dereference non-pointer type '{}'", t.display())),
    }
}

pub struct Native {
    asm: Asm,
    rdata: Vec<u8>,
    strings: HashMap<String, u32>,
    fconsts: HashMap<u64, u32>,
    data: Vec<u8>,
    globals: HashMap<String, (Type, u32)>,
    structs: HashMap<String, StructInfo>,
    fns: HashMap<String, FuncDecl>,
    fn_labels: HashMap<String, u32>,
    fn_order: Vec<String>,
    rt: HashMap<String, u32>,
    scopes: Vec<Vec<(String, Type, usize)>>,
    frame: usize,
    max_frame: usize,
    depth: usize,
    breaks: Vec<u32>,
    continues: Vec<u32>,
    defers: Vec<Vec<Stmt>>,
    break_defers: Vec<usize>,
    continue_defers: Vec<usize>,
    defer_depth: usize,
    cur_ret: Type,
    cur_ret_ptr: Option<usize>,
    cur_variadic: bool,
    entry: u32,
    /// Compile function bodies through the IR backend when possible.
    use_ir: bool,
    /// Print the IR of every optimised function to stderr.
    dump_ir: bool,
    target: Target,
    cur_line: u32,
    /// Build a shared library: no `main` is required and the entry stub only
    /// runs global initialisers (DllMain on Windows, DT_INIT on Linux).
    library: bool,
}

/// Object format the native backend emits for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    /// PE32+ image, Windows x64 calling convention for imported functions.
    Windows,
    /// ELF64 image, runtime implemented with raw Linux syscalls.
    Linux,
}

impl Target {
    pub fn native() -> Target {
        if cfg!(windows) {
            Target::Windows
        } else {
            Target::Linux
        }
    }

    pub fn is_linux(self) -> bool {
        matches!(self, Target::Linux)
    }
}

/// Compiler options that do not affect the language surface.
#[derive(Clone, Copy)]
pub struct Options {
    pub use_ir: bool,
    pub dump_ir: bool,
    pub target: Target,
    /// Emit a shared library (DLL / .so) instead of an executable.
    pub library: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            use_ir: true,
            dump_ir: false,
            target: Target::native(),
            library: false,
        }
    }
}

#[allow(dead_code)]
pub fn compile(program: &[Stmt]) -> Result<Output, String> {
    compile_with(program, Options::default())
}

pub fn compile_with(program: &[Stmt], opts: Options) -> Result<Output, String> {
    let mut n = Native {
        asm: Asm::new(),
        rdata: Vec::new(),
        strings: HashMap::new(),
        fconsts: HashMap::new(),
        data: vec![0u8; DATA_HEAD],
        globals: HashMap::new(),
        structs: HashMap::new(),
        fns: HashMap::new(),
        fn_labels: HashMap::new(),
        fn_order: Vec::new(),
        rt: HashMap::new(),
        scopes: Vec::new(),
        frame: 0,
        max_frame: 0,
        depth: 0,
        breaks: Vec::new(),
        continues: Vec::new(),
        defers: Vec::new(),
        break_defers: Vec::new(),
        continue_defers: Vec::new(),
        defer_depth: 0,
        cur_ret: Type::Void,
        cur_ret_ptr: None,
        cur_variadic: false,
        entry: 0,
        use_ir: opts.use_ir,
        dump_ir: opts.dump_ir,
        target: opts.target,
        cur_line: 0,
        library: opts.library,
    };

    n.collect_structs(program)?;
    n.collect_fns(program)?;
    n.collect_globals(program)?;

    if !opts.library && !n.fn_labels.contains_key("main") {
        return Err("no `main` function found".into());
    }

    let null_off = n.intern("null")?;
    n.rt = if opts.target.is_linux() {
        crate::runtime::emit_linux(&mut n.asm, null_off)
    } else {
        crate::runtime::emit(&mut n.asm, null_off)
    };
    n.emit_entry(program)?;

    let order = n.fn_order.clone();
    for name in order {
        let f = n.fns.get(&name).unwrap().clone();
        n.cur_line = 0;
        if let Err(e) = n.emit_fn(&f) {
            return Err(if n.cur_line == 0 {
                e
            } else {
                format!("{}: {}", n.cur_line, e)
            });
        }
    }

    // symbol tables for the COFF writer: functions by `.text` offset, globals
    // by `.data` offset (both are stable after emission).
    let mut fn_syms: Vec<(String, u32)> = Vec::new();
    for name in &n.fn_order {
        let lbl = n.fn_labels[name];
        let off = n.asm.labels[lbl as usize]
            .ok_or_else(|| format!("internal: unbound label of '{}'", name))?;
        fn_syms.push((name.clone(), off));
    }
    let mut global_syms: Vec<(String, u32)> = n
        .globals
        .iter()
        .map(|(k, v)| (k.clone(), v.1))
        .collect();
    global_syms.sort();

    let line_marks = n.asm.lines.clone();

    Ok(Output {
        asm: n.asm,
        rdata: n.rdata,
        data: n.data,
        entry: n.entry,
        fns: fn_syms,
        globals: global_syms,
        lines: line_marks,
    })
}

// ---------------------------------------------------------------------------
// interpreter lowering: program -> IR, no machine code
// ---------------------------------------------------------------------------

/// IR for every function of a program plus the initial memory images.  This is
/// what the interpreter consumes; `build` keeps using the native pipeline.
pub struct IrModule {
    pub fns: Vec<crate::ir::Function>,
    pub data: Vec<u8>,
    pub rdata: Vec<u8>,
}

/// Marker error: the program contains `asm { }`, which only the native backend
/// understands.  `run` falls back to compiling and executing a temporary image.
pub const INLINE_ASM: &str = "inline assembly requires the native backend";

fn has_inline_asm(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::Asm(_) => true,
        Stmt::Func(f) => has_inline_asm(&f.body),
        Stmt::If(_, a, b) => has_inline_asm(a) || has_inline_asm(b),
        Stmt::While(_, b) => has_inline_asm(b),
        Stmt::DoWhile(b, _) => has_inline_asm(b),
        Stmt::Switch(_, cases) => cases.iter().any(|c| has_inline_asm(&c.body)),
        Stmt::For(init, _, update, b) => {
            has_inline_asm(std::slice::from_ref(&**init))
                || has_inline_asm(std::slice::from_ref(&**update))
                || has_inline_asm(b)
        }
        Stmt::Block(b) => has_inline_asm(b),
        Stmt::Defer(inner) => has_inline_asm(std::slice::from_ref(&**inner)),
        _ => false,
    })
}

/// Lower a whole program to IR without emitting machine code.
///
/// Top-level `let`/`var` declarations are globals: they are laid out by
/// `collect_globals` and their initialisers become stores to those globals in a
/// synthetic `__blumsc_entry` function, which then calls `main`.  This mirrors
/// the native entry stub.
pub fn lower_module(program: &[Stmt]) -> Result<IrModule, String> {
    let mut n = Native {
        asm: Asm::new(),
        rdata: Vec::new(),
        strings: HashMap::new(),
        fconsts: HashMap::new(),
        data: vec![0u8; DATA_HEAD],
        globals: HashMap::new(),
        structs: HashMap::new(),
        fns: HashMap::new(),
        fn_labels: HashMap::new(),
        fn_order: Vec::new(),
        rt: HashMap::new(),
        scopes: Vec::new(),
        frame: 0,
        max_frame: 0,
        depth: 0,
        breaks: Vec::new(),
        continues: Vec::new(),
        defers: Vec::new(),
        break_defers: Vec::new(),
        continue_defers: Vec::new(),
        defer_depth: 0,
        cur_ret: Type::Void,
        cur_ret_ptr: None,
        cur_variadic: false,
        entry: 0,
        use_ir: true,
        dump_ir: false,
        target: Target::native(),
        cur_line: 0,
        library: false,
    };

    n.collect_structs(program)?;
    n.collect_fns(program)?;
    n.collect_globals(program)?;

    if !n.fn_labels.contains_key("main") {
        return Err("no `main` function found".into());
    }
    if has_inline_asm(program) {
        return Err(INLINE_ASM.into());
    }
    if n.fns.contains_key("__blumsc_entry") {
        return Err("'__blumsc_entry' is reserved for the interpreter".into());
    }

    let mut body: Vec<Stmt> = Vec::new();
    for s in program {
        match s {
            Stmt::Func(_) | Stmt::Struct(_) | Stmt::Enum(_) => {}
            Stmt::Let(name, _, init) | Stmt::Var(name, _, init) => {
                let (t, _) = n
                    .globals
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("internal: missing global '{}'", name))?;
                // `.data` is zeroed; `var x: T = 0;` on an aggregate needs no copy
                if n.is_aggregate(&t) && matches!(init, Expr::Int(0)) {
                    continue;
                }
                body.push(Stmt::Expr(Expr::Assign(name.clone(), Box::new(init.clone()))));
            }
            other => body.push(other.clone()),
        }
    }

    let main_ret = n.fns["main"].ret.clone();
    if matches!(main_ret, Type::Int | Type::UInt) {
        body.push(Stmt::Return(Some(Expr::Call("main".to_string(), Vec::new()))));
    } else {
        body.push(Stmt::Expr(Expr::Call("main".to_string(), Vec::new())));
        body.push(Stmt::Return(Some(Expr::Int(0))));
    }

    let mut decls = vec![FuncDecl {
        name: "__blumsc_entry".to_string(),
        params: Vec::new(),
        ret: Type::Int,
        variadic: false,
        body,
    }];
    for name in &n.fn_order {
        decls.push(n.fns[name].clone());
    }

    let mut fns = Vec::with_capacity(decls.len());
    for f in &decls {
        let mut irf = {
            let ctx = crate::irgen::Ctx {
                structs: &n.structs,
                fns: &n.fns,
                globals: &n.globals,
            };
            let mut it = crate::irgen::Interner {
                strings: &mut n.strings,
                fconsts: &mut n.fconsts,
                rdata: &mut n.rdata,
            };
            crate::irgen::lower(f, &ctx, &mut it)?
        };
        crate::opt::optimize(&mut irf);
        fns.push(irf);
    }

    Ok(IrModule {
        fns,
        data: n.data,
        rdata: n.rdata,
    })
}

impl Native {
    // ---------------- collection ----------------

    fn collect_structs(&mut self, program: &[Stmt]) -> Result<(), String> {
        let mut pending: Vec<&StructDecl> = program
            .iter()
            .filter_map(|s| match s {
                Stmt::Struct(sd) => Some(sd),
                _ => None,
            })
            .collect();
        let mut guard = 0;
        while !pending.is_empty() {
            guard += 1;
            if guard > 512 {
                return Err("struct layout dependency cycle".into());
            }
            let mut still: Vec<&StructDecl> = Vec::new();
            let mut progress = false;
            for sd in pending {
                if self.build_struct(sd).is_ok() {
                    progress = true;
                } else {
                    still.push(sd);
                }
            }
            if !progress {
                let names: Vec<String> = still.iter().map(|s| s.name.clone()).collect();
                return Err(format!(
                    "cannot resolve struct layout (unknown or cyclic types): {}",
                    names.join(", ")
                ));
            }
            pending = still;
        }
        Ok(())
    }

    fn build_struct(&mut self, sd: &StructDecl) -> Result<(), String> {
        let mut off = 0usize;
        let mut fields = Vec::new();
        for (name, ty) in &sd.fields {
            let sz = self.size_of(ty)?;
            let al = self.align_of(ty)?.max(1);
            off = (off + al - 1) / al * al;
            fields.push((name.clone(), ty.clone(), off));
            off += sz;
        }
        let size = ((off + 7) / 8 * 8).max(8);
        self.structs
            .insert(sd.name.clone(), StructInfo { fields, size });
        Ok(())
    }

    fn collect_fns(&mut self, program: &[Stmt]) -> Result<(), String> {
        for s in program {
            if let Stmt::Func(f) = s {
                if self.fn_labels.contains_key(&f.name) {
                    return Err(format!("duplicate function '{}'", f.name));
                }
                let lbl = self.asm.label();
                self.fn_labels.insert(f.name.clone(), lbl);
                self.fns.insert(f.name.clone(), f.clone());
                self.fn_order.push(f.name.clone());
            }
        }
        Ok(())
    }

    fn collect_globals(&mut self, program: &[Stmt]) -> Result<(), String> {
        for s in program {
            if let Stmt::Let(name, ty, init) | Stmt::Var(name, ty, init) = s {
                let t = match ty {
                    Some(t) => t.clone(),
                    None => self.type_of(init)?,
                };
                let sz = self.size_of(&t)?.max(1);
                let al = self.align_of(&t)?.max(1);
                let off = (self.data.len() + al - 1) / al * al;
                self.data.resize(off + sz.max(8), 0);
                self.globals.insert(name.clone(), (t, off as u32));
            }
        }
        Ok(())
    }

    // ---------------- type queries ----------------

    pub fn size_of(&self, t: &Type) -> Result<usize, String> {
        Ok(match t {
            Type::Void => 0,
            Type::Bool | Type::Char | Type::Byte => 1,
            Type::Int | Type::UInt | Type::Float => 8,
            Type::String | Type::Ptr(_) => 8,
            Type::Array(e, n) => self.size_of(e)? * n,
            Type::Named(s) => self
                .structs
                .get(s)
                .ok_or_else(|| format!("unknown type '{}'", s))?
                .size,
        })
    }

    fn align_of(&self, t: &Type) -> Result<usize, String> {
        Ok(match t {
            Type::Array(e, _) => self.align_of(e)?,
            Type::Named(s) => {
                let si = self
                    .structs
                    .get(s)
                    .ok_or_else(|| format!("unknown type '{}'", s))?;
                let mut a = 1usize;
                for (_, ft, _) in &si.fields {
                    a = a.max(self.align_of(ft)?);
                }
                a
            }
            _ => self.size_of(t)?.min(8).max(1),
        })
    }

    fn find_local(&self, name: &str) -> Option<(Type, usize)> {
        for scope in self.scopes.iter().rev() {
            for (n, t, o) in scope.iter().rev() {
                if n == name {
                    return Some((t.clone(), *o));
                }
            }
        }
        None
    }

    fn field_info(&self, s: &str, f: &str) -> Result<(usize, Type), String> {
        let si = self
            .structs
            .get(s)
            .ok_or_else(|| format!("unknown struct '{}'", s))?;
        for (n, t, o) in &si.fields {
            if n == f {
                return Ok((*o, t.clone()));
            }
        }
        Err(format!("struct '{}' has no field '{}'", s, f))
    }

    fn call_type(&self, name: &str, args: &[Expr]) -> Result<Type, String> {
        match name {
            "print" | "println" => Ok(Type::Void),
            "len" | "strlen" => Ok(Type::Int),
            "malloc" => Ok(Type::Ptr(Box::new(Type::Void))),
            "free" => Ok(Type::Void),
            "memcpy" | "memset" => Ok(Type::Ptr(Box::new(Type::Void))),
            "memcmp" | "strcmp" => Ok(Type::Int),
            "strcpy" => Ok(Type::String),
            "to_int" => Ok(Type::Int),
            "to_float" => Ok(Type::Float),
            "read_str" => Ok(Type::String),
            "read_int" => Ok(Type::Int),
            "read_char" => Ok(Type::Char),
            "argc" => Ok(Type::Int),
            "argv" => Ok(Type::String),
            "va_int" => Ok(Type::Int),
            "va_float" => Ok(Type::Float),
            "open" | "spawn" => Ok(Type::Ptr(Box::new(Type::Void))),
            "read" | "write" | "file_size" | "exec" | "wait" | "ticks_ms" | "str_find" => {
                Ok(Type::Int)
            }
            "close" | "exit" | "sleep_ms" => Ok(Type::Void),
            "read_bytes" => Ok(Type::Ptr(Box::new(Type::Byte))),
            "read_file" | "substr" | "getenv" | "exe_path" => Ok(Type::String),
            "write_bytes" | "file_exists" | "delete_file" => Ok(Type::Bool),
            _ => {
                let f = self
                    .fns
                    .get(name)
                    .ok_or_else(|| format!("undefined function '{}'", name))?;
                if f.variadic {
                    if args.len() < f.params.len() {
                        return Err(format!(
                            "function '{}' expects at least {} argument(s), got {}",
                            name,
                            f.params.len(),
                            args.len()
                        ));
                    }
                } else if f.params.len() != args.len() {
                    return Err(format!(
                        "function '{}' expects {} argument(s), got {}",
                        name,
                        f.params.len(),
                        args.len()
                    ));
                }
                Ok(f.ret.clone())
            }
        }
    }

    // ---------------- frame / data helpers ----------------

    fn alloc(&mut self, size: usize) -> usize {
        let s = (size.max(1) + 7) & !7;
        self.frame += s;
        if self.frame > self.max_frame {
            self.max_frame = self.frame;
        }
        self.frame
    }

    fn is_aggregate(&self, t: &Type) -> bool {
        matches!(t, Type::Named(_) | Type::Array(_, _))
    }

    fn store_reg_slot(&mut self, d: i32, sz: usize, reg: u8) -> Result<(), String> {
        match sz {
            1 => self.asm.store8(RBP, d, reg),
            2 => self.asm.store16(RBP, d, reg),
            4 => self.asm.store32(RBP, d, reg),
            8 => self.asm.store(RBP, d, reg),
            n => {
                return Err(format!(
                    "cannot pass a {}-byte aggregate in a register",
                    n
                ))
            }
        }
        Ok(())
    }

    /// Copy `sz` bytes from `[RSI]` into the frame slot that starts at `-off`.
    fn copy_to_slot(&mut self, off: usize, sz: usize) -> Result<(), String> {
        self.asm.lea(RDI, RBP, -(off as i32));
        self.asm.mov_imm64(RCX, sz as i64);
        self.asm.rep_movsb();
        Ok(())
    }

    /// Copy `sz` bytes from the address in `RAX` into the frame slot `-off`.
    fn copy_addr_to_slot(&mut self, off: usize, sz: usize) -> Result<(), String> {
        self.asm.mov_rr(RSI, RAX);
        self.copy_to_slot(off, sz)
    }

    fn store_slot(&mut self, off: usize, t: &Type) -> Result<(), String> {
        let d = -(off as i32);
        if matches!(t, Type::Float) {
            self.asm.movsd_mem_xmm(RBP, d, XMM0);
            return Ok(());
        }
        let sz = self.size_of(t)?;
        if self.is_aggregate(t) && sz > 8 {
            return self.copy_addr_to_slot(off, sz);
        }
        match sz {
            1 => self.asm.store8(RBP, d, RAX),
            2 => self.asm.store16(RBP, d, RAX),
            4 => self.asm.store32(RBP, d, RAX),
            8 => self.asm.store(RBP, d, RAX),
            n => return Err(format!("cannot store a {}-byte aggregate in a variable", n)),
        }
        Ok(())
    }

    fn load_slot_gpr(&mut self, off: usize, t: &Type, reg: u8) -> Result<(), String> {
        let d = -(off as i32);
        match self.size_of(t)? {
            1 => self.asm.load8zx(reg, RBP, d),
            2 => self.asm.load16zx(reg, RBP, d),
            4 => self.asm.load32(reg, RBP, d),
            _ => self.asm.load(reg, RBP, d),
        }
        Ok(())
    }

    /// `lvalue op= rhs` with the lvalue address evaluated once.  `return_old`
    /// implements the value of a postfix `++`/`--`.
    fn compound_assign(
        &mut self,
        lv: &Expr,
        op: BinOp,
        rhs: &Expr,
        return_old: bool,
    ) -> Result<Type, String> {
        let t = self.addr(lv)?;
        if self.is_aggregate(&t) {
            return Err(format!(
                "compound assignment is not defined for '{}'",
                t.display()
            ));
        }
        let addr_slot = self.alloc(8);
        self.store_slot(addr_slot, &Type::Ptr(Box::new(Type::Void)))?;

        self.load_at_rax(&t)?;
        let old_slot = self.alloc(8);
        self.store_slot(old_slot, &t)?;

        let rt = self.expr(rhs)?;
        let rhs_slot = self.alloc(8);
        self.store_slot(rhs_slot, &rt)?;

        let use_float = matches!(t, Type::Float) || matches!(rt, Type::Float);
        if use_float {
            if matches!(t, Type::Float) {
                self.asm.movsd_xmm_mem(XMM0, RBP, -(old_slot as i32));
            } else {
                self.load_slot_gpr(old_slot, &t, RAX)?;
                self.asm.cvtsi2sd(XMM0, RAX);
            }
            if matches!(rt, Type::Float) {
                self.asm.movsd_xmm_mem(XMM1, RBP, -(rhs_slot as i32));
            } else {
                self.load_slot_gpr(rhs_slot, &rt, RDX)?;
                self.asm.cvtsi2sd(XMM1, RDX);
            }
            self.binary_float_regs(op)?;
            self.asm.load(RCX, RBP, -(addr_slot as i32));
            if matches!(t, Type::Float) {
                self.asm.movsd_mem_xmm(RCX, 0, XMM0);
            } else {
                self.asm.cvttsd2si(RAX, XMM0);
                self.store_at_reg(RCX, &t)?;
            }
        } else {
            self.load_slot_gpr(old_slot, &t, RAX)?;
            self.load_slot_gpr(rhs_slot, &rt, RDX)?;
            self.binary_int_regs(op, &t, &rt)?;
            self.asm.load(RCX, RBP, -(addr_slot as i32));
            self.store_at_reg(RCX, &t)?;
        }

        if return_old {
            if matches!(t, Type::Float) {
                self.asm.movsd_xmm_mem(XMM0, RBP, -(old_slot as i32));
            } else {
                self.load_slot_gpr(old_slot, &t, RAX)?;
            }
        }
        Ok(t)
    }

    fn store_at_reg(&mut self, reg: u8, t: &Type) -> Result<(), String> {
        if matches!(t, Type::Float) {
            self.asm.movsd_mem_xmm(reg, 0, XMM0);
            return Ok(());
        }
        match self.size_of(t)? {
            1 => self.asm.store8(reg, 0, RAX),
            2 => self.asm.store16(reg, 0, RAX),
            4 => self.asm.store32(reg, 0, RAX),
            8 => self.asm.store(reg, 0, RAX),
            n => return Err(format!("cannot store a {}-byte aggregate", n)),
        }
        Ok(())
    }

    fn store_global(&mut self, off: u32, t: &Type) -> Result<(), String> {
        if matches!(t, Type::Float) {
            let fix = Fixup::Data(off);
            self.asm.movsd_mem_xmm_rip(fix, XMM0);
            return Ok(());
        }
        let sz = self.size_of(t)?;
        if self.is_aggregate(t) && sz > 8 {
            self.asm.mov_rr(RSI, RAX);
            self.asm.lea_rip(RDI, Fixup::Data(off));
            self.asm.mov_imm64(RCX, sz as i64);
            self.asm.rep_movsb();
            return Ok(());
        }
        match sz {
            1 => self.asm.store_rip8(RAX, Fixup::Data(off)),
            2 => {
                self.asm.push_r(RAX);
                self.asm.lea_rip(RDI, Fixup::Data(off));
                self.asm.pop_r(RAX);
                self.asm.store16(RDI, 0, RAX)
            }
            4 => {
                self.asm.push_r(RAX);
                self.asm.lea_rip(RDI, Fixup::Data(off));
                self.asm.pop_r(RAX);
                self.asm.store32(RDI, 0, RAX)
            }
            8 => self.asm.store_rip(RAX, Fixup::Data(off)),
            n => return Err(format!("cannot store a {}-byte aggregate in a global", n)),
        }
        Ok(())
    }

    fn zero_slot(&mut self, off: usize, size: usize) -> Result<(), String> {
        let words = (size + 7) / 8;
        if words == 0 {
            return Ok(());
        }
        self.asm.lea(RAX, RBP, -(off as i32));
        self.asm.xor_rr(RDX, RDX);
        self.asm.mov_imm64(RCX, words as i64);
        let top = self.asm.label();
        self.asm.bind(top);
        self.asm.store(RAX, 0, RDX);
        self.asm.add_imm32(RAX, 8);
        self.asm.dec_r(RCX);
        self.asm.jcc(CC_NE, top);
        Ok(())
    }

    fn intern(&mut self, s: &str) -> Result<u32, String> {
        if let Some(o) = self.strings.get(s) {
            return Ok(*o);
        }
        let off = self.rdata.len() as u32;
        self.rdata.extend_from_slice(s.as_bytes());
        self.rdata.push(0);
        self.strings.insert(s.to_string(), off);
        Ok(off)
    }

    /// Intern an `f64` constant, 8-byte aligned, and return its `.rdata` offset.
    fn intern_f64(&mut self, v: f64) -> u32 {
        let bits = v.to_bits();
        if let Some(o) = self.fconsts.get(&bits) {
            return *o;
        }
        while self.rdata.len() % 8 != 0 {
            self.rdata.push(0);
        }
        let off = self.rdata.len() as u32;
        self.rdata.extend_from_slice(&bits.to_le_bytes());
        self.fconsts.insert(bits, off);
        off
    }

    // ---------------- function prologue / epilogue ----------------

    fn emit_fn(&mut self, f: &FuncDecl) -> Result<(), String> {
        let lbl = *self.fn_labels.get(&f.name).unwrap();
        if self.use_ir && !crate::irgen::has_inline_asm(&f.body) {
            if let Some((irf, alloc)) = self.try_ir(f)? {
                crate::ircg::emit_fn(
                    &mut self.asm,
                    &irf,
                    &alloc,
                    lbl,
                    &self.fn_labels,
                    &self.rt,
                    &mut self.rdata,
                    &mut self.fconsts,
                )?;
                return Ok(());
            }
        }
        self.asm.bind(lbl);
        self.asm.push_r(RBP);
        self.asm.mov_rr(RBP, RSP);
        let patch = self.asm.sub_rsp_placeholder();

        self.frame = 0;
        self.max_frame = 0;
        self.depth = 0;
        self.cur_ret = f.ret.clone();
        self.cur_ret_ptr = None;
        self.cur_variadic = f.variadic;
        self.scopes.clear();
        self.breaks.clear();
        self.continues.clear();
        self.defers.clear();
        self.break_defers.clear();
        self.continue_defers.clear();
        self.defer_depth = 0;
        self.scopes.push(Vec::new());

        // A return value larger than 8 bytes comes back through a hidden
        // pointer in RCX, so integer arguments start at RDX.
        let ref_ret = self.is_aggregate(&f.ret) && self.size_of(&f.ret)? > 8;
        let gpr_start = if ref_ret { 1 } else { 0 };
        if ref_ret {
            let off = self.alloc(8);
            self.cur_ret_ptr = Some(off);
            self.asm.store(RBP, -(off as i32), RCX);
        }

        let ptypes: Vec<Type> = f.params.iter().map(|(_, t)| t.clone()).collect();
        if f.variadic {
            // Home the four integer slots in the caller's shadow space so all
            // positional arguments are contiguous: [rbp + 16 + 8*i].
            for (k, r) in [RCX, RDX, R8, R9].iter().enumerate() {
                self.asm.store(RBP, 16 + (k as i32) * 8, *r);
            }
            for (i, (name, ty)) in f.params.iter().enumerate() {
                let sz = self.size_of(ty)?;
                let agg = self.is_aggregate(ty);
                let off = self.alloc(sz.max(1));
                let d = -(off as i32);
                let src = 16 + ((gpr_start + i) as i32) * 8;
                let by_ref = agg && sz > 8;
                if matches!(ty, Type::Float) {
                    self.asm.movsd_xmm_mem(XMM0, RBP, src);
                    self.asm.movsd_mem_xmm(RBP, d, XMM0);
                } else if by_ref {
                    self.asm.load(RSI, RBP, src);
                    self.copy_to_slot(off, sz)?;
                } else {
                    self.asm.load(RAX, RBP, src);
                    self.store_reg_slot(d, sz, RAX)?;
                }
                self.scopes
                    .last_mut()
                    .unwrap()
                    .push((name.clone(), ty.clone(), off));
            }
        } else {
            let slots = abi_assign(&ptypes, gpr_start);
            let regs = [RCX, RDX, R8, R9];
            let xmms = [XMM0, XMM1, XMM2, XMM3];
            for ((name, ty), slot) in f.params.iter().zip(slots.iter()) {
                let sz = self.size_of(ty)?;
                let agg = self.is_aggregate(ty);
                let off = self.alloc(sz.max(1));
                let d = -(off as i32);
                let is_f = matches!(ty, Type::Float);
                // Aggregate larger than 8 bytes arrives as a pointer to a copy
                // made by the caller; the callee copies it into its own frame so
                // mutations stay local (value semantics).
                let by_ref = agg && sz > 8;
                match slot {
                    AbiSlot::Gpr(i) => {
                        if by_ref {
                            self.asm.mov_rr(RSI, regs[*i]);
                            self.copy_to_slot(off, sz)?;
                        } else {
                            self.store_reg_slot(d, sz, regs[*i])?;
                        }
                    }
                    AbiSlot::Xmm(i) => self.asm.movsd_mem_xmm(RBP, d, xmms[*i]),
                    AbiSlot::Stack(k) => {
                        // [rbp+8] return address, [rbp+16..48) shadow space,
                        // so the first stack argument lives at [rbp+48].
                        let src = 48 + 8 * (*k as i32);
                        if is_f {
                            self.asm.movsd_xmm_mem(XMM0, RBP, src);
                            self.asm.movsd_mem_xmm(RBP, d, XMM0);
                        } else if by_ref {
                            self.asm.load(RSI, RBP, src);
                            self.copy_to_slot(off, sz)?;
                        } else {
                            self.asm.load(RAX, RBP, src);
                            self.store_reg_slot(d, sz, RAX)?;
                        }
                    }
                }
                self.scopes
                    .last_mut()
                    .unwrap()
                    .push((name.clone(), ty.clone(), off));
            }
        }

        self.stmts(&f.body)?;

        self.asm.leave();
        self.asm.ret();

        let fsz = ((self.max_frame + 15) / 16 * 16) as u32;
        self.asm.patch_u32(patch, fsz);
        Ok(())
    }

    // ---------------- IR backend ----------------

    /// Lower, optimise and allocate `f` through the IR pipeline.  `Ok(None)`
    /// means "fall back to the legacy backend" — used for internal failures
    /// (allocation did not converge); nothing has been emitted at that point,
    /// so the fallback is always safe.  Language errors from lowering are
    /// returned as `Err` so the user sees them exactly once.
    fn try_ir(
        &mut self,
        f: &FuncDecl,
    ) -> Result<Option<(crate::ir::Function, crate::regalloc::Alloc)>, String> {
        let lowered = {
            let ctx = crate::irgen::Ctx {
                structs: &self.structs,
                fns: &self.fns,
                globals: &self.globals,
            };
            let mut it = crate::irgen::Interner {
                strings: &mut self.strings,
                fconsts: &mut self.fconsts,
                rdata: &mut self.rdata,
            };
            crate::irgen::lower(f, &ctx, &mut it)?
        };
        let mut irf = lowered;
        crate::opt::optimize(&mut irf);
        if self.dump_ir {
            eprintln!("{}", irf.dump());
        }
        match crate::regalloc::allocate(&mut irf) {
            Ok(a) => {
                if self.dump_ir {
                    eprintln!(
                        "; {} : {} round(s), frame {} bytes",
                        f.name, a.rounds, irf.frame
                    );
                    for (i, l) in a.locs.iter().enumerate().skip(3) {
                        eprintln!(";   v{} : {:?}", i, l);
                    }
                    if !a.spilled.is_empty() {
                        eprintln!(";   spilled: {:?}", a.spilled);
                    }
                    eprintln!("{}", irf.dump());
                }
                Ok(Some((irf, a)))
            }
            Err(e) => {
                eprintln!(
                    "warning: register allocation failed for '{}': {} (using the legacy backend)",
                    f.name, e
                );
                Ok(None)
            }
        }
    }

    fn emit_entry(&mut self, program: &[Stmt]) -> Result<(), String> {
        let lbl = self.asm.label();
        self.asm.bind(lbl);
        self.entry = self.asm.labels[lbl as usize].unwrap();
        self.asm.push_r(RBP);
        self.asm.mov_rr(RBP, RSP);
        let patch = self.asm.sub_rsp_placeholder();

        self.frame = 0;
        self.max_frame = 0;
        self.depth = 0;
        self.scopes.clear();
        self.scopes.push(Vec::new());

        if self.library {
            self.emit_library_body(program)?;
        } else {
            self.emit_exe_body(program)?;
        }

        let fsz = ((self.max_frame + 15) / 16 * 16) as u32;
        self.asm.patch_u32(patch, fsz);
        Ok(())
    }

    /// Run global initialisers and top-level statements.  Shared by the
    /// executable entry stub and the library initialiser.
    fn emit_globals(&mut self, program: &[Stmt]) -> Result<(), String> {
        for s in program {
            match s {
                Stmt::Func(_) | Stmt::Struct(_) | Stmt::Enum(_) => {}
                Stmt::Let(name, _, init) | Stmt::Var(name, _, init) => {
                    let (t, off) = self
                        .globals
                        .get(name)
                        .cloned()
                        .ok_or_else(|| format!("internal: missing global '{}'", name))?;
                    // `.data` already starts zeroed; an aggregate declared as
                    // `= 0` needs no copy (and must not dereference 0).
                    let sz = self.size_of(&t)?;
                    if self.is_aggregate(&t) && sz > 8 && matches!(init, Expr::Int(0)) {
                        continue;
                    }
                    self.expr(init)?;
                    self.store_global(off, &t)?;
                }
                other => self.stmt(other)?,
            }
        }
        Ok(())
    }

    fn emit_exe_body(&mut self, program: &[Stmt]) -> Result<(), String> {
        // stdout handle (Windows); Linux writes to fd 1 directly.
        if !self.target.is_linux() {
            self.asm.mov_imm64(RCX, -11); // STD_OUTPUT_HANDLE
            self.asm.call_iat(I_GETSTDHANDLE);
            self.asm.store_rip(RAX, Fixup::Data(D_STDOUT));
        }

        // Command line.  The Linux kernel enters with `argc` at [rsp] and
        // `argv` at [rsp+8]; after the prologue those are [rbp+8]/[rbp+16].
        // Windows enters with no arguments, so the runtime parses
        // `GetCommandLineA()` once and stores the same two globals.
        if self.target.is_linux() {
            self.asm.load(RAX, RBP, 8);
            self.asm.store_rip(RAX, Fixup::Data(D_ARGC));
            self.asm.lea(RAX, RBP, 16);
            self.asm.store_rip(RAX, Fixup::Data(D_ARGV));
        } else {
            let ia = self.rt["bs_init_args"];
            self.asm.call_rel(ia);
        }

        self.emit_globals(program)?;

        let main = *self.fn_labels.get("main").unwrap();
        self.asm.call_rel(main);
        self.asm.mov_rr(RCX, RAX);
        if self.target.is_linux() {
            let ex = self.rt["bs_exit"];
            self.asm.call_rel(ex);
        } else {
            self.asm.call_iat(I_EXITPROCESS);
        }
        self.asm.leave();
        self.asm.ret();
        Ok(())
    }

    /// Library initialiser.
    ///
    /// * Windows: this is `DllMain`.  It only initialises on
    ///   `DLL_PROCESS_ATTACH` (reason 1) and returns `TRUE`.
    /// * Linux: this is `DT_INIT`; the dynamic loader calls it once after
    ///   mapping the object.  `argc`/`argv` arrive in `RDI`/`RSI`.
    fn emit_library_body(&mut self, program: &[Stmt]) -> Result<(), String> {
        if self.target.is_linux() {
            self.asm.store_rip(RDI, Fixup::Data(D_ARGC));
            self.asm.store_rip(RSI, Fixup::Data(D_ARGV));
            self.emit_globals(program)?;
            self.asm.xor_rr(RAX, RAX);
            self.asm.leave();
            self.asm.ret();
        } else {
            // DllMain(hinst, reason, reserved): reason 1 == PROCESS_ATTACH.
            let done = self.asm.label();
            self.asm.cmp_imm32(RDX, 1);
            self.asm.jcc(CC_NE, done);
            self.asm.mov_imm64(RCX, -11); // STD_OUTPUT_HANDLE
            self.asm.call_iat(I_GETSTDHANDLE);
            self.asm.store_rip(RAX, Fixup::Data(D_STDOUT));
            self.emit_globals(program)?;
            self.asm.bind(done);
            self.asm.mov_imm64(RAX, 1); // TRUE
            self.asm.leave();
            self.asm.ret();
        }
        Ok(())
    }

    // ---------------- statements ----------------

    fn stmts(&mut self, list: &[Stmt]) -> Result<(), String> {
        self.scopes.push(Vec::new());
        self.defers.push(Vec::new());
        let mut err = None;
        for s in list {
            if let Err(e) = self.stmt(s) {
                err = Some(e);
                break;
            }
        }
        if err.is_none() {
            let from = self.defers.len() - 1;
            if let Err(e) = self.unwind_defers(from) {
                err = Some(e);
            }
        }
        self.defers.pop();
        self.scopes.pop();
        match err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn has_defers_from(&self, from_depth: usize) -> bool {
        from_depth < self.defers.len() && self.defers[from_depth..].iter().any(|l| !l.is_empty())
    }

    fn unwind_defers(&mut self, from_depth: usize) -> Result<(), String> {
        if from_depth >= self.defers.len() {
            return Ok(());
        }
        let layers: Vec<Vec<Stmt>> = self.defers[from_depth..].to_vec();
        self.defer_depth += 1;
        let mut err = None;
        'outer: for layer in layers.into_iter().rev() {
            for d in layer.into_iter().rev() {
                if let Err(e) = self.stmt(&d) {
                    err = Some(e);
                    break 'outer;
                }
            }
        }
        self.defer_depth -= 1;
        match err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn stmt(&mut self, s: &Stmt) -> Result<(), String> {
        match s {
            Stmt::Let(name, ty, init) | Stmt::Var(name, ty, init) => {
                let t = match ty {
                    Some(t) => t.clone(),
                    None => self.type_of(init)?,
                };
                let sz = self.size_of(&t)?;
                let off = self.alloc(sz.max(1));
                if sz > 8 {
                    if matches!(init, Expr::Int(0)) {
                        self.zero_slot(off, sz)?;
                    } else {
                        let vt = self.expr(init)?;
                        self.coerce_to(&vt, &t)?;
                        self.store_slot(off, &t)?;
                    }
                } else {
                    let vt = self.expr(init)?;
                    self.coerce_to(&vt, &t)?;
                    self.store_slot(off, &t)?;
                }
                self.scopes
                    .last_mut()
                    .unwrap()
                    .push((name.clone(), t, off));
                Ok(())
            }
            Stmt::Assign(name, e) => {
                if let Some((t, off)) = self.find_local(name) {
                    let vt = self.expr(e)?;
                    self.coerce_to(&vt, &t)?;
                    self.store_slot(off, &t)
                } else if let Some((t, off)) = self.globals.get(name).cloned() {
                    let vt = self.expr(e)?;
                    self.coerce_to(&vt, &t)?;
                    self.store_global(off, &t)
                } else {
                    Err(format!("assignment to undefined variable '{}'", name))
                }
            }
            Stmt::If(cond, then_b, else_b) => {
                let lelse = self.asm.label();
                let lend = self.asm.label();
                self.jump_if_false(cond, lelse)?;
                self.stmts(then_b)?;
                self.asm.jmp(lend);
                self.asm.bind(lelse);
                self.stmts(else_b)?;
                self.asm.bind(lend);
                Ok(())
            }
            Stmt::While(cond, body) => {
                let top = self.asm.label();
                let end = self.asm.label();
                self.asm.bind(top);
                self.jump_if_false(cond, end)?;
                self.breaks.push(end);
                self.continues.push(top);
                self.break_defers.push(self.defers.len());
                self.continue_defers.push(self.defers.len());
                let r = self.stmts(body);
                self.break_defers.pop();
                self.continue_defers.pop();
                self.breaks.pop();
                self.continues.pop();
                r?;
                self.asm.jmp(top);
                self.asm.bind(end);
                Ok(())
            }
            Stmt::DoWhile(body, cond) => self.do_while(body, cond),
            Stmt::Switch(subject, cases) => self.switch_stmt(subject, cases),
            Stmt::For(init, cond, update, body) => self.for_loop(init, cond, update, body),
            Stmt::Return(v) => {
                if self.defer_depth > 0 {
                    return Err("`return` inside `defer` is not supported".into());
                }
                let rt = self.cur_ret.clone();
                let rsz = self.size_of(&rt)?;
                let by_ref = self.is_aggregate(&rt) && rsz > 8;
                let has_defers = self.has_defers_from(0);
                match v {
                    Some(e) => {
                        let vt = self.expr(e)?;
                        if by_ref {
                            // RAX holds the source address; copy into the
                            // caller-provided buffer and return that pointer.
                            let off = self
                                .cur_ret_ptr
                                .ok_or_else(|| "internal: missing return buffer".to_string())?;
                            self.asm.mov_rr(RSI, RAX);
                            self.asm.load(RDI, RBP, -(off as i32));
                            self.asm.mov_imm64(RCX, rsz as i64);
                            self.asm.rep_movsb();
                            if has_defers {
                                self.unwind_defers(0)?;
                            }
                            self.asm.load(RAX, RBP, -(off as i32));
                        } else {
                            self.coerce_to(&vt, &rt)?;
                            if has_defers {
                                let tmp = self.alloc(8);
                                if matches!(rt, Type::Float) {
                                    self.asm.movsd_mem_xmm(RBP, -(tmp as i32), XMM0);
                                    self.unwind_defers(0)?;
                                    self.asm.movsd_xmm_mem(XMM0, RBP, -(tmp as i32));
                                } else {
                                    self.asm.store(RBP, -(tmp as i32), RAX);
                                    self.unwind_defers(0)?;
                                    self.asm.load(RAX, RBP, -(tmp as i32));
                                }
                            }
                        }
                    }
                    None => {
                        if has_defers {
                            self.unwind_defers(0)?;
                        }
                        self.asm.mov_imm64(RAX, 0);
                    }
                }
                self.asm.leave();
                self.asm.ret();
                Ok(())
            }
            Stmt::Break => {
                if self.defer_depth > 0 {
                    return Err("`break` inside `defer` is not supported".into());
                }
                let l = *self
                    .breaks
                    .last()
                    .ok_or_else(|| "`break` outside of a loop".to_string())?;
                let d = *self.break_defers.last().unwrap_or(&self.defers.len());
                self.unwind_defers(d)?;
                self.asm.jmp(l);
                Ok(())
            }
            Stmt::Continue => {
                if self.defer_depth > 0 {
                    return Err("`continue` inside `defer` is not supported".into());
                }
                let l = *self
                    .continues
                    .last()
                    .ok_or_else(|| "`continue` outside of a loop".to_string())?;
                let d = *self.continue_defers.last().unwrap_or(&self.defers.len());
                self.unwind_defers(d)?;
                self.asm.jmp(l);
                Ok(())
            }
            Stmt::Defer(inner) => {
                if let Some(top) = self.defers.last_mut() {
                    top.push((**inner).clone());
                }
                Ok(())
            }
            Stmt::Expr(e) => {
                self.expr(e)?;
                Ok(())
            }
            Stmt::Block(b) => self.stmts(b),
            Stmt::Asm(raw) => self.emit_raw(raw),
            Stmt::Line(n) => {
                self.cur_line = *n;
                self.asm.mark_line(*n);
                Ok(())
            }
            Stmt::Func(_) | Stmt::Struct(_) | Stmt::Enum(_) => Ok(()),
        }
    }

    fn do_while(&mut self, body: &[Stmt], cond: &Expr) -> Result<(), String> {
        let top = self.asm.label();
        let cont = self.asm.label();
        let end = self.asm.label();
        self.asm.bind(top);
        self.breaks.push(end);
        self.continues.push(cont);
        self.break_defers.push(self.defers.len());
        self.continue_defers.push(self.defers.len());
        let r = self.stmts(body);
        self.break_defers.pop();
        self.continue_defers.pop();
        self.breaks.pop();
        self.continues.pop();
        r?;
        self.asm.bind(cont);
        self.jump_if_false(cond, end)?;
        self.asm.jmp(top);
        self.asm.bind(end);
        Ok(())
    }

    fn switch_stmt(&mut self, subject: &Expr, cases: &[SwitchCase]) -> Result<(), String> {
        let st = self.type_of(subject)?;
        if matches!(st, Type::Float) {
            return Err("switch on a floating-point value is not supported".into());
        }
        let subj_slot = self.alloc(8);
        self.expr(subject)?;
        self.store_slot(subj_slot, &st)?;

        let end = self.asm.label();
        let labels: Vec<u32> = cases.iter().map(|_| self.asm.label()).collect();
        let default = cases
            .iter()
            .position(|c| c.value.is_none())
            .map(|i| labels[i])
            .unwrap_or(end);

        for (i, c) in cases.iter().enumerate() {
            let Some(value) = &c.value else { continue };
            let vt = self.expr(value)?;
            self.coerce_to(&vt, &st)?;
            self.asm.mov_rr(RDX, RAX);
            self.load_slot_gpr(subj_slot, &st, RAX)?;
            self.asm.cmp_rr(RAX, RDX);
            self.asm.jcc(CC_E, labels[i]);
        }
        self.asm.jmp(default);

        for (i, c) in cases.iter().enumerate() {
            self.asm.bind(labels[i]);
            self.breaks.push(end);
            self.break_defers.push(self.defers.len());
            let r = self.stmts(&c.body);
            self.break_defers.pop();
            self.breaks.pop();
            r?;
        }
        self.asm.bind(end);
        Ok(())
    }

    fn for_loop(
        &mut self,
        init: &Stmt,
        cond: &Expr,
        update: &Stmt,
        body: &[Stmt],
    ) -> Result<(), String> {
        self.scopes.push(Vec::new());
        let mut err = None;
        if let Err(e) = self.stmt(init) {
            err = Some(e);
        }
        if err.is_none() {
            let top = self.asm.label();
            let upd = self.asm.label();
            let end = self.asm.label();
            self.asm.bind(top);
            let r = (|| -> Result<(), String> {
                self.jump_if_false(cond, end)?;
                self.breaks.push(end);
                self.continues.push(upd);
                self.break_defers.push(self.defers.len());
                self.continue_defers.push(self.defers.len());
                let r = self.stmts(body);
                self.break_defers.pop();
                self.continue_defers.pop();
                self.breaks.pop();
                self.continues.pop();
                r?;
                self.asm.bind(upd);
                self.stmt(update)?;
                self.asm.jmp(top);
                self.asm.bind(end);
                Ok(())
            })();
            if let Err(e) = r {
                err = Some(e);
            }
        }
        self.scopes.pop();
        match err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn emit_raw(&mut self, raw: &str) -> Result<(), String> {
        // `asm { ... }` accepts both raw hex bytes (the original syntax) and a
        // small textual assembler.  Locals and globals are visible by name.
        let mut locals: HashMap<String, i32> = HashMap::new();
        for scope in self.scopes.iter() {
            for (n, _, off) in scope.iter() {
                locals.insert(n.clone(), -(*off as i32));
            }
        }
        let mut globals: HashMap<String, u32> = HashMap::new();
        for (n, (_, off)) in self.globals.iter() {
            globals.insert(n.clone(), *off);
        }
        let ctx = crate::inline_asm::Ctx {
            locals: &locals,
            globals: &globals,
            fns: &self.fn_labels,
        };
        crate::inline_asm::assemble(raw, &mut self.asm, &ctx)
    }

    // ---------------- expressions ----------------

    fn type_of(&self, e: &Expr) -> Result<Type, String> {
        match e {
            Expr::Int(_) => Ok(Type::Int),
            Expr::Float(_) => Ok(Type::Float),
            Expr::Str(_) => Ok(Type::String),
            Expr::Char(_) => Ok(Type::Char),
            Expr::Bool(_) => Ok(Type::Bool),
            Expr::Null => Ok(Type::Ptr(Box::new(Type::Void))),
            Expr::Ident(n) => {
                if let Some((t, _)) = self.find_local(n) {
                    Ok(t)
                } else if let Some((t, _)) = self.globals.get(n) {
                    Ok(t.clone())
                } else {
                    Err(format!("undefined variable '{}'", n))
                }
            }
            Expr::Binary(op, l, r) => match op {
                BinOp::And
                | BinOp::Or
                | BinOp::Lt
                | BinOp::Gt
                | BinOp::Le
                | BinOp::Ge
                | BinOp::Eq
                | BinOp::Ne => Ok(Type::Bool),
                _ => {
                    let lt = self.type_of(l)?;
                    let rt = self.type_of(r)?;
                    if is_ptr(&lt) {
                        Ok(lt)
                    } else if is_ptr(&rt) && *op == BinOp::Add {
                        Ok(rt)
                    } else if *op == BinOp::Add && lt == Type::String && rt == Type::String {
                        Ok(Type::String)
                    } else if lt == Type::Float || rt == Type::Float {
                        Ok(Type::Float)
                    } else {
                        Ok(Type::Int)
                    }
                }
            },
            Expr::Unary(op, x) => match op {
                UnOp::Neg => self.type_of(x),
                UnOp::Not => Ok(Type::Bool),
                UnOp::BitNot => Ok(Type::Int),
                UnOp::Deref => pointee(&self.type_of(x)?),
                UnOp::AddrOf => Ok(Type::Ptr(Box::new(self.type_of(x)?))),
            },
            Expr::Call(name, args) => self.call_type(name, args),
            Expr::ArrayLit(elems) => {
                let elem = match elems.first() {
                    Some(e) => self.type_of(e)?,
                    None => Type::Int,
                };
                Ok(Type::Array(Box::new(elem), elems.len()))
            }
            Expr::StructLit(name, _) => Ok(Type::Named(name.clone())),
            Expr::Index(b, _) => match self.type_of(b)? {
                Type::Array(e, _) => Ok(*e),
                Type::Ptr(e) => Ok(*e),
                Type::String => Ok(Type::Char),
                t => Err(format!("cannot index type '{}'", t.display())),
            },
            Expr::Member(o, f) | Expr::Arrow(o, f) => {
                let ot = self.type_of(o)?;
                let s = match &ot {
                    Type::Named(s) => s.clone(),
                    Type::Ptr(inner) => match &**inner {
                        Type::Named(s) => s.clone(),
                        _ => return Err(format!("type '{}' has no fields", ot.display())),
                    },
                    _ => return Err(format!("type '{}' has no fields", ot.display())),
                };
                Ok(self.field_info(&s, f)?.1)
            }
            Expr::Assign(_, v) | Expr::AssignLValue(_, v) => self.type_of(v),
            Expr::AssignOp(lv, _, _) => self.type_of(lv),
            Expr::IncDec(x, _, _) => self.type_of(x),
            Expr::Cast(t, _) => Ok(t.clone()),
            Expr::Sizeof(_) | Expr::SizeofExpr(_) => Ok(Type::Int),
        }
    }

    fn sizeof_type(&self, e: &Expr) -> Result<Type, String> {
        if let Expr::Ident(n) = e {
            if self.find_local(n).is_none()
                && !self.globals.contains_key(n)
                && self.structs.contains_key(n)
            {
                return Ok(Type::Named(n.clone()));
            }
        }
        self.type_of(e)
    }

    fn expr(&mut self, e: &Expr) -> Result<Type, String> {
        match e {
            Expr::Int(v) => {
                self.asm.mov_imm64(RAX, *v);
                Ok(Type::Int)
            }
            Expr::Float(v) => {
                let o = self.intern_f64(*v);
                self.asm.movsd_xmm_rip(XMM0, Fixup::Rdata(o));
                Ok(Type::Float)
            }
            Expr::Str(s) => {
                let o = self.intern(s)?;
                self.asm.lea_rip(RAX, Fixup::Rdata(o));
                Ok(Type::String)
            }
            Expr::Char(c) => {
                self.asm.mov_imm64(RAX, *c as i64);
                Ok(Type::Char)
            }
            Expr::Bool(b) => {
                self.asm.mov_imm64(RAX, *b as i64);
                Ok(Type::Bool)
            }
            Expr::Null => {
                self.asm.mov_imm64(RAX, 0);
                Ok(Type::Ptr(Box::new(Type::Void)))
            }
            Expr::Ident(name) => {
                if let Some((t, off)) = self.find_local(name) {
                    let d = -(off as i32);
                    if matches!(t, Type::Float) {
                        self.asm.movsd_xmm_mem(XMM0, RBP, d);
                    } else {
                        match self.size_of(&t)? {
                            1 => self.asm.load8zx(RAX, RBP, d),
                            2 => self.asm.load16zx(RAX, RBP, d),
                            4 => self.asm.load32(RAX, RBP, d),
                            n if n > 8 => self.asm.lea(RAX, RBP, d),
                            _ => self.asm.load(RAX, RBP, d),
                        }
                    }
                    Ok(t)
                } else if let Some((t, off)) = self.globals.get(name).cloned() {
                    let fix = Fixup::Data(off);
                    if matches!(t, Type::Float) {
                        self.asm.movsd_xmm_rip(XMM0, fix);
                    } else if self.size_of(&t)? == 1 {
                        self.asm.load8zx_rip(RAX, fix);
                    } else {
                        self.asm.load_rip(RAX, fix);
                    }
                    Ok(t)
                } else {
                    Err(format!("undefined variable '{}'", name))
                }
            }
            Expr::Binary(op, l, r) => self.binary(*op, l, r),
            Expr::Unary(op, x) => self.unary(*op, x),
            Expr::Call(name, args) => self.call(name, args),
            Expr::ArrayLit(elems) => {
                let elem = match elems.first() {
                    Some(e) => self.type_of(e)?,
                    None => Type::Int,
                };
                let esz = self.size_of(&elem)?;
                let total = esz * elems.len();
                let off = self.alloc(total.max(1));
                self.zero_slot(off, total)?;
                for (i, e) in elems.iter().enumerate() {
                    let et = self.expr(e)?;
                    self.coerce_to(&et, &elem)?;
                    if self.is_aggregate(&elem) {
                        self.asm.mov_rr(RSI, RAX);
                        self.asm.lea(RDI, RBP, -(off as i32));
                        if i != 0 {
                            self.asm.add_imm32(RDI, (i * esz) as i32);
                        }
                        self.asm.mov_imm64(RCX, esz as i64);
                        self.asm.rep_movsb();
                    } else {
                        self.asm.lea(RDI, RBP, -(off as i32));
                        if matches!(elem, Type::Float) {
                            self.asm
                                .movsd_mem_xmm(RDI, (i * esz) as i32, XMM0);
                        } else {
                            let d = (i * esz) as i32;
                            match esz {
                                1 => self.asm.store8(RDI, d, RAX),
                                2 => self.asm.store16(RDI, d, RAX),
                                4 => self.asm.store32(RDI, d, RAX),
                                8 => self.asm.store(RDI, d, RAX),
                                n => {
                                    return Err(format!(
                                        "cannot initialise a {}-byte array element",
                                        n
                                    ))
                                }
                            }
                        }
                    }
                }
                self.asm.lea(RAX, RBP, -(off as i32));
                Ok(Type::Array(Box::new(elem), elems.len()))
            }
            Expr::StructLit(name, init) => {
                let (size, fields) = {
                    let si = self
                        .structs
                        .get(name)
                        .ok_or_else(|| format!("unknown struct '{}'", name))?;
                    (si.size, si.fields.clone())
                };
                let off = self.alloc(size.max(1));
                self.zero_slot(off, size)?;
                for (fname, e) in init {
                    let (fo, ft) = fields
                        .iter()
                        .find(|(n, _, _)| n == fname)
                        .map(|(_, t, o)| (*o, t.clone()))
                        .ok_or_else(|| format!("struct '{}' has no field '{}'", name, fname))?;
                    let et = self.expr(e)?;
                    self.coerce_to(&et, &ft)?;
                    if self.is_aggregate(&ft) {
                        let fsz = self.size_of(&ft)?;
                        self.asm.mov_rr(RSI, RAX);
                        self.asm.lea(RDI, RBP, -(off as i32));
                        if fo != 0 {
                            self.asm.add_imm32(RDI, fo as i32);
                        }
                        self.asm.mov_imm64(RCX, fsz as i64);
                        self.asm.rep_movsb();
                    } else {
                        self.asm.lea(RDI, RBP, -(off as i32));
                        if matches!(ft, Type::Float) {
                            self.asm.movsd_mem_xmm(RDI, fo as i32, XMM0);
                        } else {
                            match self.size_of(&ft)? {
                                1 => self.asm.store8(RDI, fo as i32, RAX),
                                2 => self.asm.store16(RDI, fo as i32, RAX),
                                4 => self.asm.store32(RDI, fo as i32, RAX),
                                8 => self.asm.store(RDI, fo as i32, RAX),
                                n => {
                                    return Err(format!(
                                        "cannot initialise a {}-byte struct field",
                                        n
                                    ))
                                }
                            }
                        }
                    }
                }
                self.asm.lea(RAX, RBP, -(off as i32));
                Ok(Type::Named(name.clone()))
            }
            Expr::Index(_, _) | Expr::Member(_, _) | Expr::Arrow(_, _) => {
                let t = self.addr(e)?;
                self.load_at_rax(&t)?;
                Ok(t)
            }
            Expr::Assign(name, v) => {
                if let Some((t, off)) = self.find_local(name) {
                    let vt = self.expr(v)?;
                    self.coerce_to(&vt, &t)?;
                    self.store_slot(off, &t)?;
                    Ok(t)
                } else if let Some((t, off)) = self.globals.get(name).cloned() {
                    let vt = self.expr(v)?;
                    self.coerce_to(&vt, &t)?;
                    self.store_global(off, &t)?;
                    Ok(t)
                } else {
                    Err(format!("assignment to undefined variable '{}'", name))
                }
            }
            Expr::AssignLValue(lv, v) => {
                let t = self.addr(lv)?;
                self.asm.push_r(RAX);
                self.depth += 8;
                let vt = self.expr(v)?;
                self.asm.pop_r(RCX);
                self.depth -= 8;
                self.coerce_to(&vt, &t)?;
                if matches!(t, Type::Float) {
                    self.asm.movsd_mem_xmm(RCX, 0, XMM0);
                    return Ok(t);
                }
                match self.size_of(&t)? {
                    1 => self.asm.store8(RCX, 0, RAX),
                    8 => self.asm.store(RCX, 0, RAX),
                    n => return Err(format!("cannot assign a {}-byte aggregate", n)),
                }
                Ok(t)
            }
            Expr::AssignOp(lv, op, rhs) => self.compound_assign(lv, *op, rhs, false),
            Expr::IncDec(lv, delta, postfix) => {
                let one = if *delta > 0 {
                    Expr::Int(1)
                } else {
                    Expr::Int(-1)
                };
                self.compound_assign(lv, BinOp::Add, &one, *postfix)
            }
            Expr::Cast(t, x) => {
                let st = self.expr(x)?;
                let from_f = matches!(st, Type::Float);
                let to_f = matches!(t, Type::Float);
                if to_f && !from_f {
                    self.asm.cvtsi2sd(XMM0, RAX);
                } else if from_f && !to_f {
                    self.asm.cvttsd2si(RAX, XMM0);
                }
                Ok(t.clone())
            }
            Expr::Sizeof(t) => {
                let s = self.size_of(t)?;
                self.asm.mov_imm64(RAX, s as i64);
                Ok(Type::Int)
            }
            Expr::SizeofExpr(x) => {
                let t = self.sizeof_type(x)?;
                let s = self.size_of(&t)?;
                self.asm.mov_imm64(RAX, s as i64);
                Ok(Type::Int)
            }
        }
    }

    fn scale(&mut self, reg: u8, t: &Type) -> Result<(), String> {
        let esz = self.size_of(&pointee(t)?)? as i64;
        if esz > 1 {
            self.asm.mov_imm64(RCX, esz);
            self.asm.imul_rr(reg, RCX);
        }
        Ok(())
    }

    fn binary(&mut self, op: BinOp, l: &Expr, r: &Expr) -> Result<Type, String> {
        match op {
            BinOp::And => {
                let f = self.asm.label();
                let end = self.asm.label();
                self.expr(l)?;
                self.asm.test_rr(RAX, RAX);
                self.asm.jcc(CC_E, f);
                self.expr(r)?;
                self.asm.test_rr(RAX, RAX);
                self.asm.jcc(CC_E, f);
                self.asm.mov_imm64(RAX, 1);
                self.asm.jmp(end);
                self.asm.bind(f);
                self.asm.mov_imm64(RAX, 0);
                self.asm.bind(end);
                Ok(Type::Bool)
            }
            BinOp::Or => {
                let t = self.asm.label();
                let end = self.asm.label();
                self.expr(l)?;
                self.asm.test_rr(RAX, RAX);
                self.asm.jcc(CC_NE, t);
                self.expr(r)?;
                self.asm.test_rr(RAX, RAX);
                self.asm.jcc(CC_NE, t);
                self.asm.mov_imm64(RAX, 0);
                self.asm.jmp(end);
                self.asm.bind(t);
                self.asm.mov_imm64(RAX, 1);
                self.asm.bind(end);
                Ok(Type::Bool)
            }
            _ => self.binary_arith(op, l, r),
        }
    }

    /// Evaluate a condition and jump to `target` when it is false.
    /// Floats compare against 0.0; NaN counts as true (C semantics).
    fn jump_if_false(&mut self, cond: &Expr, target: u32) -> Result<(), String> {
        let t = self.expr(cond)?;
        if matches!(t, Type::Float) {
            self.asm.xorpd(XMM1, XMM1);
            self.asm.ucomisd(XMM0, XMM1);
            let truthy = self.asm.label();
            self.asm.jcc(CC_P, truthy);
            self.asm.jcc(CC_E, target);
            self.asm.bind(truthy);
        } else {
            self.asm.test_rr(RAX, RAX);
            self.asm.jcc(CC_E, target);
        }
        Ok(())
    }

    fn binary_arith(&mut self, op: BinOp, l: &Expr, r: &Expr) -> Result<Type, String> {
        let lt0 = self.type_of(l)?;
        let rt0 = self.type_of(r)?;
        if matches!(lt0, Type::Float) || matches!(rt0, Type::Float) {
            return self.binary_float(op, l, r, &lt0, &rt0);
        }
        let lt = self.expr(l)?;
        self.asm.push_r(RAX);
        self.depth += 8;
        let rt = self.expr(r)?;
        self.asm.mov_rr(RDX, RAX);
        self.asm.pop_r(RAX);
        self.depth -= 8;
        self.binary_int_regs(op, &lt, &rt)
    }

    /// Apply an integer/pointer operator with the left value in RAX and the
    /// right value in RDX.
    fn binary_int_regs(&mut self, op: BinOp, lt: &Type, rt: &Type) -> Result<Type, String> {
        let lt = lt.clone();
        let rt = rt.clone();
        match op {
            BinOp::Add => {
                if is_ptr(&lt) && !is_ptr(&rt) {
                    self.scale(RDX, &lt)?;
                    self.asm.add_rr(RAX, RDX);
                    Ok(lt)
                } else if is_ptr(&rt) && !is_ptr(&lt) {
                    self.scale(RAX, &rt)?;
                    self.asm.add_rr(RAX, RDX);
                    Ok(rt)
                } else if matches!(lt, Type::String) && matches!(rt, Type::String) {
                    self.asm.mov_rr(RCX, RAX);
                    self.call_rt("bs_str_cat")?;
                    Ok(Type::String)
                } else {
                    self.asm.add_rr(RAX, RDX);
                    Ok(Type::Int)
                }
            }
            BinOp::Sub => {
                if is_ptr(&lt) && !is_ptr(&rt) {
                    self.scale(RDX, &lt)?;
                }
                self.asm.sub_rr(RAX, RDX);
                Ok(if is_ptr(&lt) { lt } else { Type::Int })
            }
            BinOp::Mul => {
                self.asm.imul_rr(RAX, RDX);
                Ok(Type::Int)
            }
            BinOp::Div | BinOp::Mod => {
                let unsigned = matches!(lt, Type::UInt)
                    || matches!(rt, Type::UInt)
                    || is_ptr(&lt)
                    || is_ptr(&rt);
                self.asm.mov_rr(RCX, RDX);
                if unsigned {
                    self.asm.xor_rr(RDX, RDX);
                    self.asm.div_r(RCX);
                } else {
                    self.asm.cqo();
                    self.asm.idiv_r(RCX);
                }
                if op == BinOp::Mod {
                    self.asm.mov_rr(RAX, RDX);
                }
                Ok(Type::Int)
            }
            BinOp::BitAnd => {
                self.asm.and_rr(RAX, RDX);
                Ok(Type::Int)
            }
            BinOp::BitOr => {
                self.asm.or_rr(RAX, RDX);
                Ok(Type::Int)
            }
            BinOp::BitXor => {
                self.asm.xor_rr(RAX, RDX);
                Ok(Type::Int)
            }
            BinOp::Shl => {
                self.asm.mov_rr(RCX, RDX);
                self.asm.shl_cl(RAX);
                Ok(Type::Int)
            }
            BinOp::Shr => {
                self.asm.mov_rr(RCX, RDX);
                if matches!(lt, Type::UInt) {
                    self.asm.shr_cl(RAX);
                } else {
                    self.asm.sar_cl(RAX);
                }
                Ok(Type::Int)
            }
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::Eq | BinOp::Ne => {
                self.asm.cmp_rr(RAX, RDX);
                let unsigned = matches!(lt, Type::UInt) || is_ptr(&lt);
                let cc = match op {
                    BinOp::Eq => CC_E,
                    BinOp::Ne => CC_NE,
                    BinOp::Lt => {
                        if unsigned {
                            CC_B
                        } else {
                            CC_L
                        }
                    }
                    BinOp::Gt => {
                        if unsigned {
                            CC_A
                        } else {
                            CC_G
                        }
                    }
                    BinOp::Le => {
                        if unsigned {
                            CC_BE
                        } else {
                            CC_LE
                        }
                    }
                    _ => {
                        if unsigned {
                            CC_AE
                        } else {
                            CC_GE
                        }
                    }
                };
                self.asm.setcc(cc);
                self.asm.movzx_rr8(RAX, RAX);
                Ok(Type::Bool)
            }
            _ => Err(format!("operator '{}' is not supported", op.c())),
        }
    }

    /// Convert the value currently in RAX (integer) or XMM0 (float) so that it
    /// matches the representation of `to`.
    fn coerce_to(&mut self, from: &Type, to: &Type) -> Result<(), String> {
        let ff = matches!(from, Type::Float);
        let tf = matches!(to, Type::Float);
        if tf && !ff {
            self.asm.cvtsi2sd(XMM0, RAX);
        } else if ff && !tf {
            self.asm.cvttsd2si(RAX, XMM0);
        }
        Ok(())
    }

    /// Evaluate `e` and leave a `double` in XMM0 (ints are converted).
    fn to_xmm0(&mut self, e: &Expr) -> Result<Type, String> {
        let t = self.expr(e)?;
        if !matches!(t, Type::Float) {
            self.asm.cvtsi2sd(XMM0, RAX);
        }
        Ok(t)
    }

    /// Floating-point arithmetic and comparisons; result in XMM0 (or RAX for bool).
    fn binary_float(
        &mut self,
        op: BinOp,
        l: &Expr,
        r: &Expr,
        lt0: &Type,
        rt0: &Type,
    ) -> Result<Type, String> {
        if matches!(
            op,
            BinOp::BitAnd
                | BinOp::BitOr
                | BinOp::BitXor
                | BinOp::Shl
                | BinOp::Shr
                | BinOp::Mod
        ) {
            return Err(format!(
                "operator '{}' is not defined for floating-point values",
                op.c()
            ));
        }

        self.to_xmm0(l)?;
        self.asm.sub_rsp(8);
        self.depth += 8;
        self.asm.movsd_mem_xmm(RSP, 0, XMM0);
        self.to_xmm0(r)?;
        self.asm.movsd_xmm_xmm(XMM1, XMM0);
        self.asm.movsd_xmm_mem(XMM0, RSP, 0);
        self.asm.add_rsp(8);
        self.depth -= 8;

        let _ = (lt0, rt0);
        self.binary_float_regs(op)
    }

    /// Apply a floating-point operator with the left value in XMM0 and the
    /// right value in XMM1.
    fn binary_float_regs(&mut self, op: BinOp) -> Result<Type, String> {
        match op {
            BinOp::Add => {
                self.asm.addsd(XMM0, XMM1);
                Ok(Type::Float)
            }
            BinOp::Sub => {
                self.asm.subsd(XMM0, XMM1);
                Ok(Type::Float)
            }
            BinOp::Mul => {
                self.asm.mulsd(XMM0, XMM1);
                Ok(Type::Float)
            }
            BinOp::Div => {
                self.asm.divsd(XMM0, XMM1);
                Ok(Type::Float)
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
                self.asm.ucomisd(XMM0, XMM1);
                let cc = match op {
                    BinOp::Eq => CC_E,
                    BinOp::Ne => CC_NE,
                    // ucomisd: CF=1 when left < right, ZF=1 when equal
                    BinOp::Lt => CC_B,
                    BinOp::Le => CC_BE,
                    BinOp::Gt => CC_A,
                    _ => CC_AE,
                };
                self.asm.setcc(cc);
                self.asm.movzx_rr8(RAX, RAX);
                Ok(Type::Bool)
            }
            _ => Err(format!("operator '{}' is not supported", op.c())),
        }
    }

    fn unary(&mut self, op: UnOp, x: &Expr) -> Result<Type, String> {
        match op {
            UnOp::Neg => {
                let t = self.expr(x)?;
                if matches!(t, Type::Float) {
                    // flip the sign bit: xmm0 -> rax, xor 0x8000000000000000, back
                    self.asm.movq_r64_xmm(RAX, XMM0);
                    self.asm.mov_imm64(RCX, i64::MIN);
                    self.asm.xor_rr(RAX, RCX);
                    self.asm.movq_xmm_r64(XMM0, RAX);
                } else {
                    self.asm.neg_r(RAX);
                }
                Ok(t)
            }
            UnOp::Not => {
                let t = self.expr(x)?;
                if matches!(t, Type::Float) {
                    self.asm.xorpd(XMM1, XMM1);
                    self.asm.ucomisd(XMM0, XMM1);
                    self.asm.setcc(CC_E);
                    let not_nan = self.asm.label();
                    self.asm.jcc(CC_NP, not_nan);
                    self.asm.mov_imm64(RAX, 0); // NaN is truthy -> !NaN == false
                    self.asm.bind(not_nan);
                } else {
                    self.asm.test_rr(RAX, RAX);
                    self.asm.setcc(CC_E);
                }
                self.asm.movzx_rr8(RAX, RAX);
                Ok(Type::Bool)
            }
            UnOp::BitNot => {
                self.expr(x)?;
                self.asm.not_r(RAX);
                Ok(Type::Int)
            }
            UnOp::Deref => {
                let p = pointee(&self.type_of(x)?)?;
                self.expr(x)?;
                self.load_at_rax(&p)?;
                Ok(p)
            }
            UnOp::AddrOf => {
                let t = self.addr(x)?;
                Ok(Type::Ptr(Box::new(t)))
            }
        }
    }

    fn load_at_rax(&mut self, t: &Type) -> Result<(), String> {
        if matches!(t, Type::Float) {
            self.asm.movsd_xmm_mem(XMM0, RAX, 0);
            return Ok(());
        }
        match self.size_of(t)? {
            1 => self.asm.load8zx(RAX, RAX, 0),
            2 => self.asm.load16zx(RAX, RAX, 0),
            4 => self.asm.load32(RAX, RAX, 0),
            8 => self.asm.load(RAX, RAX, 0),
            _ => {}
        }
        Ok(())
    }

    fn addr(&mut self, e: &Expr) -> Result<Type, String> {
        match e {
            Expr::Ident(name) => {
                if let Some((t, off)) = self.find_local(name) {
                    self.asm.lea(RAX, RBP, -(off as i32));
                    Ok(t)
                } else if let Some((t, off)) = self.globals.get(name).cloned() {
                    self.asm.lea_rip(RAX, Fixup::Data(off));
                    Ok(t)
                } else {
                    Err(format!("undefined variable '{}'", name))
                }
            }
            Expr::Unary(UnOp::Deref, x) => {
                let p = pointee(&self.type_of(x)?)?;
                self.expr(x)?;
                Ok(p)
            }
            Expr::Member(obj, field) => {
                let ot = self.type_of(obj)?;
                match &ot {
                    Type::Named(s) => {
                        let (fo, ft) = self.field_info(s, field)?;
                        self.addr(obj)?;
                        if fo != 0 {
                            self.asm.add_imm32(RAX, fo as i32);
                        }
                        Ok(ft)
                    }
                    Type::Ptr(inner) => {
                        let s = match &**inner {
                            Type::Named(s) => s.clone(),
                            _ => return Err(format!("type '{}' has no fields", ot.display())),
                        };
                        let (fo, ft) = self.field_info(&s, field)?;
                        self.expr(obj)?;
                        if fo != 0 {
                            self.asm.add_imm32(RAX, fo as i32);
                        }
                        Ok(ft)
                    }
                    _ => Err(format!("type '{}' has no fields", ot.display())),
                }
            }
            Expr::Arrow(p, field) => {
                let inner = pointee(&self.type_of(p)?)?;
                let s = match &inner {
                    Type::Named(s) => s.clone(),
                    _ => return Err(format!("type '{}' has no fields", inner.display())),
                };
                let (fo, ft) = self.field_info(&s, field)?;
                self.expr(p)?;
                if fo != 0 {
                    self.asm.add_imm32(RAX, fo as i32);
                }
                Ok(ft)
            }
            Expr::Index(base, idx) => {
                let bt = self.type_of(base)?;
                let (elem, is_arr) = match &bt {
                    Type::Array(e, _) => ((**e).clone(), true),
                    Type::Ptr(e) => ((**e).clone(), false),
                    Type::String => (Type::Char, false),
                    _ => return Err(format!("cannot index type '{}'", bt.display())),
                };
                if is_arr {
                    self.addr(base)?;
                } else {
                    self.expr(base)?;
                }
                self.asm.push_r(RAX);
                self.depth += 8;
                self.expr(idx)?;
                let esz = self.size_of(&elem)? as i64;
                if esz > 1 {
                    self.asm.mov_imm64(RCX, esz);
                    self.asm.imul_rr(RAX, RCX);
                }
                self.asm.pop_r(RCX);
                self.depth -= 8;
                self.asm.add_rr(RAX, RCX);
                Ok(elem)
            }
            _ => Err("expression is not assignable".into()),
        }
    }

    // ---------------- calls and printing ----------------

    fn call_rt(&mut self, name: &str) -> Result<(), String> {
        let pad = if (self.depth / 8) % 2 == 1 { 8u32 } else { 0 };
        if pad != 0 {
            self.asm.sub_rsp(8);
            self.depth += 8;
        }
        let l = *self
            .rt
            .get(name)
            .ok_or_else(|| format!("internal: missing runtime '{}'", name))?;
        self.asm.call_rel(l);
        if pad != 0 {
            self.asm.add_rsp(8);
            self.depth -= 8;
        }
        Ok(())
    }

    fn print_newline(&mut self) -> Result<(), String> {
        let o = self.intern("\n")?;
        self.asm.lea_rip(RCX, Fixup::Rdata(o));
        self.asm.mov_imm64(RDX, 1);
        self.call_rt("bs_write")
    }

    fn print_value(&mut self, t: &Type) -> Result<(), String> {
        match t {
            Type::String => {
                self.asm.mov_rr(RCX, RAX);
                self.call_rt("bs_print_str")
            }
            Type::Int => {
                self.asm.mov_rr(RCX, RAX);
                self.call_rt("bs_print_int")
            }
            Type::UInt | Type::Byte => {
                self.asm.mov_rr(RCX, RAX);
                self.call_rt("bs_print_uint")
            }
            Type::Char => {
                self.asm.store_rip8(RAX, Fixup::Data(D_CHARBUF));
                self.asm.lea_rip(RCX, Fixup::Data(D_CHARBUF));
                self.asm.mov_imm64(RDX, 1);
                self.call_rt("bs_write")
            }
            Type::Bool => {
                let is_true = self.asm.label();
                let go = self.asm.label();
                self.asm.test_rr(RAX, RAX);
                self.asm.jcc(CC_NE, is_true);
                let f = self.intern("false")?;
                self.asm.lea_rip(RCX, Fixup::Rdata(f));
                self.asm.jmp(go);
                self.asm.bind(is_true);
                let tr = self.intern("true")?;
                self.asm.lea_rip(RCX, Fixup::Rdata(tr));
                self.asm.bind(go);
                self.call_rt("bs_print_str")
            }
            Type::Ptr(_) | Type::Named(_) | Type::Array(_, _) => {
                self.asm.mov_rr(RCX, RAX);
                self.call_rt("bs_print_hex")
            }
            Type::Float => self.call_rt("bs_print_float"),
            Type::Void => Err("cannot print a void expression".into()),
        }
    }

    fn call(&mut self, name: &str, args: &[Expr]) -> Result<Type, String> {
        match name {
            "print" | "println" => {
                for a in args {
                    let t = self.expr(a)?;
                    self.print_value(&t)?;
                }
                self.print_newline()?;
                Ok(Type::Void)
            }
            "len" | "strlen" => {
                if args.len() != 1 {
                    return Err(format!("{}() expects 1 argument", name));
                }
                self.expr(&args[0])?;
                self.asm.mov_rr(RCX, RAX);
                self.call_rt("bs_strlen")?;
                Ok(Type::Int)
            }
            "malloc" => {
                if args.len() != 1 {
                    return Err("malloc() expects 1 argument".into());
                }
                self.expr(&args[0])?;
                self.asm.mov_rr(RCX, RAX);
                self.call_rt("bs_malloc")?;
                Ok(Type::Ptr(Box::new(Type::Void)))
            }
            "free" => {
                if args.len() != 1 {
                    return Err("free() expects 1 argument".into());
                }
                self.expr(&args[0])?;
                self.asm.mov_rr(RCX, RAX);
                self.call_rt("bs_free")?;
                Ok(Type::Void)
            }
            "memcpy" | "memset" => {
                self.expect_nargs(name, args, 3)?;
                self.args_to_regs(args, &[RCX, RDX, R8])?;
                let helper = if name == "memcpy" { "bs_memcpy" } else { "bs_memset" };
                self.call_rt(helper)?;
                Ok(Type::Ptr(Box::new(Type::Void)))
            }
            "memcmp" | "strcmp" => {
                self.expect_nargs(name, args, if name == "memcmp" { 3 } else { 2 })?;
                if name == "memcmp" {
                    self.args_to_regs(args, &[RCX, RDX, R8])?;
                    self.call_rt("bs_memcmp")?;
                } else {
                    self.args_to_regs(args, &[RCX, RDX])?;
                    self.call_rt("bs_strcmp")?;
                }
                Ok(Type::Int)
            }
            "strcpy" => {
                self.expect_nargs(name, args, 2)?;
                self.args_to_regs(args, &[RCX, RDX])?;
                self.call_rt("bs_strcpy")?;
                Ok(Type::String)
            }
            "to_int" => {
                if args.len() != 1 {
                    return Err("to_int() expects 1 argument".into());
                }
                let t = self.expr(&args[0])?;
                if matches!(t, Type::Float) {
                    self.asm.cvttsd2si(RAX, XMM0);
                }
                Ok(Type::Int)
            }
            "to_float" => {
                if args.len() != 1 {
                    return Err("to_float() expects 1 argument".into());
                }
                let t = self.expr(&args[0])?;
                if !matches!(t, Type::Float) {
                    self.asm.cvtsi2sd(XMM0, RAX);
                }
                Ok(Type::Float)
            }
            "read_str" => {
                if !args.is_empty() {
                    return Err("read_str() takes no arguments".into());
                }
                self.call_rt("bs_read_alloc")?;
                Ok(Type::String)
            }
            "read_int" => {
                if !args.is_empty() {
                    return Err("read_int() takes no arguments".into());
                }
                self.call_rt("bs_read_int")?;
                Ok(Type::Int)
            }
            "read_char" => {
                if !args.is_empty() {
                    return Err("read_char() takes no arguments".into());
                }
                self.asm.lea_rip(RCX, Fixup::Data(D_INBUF));
                self.asm.mov_imm64(RDX, 2);
                self.call_rt("bs_read")?;
                self.asm.load8zx_rip(RAX, Fixup::Data(D_INBUF));
                Ok(Type::Char)
            }
            "argc" => {
                if !args.is_empty() {
                    return Err("argc() takes no arguments".into());
                }
                self.call_rt("bs_argc")?;
                Ok(Type::Int)
            }
            "argv" => {
                if args.len() != 1 {
                    return Err("argv() expects 1 argument".into());
                }
                self.expr(&args[0])?;
                self.asm.mov_rr(RCX, RAX);
                self.call_rt("bs_argv")?;
                Ok(Type::String)
            }
            "va_int" | "va_float" => {
                if !self.cur_variadic {
                    return Err(format!(
                        "{}() is only available inside a variadic function",
                        name
                    ));
                }
                self.expect_nargs(name, args, 1)?;
                let t = self.expr(&args[0])?;
                self.coerce_to(&t, &Type::Int)?;
                // Positional argument array: [rbp + 16 + 8*index].
                self.asm.shl_imm(RAX, 3);
                self.asm.emit_mem_sib(&[0x8D], true, RCX, RBP, RAX, 1, 16);
                if name == "va_int" {
                    self.asm.load(RAX, RCX, 0);
                    Ok(Type::Int)
                } else {
                    self.asm.movsd_xmm_mem(XMM0, RCX, 0);
                    Ok(Type::Float)
                }
            }
            "open" => {
                self.expect_nargs(name, args, 2)?;
                self.args_to_regs(args, &[RCX, RDX])?;
                self.call_rt("bs_open")?;
                Ok(Type::Ptr(Box::new(Type::Void)))
            }
            "read" => {
                self.expect_nargs(name, args, 3)?;
                self.args_to_regs(args, &[RCX, RDX, R8])?;
                self.call_rt("bs_file_read")?;
                Ok(Type::Int)
            }
            "write" => {
                self.expect_nargs(name, args, 3)?;
                self.args_to_regs(args, &[RCX, RDX, R8])?;
                self.call_rt("bs_file_write")?;
                Ok(Type::Int)
            }
            "close" => {
                self.expect_nargs(name, args, 1)?;
                self.args_to_regs(args, &[RCX])?;
                self.call_rt("bs_close")?;
                Ok(Type::Void)
            }
            "file_size" => {
                self.expect_nargs(name, args, 1)?;
                let t = self.expr(&args[0])?;
                if !matches!(t, Type::Int | Type::UInt | Type::Ptr(_)) {
                    return Err(format!(
                        "file_size() expects a file handle (*void or int), got {:?}",
                        t
                    ));
                }
                self.asm.mov_rr(RCX, RAX);
                self.call_rt("bs_file_size")?;
                Ok(Type::Int)
            }
            "exit" | "sleep_ms" => {
                self.expect_nargs(name, args, 1)?;
                self.args_to_regs(args, &[RCX])?;
                let helper = if name == "exit" { "bs_exit" } else { "bs_sleep_ms" };
                self.call_rt(helper)?;
                Ok(Type::Void)
            }
            "ticks_ms" => {
                self.expect_nargs(name, args, 0)?;
                self.call_rt("bs_ticks_ms")?;
                Ok(Type::Int)
            }
            "read_bytes" => {
                self.expect_nargs(name, args, 2)?;
                if !matches!(self.type_of(&args[0])?, Type::String) {
                    return Err("read_bytes() expects string path as 1st argument".into());
                }
                if !matches!(self.type_of(&args[1])?, Type::Ptr(_)) {
                    return Err("read_bytes() expects *int or null as 2nd argument".into());
                }
                self.args_to_regs(args, &[RCX, RDX])?;
                self.call_rt("bs_read_bytes")?;
                Ok(Type::Ptr(Box::new(Type::Byte)))
            }
            "read_file" => {
                self.expect_nargs(name, args, 1)?;
                let t = self.expr(&args[0])?;
                if !matches!(t, Type::String) {
                    return Err("read_file() expects a string path".into());
                }
                self.asm.mov_rr(RCX, RAX);
                self.call_rt("bs_read_file")?;
                Ok(Type::String)
            }
            "write_bytes" => {
                self.expect_nargs(name, args, 3)?;
                if !matches!(self.type_of(&args[0])?, Type::String) {
                    return Err("write_bytes() expects a string path as 1st argument".into());
                }
                self.args_to_regs(args, &[RCX, RDX, R8])?;
                self.call_rt("bs_write_bytes")?;
                Ok(Type::Bool)
            }
            "file_exists" | "delete_file" => {
                self.expect_nargs(name, args, 1)?;
                let t = self.expr(&args[0])?;
                if !matches!(t, Type::String) {
                    return Err(format!("{}() expects a string path", name));
                }
                self.asm.mov_rr(RCX, RAX);
                let helper = if name == "file_exists" { "bs_file_exists" } else { "bs_delete_file" };
                self.call_rt(helper)?;
                Ok(Type::Bool)
            }
            "exec" | "spawn" => {
                self.expect_nargs(name, args, 1)?;
                let t = self.expr(&args[0])?;
                if !matches!(t, Type::String) {
                    return Err(format!("{}() expects a string command", name));
                }
                self.asm.mov_rr(RCX, RAX);
                if name == "exec" {
                    self.call_rt("bs_exec")?;
                    Ok(Type::Int)
                } else {
                    self.call_rt("bs_spawn")?;
                    Ok(Type::Ptr(Box::new(Type::Void)))
                }
            }
            "wait" => {
                self.expect_nargs(name, args, 1)?;
                let t = self.expr(&args[0])?;
                if !matches!(t, Type::Int | Type::UInt | Type::Ptr(_)) {
                    return Err("wait() expects a process handle (*void or int)".into());
                }
                self.asm.mov_rr(RCX, RAX);
                self.call_rt("bs_wait")?;
                Ok(Type::Int)
            }
            "substr" => {
                self.expect_nargs(name, args, 3)?;
                if !matches!(self.type_of(&args[0])?, Type::String) {
                    return Err("substr() expects a string as 1st argument".into());
                }
                self.args_to_regs(args, &[RCX, RDX, R8])?;
                self.call_rt("bs_substr")?;
                Ok(Type::String)
            }
            "str_find" => {
                self.expect_nargs(name, args, 2)?;
                if !matches!(self.type_of(&args[0])?, Type::String)
                    || !matches!(self.type_of(&args[1])?, Type::String)
                {
                    return Err("str_find() expects two strings".into());
                }
                self.args_to_regs(args, &[RCX, RDX])?;
                self.call_rt("bs_str_find")?;
                Ok(Type::Int)
            }
            "getenv" => {
                self.expect_nargs(name, args, 1)?;
                let t = self.expr(&args[0])?;
                if !matches!(t, Type::String) {
                    return Err("getenv() expects a string variable name".into());
                }
                self.asm.mov_rr(RCX, RAX);
                self.call_rt("bs_getenv")?;
                Ok(Type::String)
            }
            "exe_path" => {
                self.expect_nargs(name, args, 0)?;
                self.call_rt("bs_exe_path")?;
                Ok(Type::String)
            }
            _ => self.call_user(name, args),
        }
    }

    fn expect_nargs(&self, name: &str, args: &[Expr], n: usize) -> Result<(), String> {
        if args.len() != n {
            return Err(format!(
                "{}() expects {} argument(s), got {}",
                name,
                n,
                args.len()
            ));
        }
        Ok(())
    }

    /// Evaluate `args` left-to-right, then load them into `regs`.
    fn args_to_regs(&mut self, args: &[Expr], regs: &[u8]) -> Result<(), String> {
        for a in args.iter().rev() {
            self.expr(a)?;
            self.asm.push_r(RAX);
            self.depth += 8;
        }
        for r in regs {
            self.asm.pop_r(*r);
            self.depth -= 8;
        }
        Ok(())
    }

    fn call_user(&mut self, name: &str, args: &[Expr]) -> Result<Type, String> {
        let f = self
            .fns
            .get(name)
            .cloned()
            .ok_or_else(|| format!("undefined function '{}'", name))?;
        if f.variadic && args.len() < f.params.len() {
            return Err(format!(
                "function '{}' expects at least {} argument(s), got {}",
                name,
                f.params.len(),
                args.len()
            ));
        }
        if !f.variadic && f.params.len() != args.len() {
            return Err(format!(
                "function '{}' expects {} argument(s), got {}",
                name,
                f.params.len(),
                args.len()
            ));
        }
        let lbl = *self.fn_labels.get(name).unwrap();

        // Argument classes come from the parameter types so the frame layout
        // matches the callee even when an argument is an int literal for a
        // float slot (or vice versa).
        let tys: Vec<Type> = args
            .iter()
            .enumerate()
            .map(|(i, _)| match f.params.get(i) {
                Some((_, pt)) => Ok(pt.clone()),
                None => self.type_of(&args[i]),
            })
            .collect::<Result<_, String>>()?;
        let n = args.len();
        let ret_sz = self.size_of(&f.ret)?;
        let ref_ret = self.is_aggregate(&f.ret) && ret_sz > 8;
        let ret_tmp = if ref_ret { Some(self.alloc(ret_sz)) } else { None };
        let pos0 = if ref_ret { 1 } else { 0 };
        let slots = abi_assign(&tys, pos0);
        let nstack = if f.variadic {
            (0..n).filter(|i| pos0 + *i >= 4).count()
        } else {
            slots
                .iter()
                .filter(|s| matches!(s, AbiSlot::Stack(_)))
                .count()
        };

        // Aggregates larger than 8 bytes are passed by reference: the caller
        // copies the value into the staging area and passes its address.
        let mut data_off = vec![0i32; n];
        let mut cursor = (n * 8) as i32;
        for (i, t) in tys.iter().enumerate() {
            let sz = self.size_of(t)?;
            if self.is_aggregate(t) && sz > 8 {
                data_off[i] = cursor;
                cursor += (((sz + 7) / 8) * 8) as i32;
            }
        }
        let staging = cursor as u32;
        let outgoing = 32 + (nstack as u32) * 8;
        let pad = {
            let total = self.depth as u32 + staging + outgoing;
            if total % 16 == 0 {
                0
            } else {
                16 - (total % 16)
            }
        };

        if pad != 0 {
            self.asm.sub_rsp(pad);
            self.depth += pad as usize;
        }
        self.asm.sub_rsp(staging);
        self.depth += staging as usize;

        // Evaluate left-to-right into the staging area. The storage class is
        // decided by the parameter type: a 5th+ float argument goes to the
        // stack, but must still be staged as a double (XMM0), not as an integer.
        for (i, (a, t)) in args.iter().zip(tys.iter()).enumerate() {
            let at = (i * 8) as i32;
            if matches!(t, Type::Float) {
                self.to_xmm0(a)?;
                self.asm.movsd_mem_xmm(RSP, at, XMM0);
            } else if self.is_aggregate(t) && self.size_of(t)? > 8 {
                self.expr(a)?;
                let doff = data_off[i];
                self.asm.mov_rr(RSI, RAX);
                self.asm.lea(RDI, RSP, doff);
                self.asm.mov_imm64(RCX, self.size_of(t)? as i64);
                self.asm.rep_movsb();
                self.asm.lea(RAX, RSP, doff);
                self.asm.store(RSP, at, RAX);
            } else {
                let vt = self.expr(a)?;
                self.coerce_to(&vt, t)?;
                self.asm.store(RSP, at, RAX);
            }
        }

        self.asm.sub_rsp(outgoing);
        self.depth += outgoing as usize;

        let base = outgoing as i32; // staging offset relative to current rsp
        let regs = [RCX, RDX, R8, R9];
        let xmms = [XMM0, XMM1, XMM2, XMM3];
        if f.variadic {
            // C varargs: slots are positional (argument index), a float value
            // is duplicated into the integer register of the same slot, and
            // everything past slot 4 goes to the stack in order.
            for (i, t) in tys.iter().enumerate() {
                let pos = pos0 + i;
                let src = base + (i * 8) as i32;
                if pos < 4 {
                    self.asm.load(regs[pos], RSP, src);
                } else {
                    self.asm.load(RAX, RSP, src);
                    self.asm.store(RSP, 32 + (pos as i32 - 4) * 8, RAX);
                }
                if matches!(t, Type::Float) && i < 4 {
                    self.asm.movsd_xmm_mem(xmms[i], RSP, src);
                }
            }
        } else {
            // stack arguments, in order
            for (i, slot) in slots.iter().enumerate() {
                if let AbiSlot::Stack(k) = slot {
                    self.asm.load(RAX, RSP, base + (i * 8) as i32);
                    self.asm.store(RSP, 32 + (*k as i32) * 8, RAX);
                }
            }
            // register arguments
            for (i, slot) in slots.iter().enumerate() {
                match slot {
                    AbiSlot::Gpr(k) => self.asm.load(regs[*k], RSP, base + (i * 8) as i32),
                    AbiSlot::Xmm(k) => {
                        self.asm.movsd_xmm_mem(xmms[*k], RSP, base + (i * 8) as i32)
                    }
                    AbiSlot::Stack(_) => {}
                }
            }
        }
        if let Some(off) = ret_tmp {
            self.asm.lea(RCX, RBP, -(off as i32));
        }

        self.asm.call_rel(lbl);
        let cleanup = outgoing + staging + pad;
        self.asm.add_rsp(cleanup);
        self.depth -= cleanup as usize;

        if let Some(off) = ret_tmp {
            self.asm.lea(RAX, RBP, -(off as i32));
        }

        Ok(f.ret)
    }
}
