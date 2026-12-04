//! BlumScript IR interpreter.
//!
//! `blumsc run` executes this; `blumsc build` still emits a native image.
//! The interpreter consumes exactly the same IR as the native backend, so
//! language semantics (coercions, value aggregates, varargs, pointer
//! arithmetic) are shared instead of duplicated.
//!
//! Memory is one flat address space with fixed regions:
//!
//! ```text
//!   0x10000        .rdata   (string literals, float constants)
//!   ...            .data    (globals, runtime scratch)
//!   0x01000000     stack    (frames grow upwards)
//!   0x02000000     heap     (bump allocator for malloc/free)
//! ```
//!
//! Frame layout mirrors the Microsoft x64 ABI that the IR is written against:
//! locals at negative displacements from `RBP`, stack arguments at
//! `[rbp + 48 + 8*k]`, varargs positional slots at `[rbp + 16 + 8*pos]`.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Stdout, Write};

use crate::ir::{
    abi_slots, Cmp, FBin, FUn, Function, Home, IBin, IUn, Inst, Kind, Slot, Term, DATA, FRAME,
    RDATA,
};
use crate::native::IrModule;

const RDATA_BASE: u64 = 0x1_0000;
const STACK_BASE: u64 = 0x0100_0000;
const HEAP_BASE: u64 = 0x0200_0000;
const HEAP_LIMIT: u64 = 0x1000_0000; // 256 MiB
const INVALID_HANDLE: u64 = u64::MAX;

/// Entry stub synthesised by `native::lower_module`.
const ENTRY: &str = "__blumsc_entry";

fn align_up(v: u64, a: u64) -> u64 {
    (v + a - 1) / a * a
}

/// `base + disp` with wrapping semantics (frame slots are negative).
fn at(base: u64, disp: i32) -> u64 {
    (base as i64).wrapping_add(disp as i64) as u64
}

// ---------------------------------------------------------------------------
// memory
// ---------------------------------------------------------------------------

struct Mem {
    buf: Vec<u8>,
    data_base: u64,
    rdata_base: u64,
}

impl Mem {
    fn new(rdata: &[u8], data: &[u8]) -> Result<Mem, String> {
        let rdata_base = RDATA_BASE;
        let data_base = align_up(rdata_base + rdata.len() as u64 + 0x100, 0x1000);
        if data_base + data.len() as u64 >= STACK_BASE {
            return Err("global data does not fit in the interpreter address space".into());
        }
        let mut buf = vec![0u8; (HEAP_BASE + 0x10000) as usize];
        buf[rdata_base as usize..rdata_base as usize + rdata.len()].copy_from_slice(rdata);
        buf[data_base as usize..data_base as usize + data.len()].copy_from_slice(data);
        Ok(Mem {
            buf,
            data_base,
            rdata_base,
        })
    }

    fn check(&self, addr: u64, len: u64) -> Result<usize, String> {
        let a = usize::try_from(addr).map_err(|_| format!("bad pointer 0x{:x}", addr))?;
        let n = usize::try_from(len).map_err(|_| format!("bad length {}", len))?;
        let end = a.checked_add(n).ok_or_else(|| format!("bad pointer 0x{:x}", addr))?;
        if end > self.buf.len() {
            return Err(format!(
                "memory access out of bounds: 0x{:x}..0x{:x} (limit 0x{:x})",
                addr,
                addr.wrapping_add(len),
                self.buf.len()
            ));
        }
        Ok(a)
    }

    fn read_u64(&self, addr: u64) -> Result<u64, String> {
        let a = self.check(addr, 8)?;
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.buf[a..a + 8]);
        Ok(u64::from_le_bytes(b))
    }

    fn write_u64(&mut self, addr: u64, v: u64) -> Result<(), String> {
        let a = self.check(addr, 8)?;
        self.buf[a..a + 8].copy_from_slice(&v.to_le_bytes());
        Ok(())
    }

    fn read(&self, addr: u64, len: u64) -> Result<&[u8], String> {
        let a = self.check(addr, len)?;
        Ok(&self.buf[a..a + len as usize])
    }

    fn write(&mut self, addr: u64, src: &[u8]) -> Result<(), String> {
        let a = self.check(addr, src.len() as u64)?;
        self.buf[a..a + src.len()].copy_from_slice(src);
        Ok(())
    }

    fn zero(&mut self, addr: u64, len: u64) -> Result<(), String> {
        let a = self.check(addr, len)?;
        self.buf[a..a + len as usize].fill(0);
        Ok(())
    }

    fn copy(&mut self, dst: u64, src: u64, len: u64) -> Result<(), String> {
        let d = self.check(dst, len)?;
        let s = self.check(src, len)?;
        if d == s || len == 0 {
            return Ok(());
        }
        // `rep movsb` semantics: forward, byte by byte
        for i in 0..len as usize {
            let b = self.buf[s + i];
            self.buf[d + i] = b;
        }
        Ok(())
    }

    fn load(&self, addr: u64, k: Kind) -> Result<u64, String> {
        Ok(match k.mem_width() {
            1 => self.read(addr, 1)?[0] as u64,
            2 => {
                let b = self.read(addr, 2)?;
                u16::from_le_bytes([b[0], b[1]]) as u64
            }
            4 => {
                let b = self.read(addr, 4)?;
                u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64
            }
            _ => self.read_u64(addr)?,
        })
    }

    fn store(&mut self, addr: u64, v: u64, k: Kind) -> Result<(), String> {
        match k.mem_width() {
            1 => self.write(addr, &[v as u8]),
            2 => self.write(addr, &(v as u16).to_le_bytes()),
            4 => self.write(addr, &(v as u32).to_le_bytes()),
            _ => self.write_u64(addr, v),
        }
    }

    fn cstr(&self, addr: u64) -> Result<String, String> {
        if addr == 0 {
            return Ok(String::new());
        }
        let a = usize::try_from(addr).map_err(|_| format!("bad pointer 0x{:x}", addr))?;
        if a >= self.buf.len() {
            return Err(format!("string pointer out of bounds: 0x{:x}", addr));
        }
        let end = self.buf[a..]
            .iter()
            .position(|&b| b == 0)
            .map(|n| a + n)
            .unwrap_or(self.buf.len());
        Ok(String::from_utf8_lossy(&self.buf[a..end]).into_owned())
    }
}

// ---------------------------------------------------------------------------
// machine
// ---------------------------------------------------------------------------

struct Machine {
    mem: Mem,
    sp: u64,
    heap: u64,
    files: HashMap<u64, File>,
    procs: HashMap<u64, std::process::Child>,
    args: Vec<String>,
    arg_ptrs: Vec<u64>,
    next_handle: u64,
    stdin: BufReader<std::io::Stdin>,
    out: Stdout,
    depth: usize,
    start_time: std::time::Instant,
    exited: Option<i64>,
}

impl Machine {
    fn new(rdata: &[u8], data: &[u8], args: Vec<String>) -> Result<Machine, String> {
        let mut m = Machine {
            mem: Mem::new(rdata, data)?,
            sp: STACK_BASE,
            heap: HEAP_BASE,
            files: HashMap::new(),
            procs: HashMap::new(),
            args,
            arg_ptrs: Vec::new(),
            next_handle: 16,
            stdin: BufReader::new(std::io::stdin()),
            out: std::io::stdout(),
            depth: 0,
            start_time: std::time::Instant::now(),
            exited: None,
        };
        // Park the command line in the interpreter heap once, like the native
        // runtime does, so `argv(i)` keeps returning stable pointers.
        for a in m.args.clone() {
            let p = m.alloc(a.len() as u64 + 1)?;
            m.mem.write(p, a.as_bytes())?;
            m.mem.write(p + a.len() as u64, &[0])?;
            m.arg_ptrs.push(p);
        }
        Ok(m)
    }

    // -- calls -------------------------------------------------------------

    fn call(
        &mut self,
        prog: &HashMap<String, Function>,
        name: &str,
        args: &[u64],
        kinds: &[Kind],
        variadic: bool,
        ret_ptr: Option<u64>,
    ) -> Result<u64, String> {
        // The interpreter recurses on the host stack; keep a hard limit so a
        // runaway program reports an error instead of aborting the process.
        const MAX_DEPTH: usize = 1000;
        if self.depth >= MAX_DEPTH {
            return Err("stack overflow (recursion too deep)".into());
        }
        self.depth += 1;
        let r = self.call_inner(prog, name, args, kinds, variadic, ret_ptr);
        self.depth -= 1;
        r
    }

    fn call_inner(
        &mut self,
        prog: &HashMap<String, Function>,
        name: &str,
        args: &[u64],
        kinds: &[Kind],
        variadic: bool,
        ret_ptr: Option<u64>,
    ) -> Result<u64, String> {
        let f = prog
            .get(name)
            .ok_or_else(|| format!("internal: unknown function '{}'", name))?;

        let frame = f.frame as u64;
        let pos0 = if ret_ptr.is_some() { 1 } else { 0 };
        let slots = if variadic {
            Vec::new()
        } else {
            abi_slots(kinds, pos0)
        };
        let nstack = slots
            .iter()
            .filter(|s| matches!(s, Slot::Stack(_)))
            .count() as u64;
        let npos = if variadic {
            (args.len() + pos0) as u64
        } else {
            0
        };
        let above = 48 + 8 * nstack.max(npos) + 8;

        let start = self.sp;
        let base = start + frame;
        let end = align_up(base + above, 16);
        if end >= self.heap {
            return Err("stack overflow (recursion too deep?)".into());
        }
        self.sp = end;
        // deterministic uninitialised locals
        self.mem.zero(start, end - start)?;

        let mut gpr = [0u64; 4];
        let mut xmm = [0u64; 4];
        if let Some(p) = ret_ptr {
            gpr[0] = p;
        }

        if variadic {
            for (i, v) in args.iter().enumerate() {
                self.mem.write_u64(base + 16 + 8 * ((pos0 + i) as u64), *v)?;
            }
            if let (Some(p), Some((slot, _))) = (ret_ptr, f.ret_buf) {
                self.mem.write_u64(at(base, slot), p)?;
            }
        } else {
            for (i, slot) in slots.iter().enumerate() {
                match *slot {
                    Slot::Gpr(k) => gpr[k] = args[i],
                    Slot::Xmm(k) => xmm[k] = args[i],
                    Slot::Stack(k) => self.mem.write_u64(base + 48 + 8 * k as u64, args[i])?,
                }
            }
            for h in &f.param_homes {
                match *h {
                    Home::Gpr(reg, disp, width) => {
                        let idx = [1u8, 2, 8, 9]
                            .iter()
                            .position(|r| *r == reg)
                            .ok_or_else(|| format!("internal: bad home register {}", reg))?;
                        let v = gpr[idx];
                        let addr = at(base, disp);
                        match width {
                            1 => self.mem.write(addr, &[v as u8])?,
                            2 => self.mem.write(addr, &(v as u16).to_le_bytes())?,
                            4 => self.mem.write(addr, &(v as u32).to_le_bytes())?,
                            _ => self.mem.write_u64(addr, v)?,
                        }
                    }
                    Home::Xmm(x, disp) => self.mem.write_u64(at(base, disp), xmm[x as usize])?,
                }
            }
        }

        let result = self.exec(prog, f, base);
        self.sp = start;
        result
    }

    fn exec(
        &mut self,
        prog: &HashMap<String, Function>,
        f: &Function,
        base: u64,
    ) -> Result<u64, String> {
        let mut v = vec![0u64; f.kinds.len()];
        v[FRAME as usize] = base;
        v[DATA as usize] = self.mem.data_base;
        v[RDATA as usize] = self.mem.rdata_base;

        let mut b = 0usize;
        loop {
            let block = f
                .blocks
                .get(b)
                .ok_or_else(|| format!("internal: bad block {} in '{}'", b, f.name))?;
            for inst in &block.insts {
                self.inst(prog, f, inst, &mut v, base)?;
                if self.exited.is_some() {
                    return Ok(0);
                }
            }
            match &block.term {
                None => return Err(format!("internal: block {} has no terminator", b)),
                Some(Term::Goto(t)) => b = *t as usize,
                Some(Term::Branch { cond, t, f: other }) => {
                    b = if self.truthy(f, *cond, &v) {
                        *t as usize
                    } else {
                        *other as usize
                    };
                }
                Some(Term::Ret(val)) => return self.ret(f, val, &v, base),
                Some(Term::Trap) => return Err("reached an unreachable instruction".into()),
            }
        }
    }

    fn truthy(&self, f: &Function, r: crate::ir::VReg, v: &[u64]) -> bool {
        let x = v[r as usize];
        if f.kind(r).is_float() {
            // NaN counts as true, -0.0 as false (ucomisd against 0)
            f64::from_bits(x) != 0.0
        } else {
            x != 0
        }
    }

    fn ret(
        &mut self,
        f: &Function,
        val: &Option<crate::ir::VReg>,
        v: &[u64],
        base: u64,
    ) -> Result<u64, String> {
        let Some(r) = val else {
            return Ok(0);
        };
        let x = v[*r as usize];
        if f.ret.is_agg() {
            if let Some((slot, bytes)) = f.ret_buf {
                let dst = self.mem.read_u64(at(base, slot))?;
                self.mem.copy(dst, x, bytes as u64)?;
                return Ok(dst);
            }
        }
        Ok(x)
    }

    // -- instructions ------------------------------------------------------

    fn inst(
        &mut self,
        prog: &HashMap<String, Function>,
        _f: &Function,
        i: &Inst,
        v: &mut Vec<u64>,
        base: u64,
    ) -> Result<(), String> {
        match i {
            Inst::Const(d, c) => v[*d as usize] = *c as u64,
            Inst::FConst(d, c) => v[*d as usize] = c.to_bits(),
            Inst::AddrGlobal(d, o) => v[*d as usize] = self.mem.data_base + *o as u64,
            Inst::AddrRdata(d, o) => v[*d as usize] = self.mem.rdata_base + *o as u64,
            Inst::AddrLocal(d, disp) => v[*d as usize] = at(base, *disp),
            Inst::LeaBase { dst, base: b, disp } => {
                v[*dst as usize] = at(v[*b as usize], *disp)
            }
            Inst::Lea {
                dst,
                base: b,
                index,
                scale,
                disp,
            } => {
                let x = v[*b as usize]
                    .wrapping_add(v[*index as usize].wrapping_shl(*scale as u32))
                    .wrapping_add(*disp as i64 as u64);
                v[*dst as usize] = x;
            }
            Inst::Zero { dst, bytes } => self.mem.zero(v[*dst as usize], *bytes as u64)?,
            Inst::Copy(d, s) => v[*d as usize] = v[*s as usize],
            Inst::Load {
                dst,
                base: b,
                disp,
                kind,
            } => {
                let addr = at(v[*b as usize], *disp);
                v[*dst as usize] = self.mem.load(addr, *kind)?;
            }
            Inst::Store {
                base: b,
                disp,
                src,
                kind,
            } => {
                let addr = at(v[*b as usize], *disp);
                self.mem.store(addr, v[*src as usize], *kind)?;
            }
            Inst::MemCopy { dst, src, bytes } => {
                self.mem
                    .copy(v[*dst as usize], v[*src as usize], *bytes as u64)?
            }
            Inst::Bin { dst, op, a, b } => {
                let x = v[*a as usize] as i64;
                let y = v[*b as usize] as i64;
                let r = match op {
                    IBin::Add => x.wrapping_add(y),
                    IBin::Sub => x.wrapping_sub(y),
                    IBin::Mul => x.wrapping_mul(y),
                    IBin::And => x & y,
                    IBin::Or => x | y,
                    IBin::Xor => x ^ y,
                    IBin::Shl => ((x as u64) << (y as u32 & 63)) as i64,
                    IBin::Shr => ((x as u64) >> (y as u32 & 63)) as i64,
                    IBin::Sar => x >> (y as u32 & 63),
                };
                v[*dst as usize] = r as u64;
            }
            Inst::IDiv {
                dst,
                a,
                b,
                unsigned,
                rem,
            } => {
                let x = v[*a as usize];
                let y = v[*b as usize];
                let r = if *unsigned {
                    if y == 0 {
                        return Err("unsigned division by zero".into());
                    }
                    if *rem {
                        x % y
                    } else {
                        x / y
                    }
                } else {
                    let (sx, sy) = (x as i64, y as i64);
                    if sy == 0 {
                        return Err("integer division by zero".into());
                    }
                    if sx == i64::MIN && sy == -1 {
                        return Err("integer overflow in division".into());
                    }
                    (if *rem { sx % sy } else { sx / sy }) as u64
                };
                v[*dst as usize] = r;
            }
            Inst::FBin { dst, op, a, b } => {
                let x = f64::from_bits(v[*a as usize]);
                let y = f64::from_bits(v[*b as usize]);
                let r = match op {
                    FBin::Add => x + y,
                    FBin::Sub => x - y,
                    FBin::Mul => x * y,
                    FBin::Div => x / y,
                };
                v[*dst as usize] = r.to_bits();
            }
            Inst::ICmp {
                dst,
                cc,
                a,
                b,
                unsigned,
            } => {
                let x = v[*a as usize];
                let y = v[*b as usize];
                let ord = if *unsigned {
                    x.cmp(&y)
                } else {
                    (x as i64).cmp(&(y as i64))
                };
                let r = match cc {
                    Cmp::Eq => ord.is_eq(),
                    Cmp::Ne => ord.is_ne(),
                    Cmp::Lt => ord.is_lt(),
                    Cmp::Le => ord.is_le(),
                    Cmp::Gt => ord.is_gt(),
                    Cmp::Ge => ord.is_ge(),
                };
                v[*dst as usize] = r as u64;
            }
            Inst::FCmp { dst, cc, a, b } => {
                let x = f64::from_bits(v[*a as usize]);
                let y = f64::from_bits(v[*b as usize]);
                // ucomisd: unordered sets ZF=CF=PF=1
                let (zf, cf) = if x.is_nan() || y.is_nan() {
                    (true, true)
                } else if x == y {
                    (true, false)
                } else {
                    (false, x < y)
                };
                let r = match cc {
                    Cmp::Eq => zf,
                    Cmp::Ne => !zf,
                    Cmp::Lt => cf,
                    Cmp::Le => cf || zf,
                    Cmp::Gt => !cf && !zf,
                    Cmp::Ge => !cf,
                };
                v[*dst as usize] = r as u64;
            }
            Inst::Un { dst, op, a } => {
                let x = v[*a as usize];
                v[*dst as usize] = match op {
                    IUn::Neg => (x as i64).wrapping_neg() as u64,
                    IUn::Not => (x == 0) as u64,
                    IUn::BitNot => !x,
                };
            }
            Inst::FUn { dst, op, a } => {
                let x = f64::from_bits(v[*a as usize]);
                v[*dst as usize] = match op {
                    FUn::Neg => x.to_bits() ^ (1u64 << 63),
                    FUn::Not => (!x.is_nan() && x == 0.0) as u64,
                };
            }
            Inst::Cast {
                dst,
                from,
                to,
                src,
            } => {
                let x = v[*src as usize];
                v[*dst as usize] = if from.is_float() && to.is_float() {
                    x
                } else if from.is_float() {
                    f64_to_i64(f64::from_bits(x)) as u64
                } else if to.is_float() {
                    ((x as i64) as f64).to_bits()
                } else {
                    x
                };
            }
            Inst::Call {
                dst,
                name,
                args,
                kinds,
                variadic,
                ret_slot,
                ..
            } => {
                let vals: Vec<u64> = args.iter().map(|r| v[*r as usize]).collect();
                let ret_ptr = ret_slot.map(|s| at(base, s));
                let r = self.call(prog, name, &vals, kinds, *variadic, ret_ptr)?;
                if let Some(d) = dst {
                    v[*d as usize] = r;
                }
            }
            Inst::RtCall {
                dst,
                name,
                gpr,
                xmm,
            } => {
                let args: Vec<u64> = gpr.iter().map(|r| v[*r as usize]).collect();
                let x = xmm.map(|r| v[r as usize]);
                let r = self.rt(name, &args, x)?;
                if let Some(d) = dst {
                    v[*d as usize] = r;
                }
            }
            Inst::Line(_) => {}
        }
        Ok(())
    }

    // -- runtime -----------------------------------------------------------

    fn rt(&mut self, name: &str, args: &[u64], xmm: Option<u64>) -> Result<u64, String> {
        match name {
            "bs_write" => {
                let bytes = self.mem.read(args[0], args[1])?.to_vec();
                self.out.write_all(&bytes).map_err(|e| e.to_string())?;
                self.out.flush().ok();
                Ok(0)
            }
            "bs_strlen" => {
                let a = usize::try_from(args[0]).map_err(|_| "bad string pointer".to_string())?;
                if a >= self.mem.buf.len() {
                    return Err("string pointer out of bounds".into());
                }
                let n = self.mem.buf[a..].iter().position(|&b| b == 0).unwrap_or(0);
                Ok(n as u64)
            }
            "bs_print_int" => {
                let s = print_int(args[0] as i64);
                self.out.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
                self.out.flush().ok();
                Ok(0)
            }
            "bs_print_uint" => {
                let s = (args[0]).to_string();
                self.out.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
                self.out.flush().ok();
                Ok(0)
            }
            "bs_print_hex" => {
                let s = format!("0x{:x}", args[0]);
                self.out.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
                self.out.flush().ok();
                Ok(0)
            }
            "bs_print_str" => {
                let s = if args[0] == 0 {
                    "null".to_string()
                } else {
                    self.mem.cstr(args[0])?
                };
                self.out.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
                self.out.flush().ok();
                Ok(0)
            }
            "bs_print_float" => {
                let x = f64::from_bits(xmm.unwrap_or(0));
                let s = print_float(x);
                self.out.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
                self.out.flush().ok();
                Ok(0)
            }
            "bs_read" => {
                let buf = args[0];
                let maxlen = args[1];
                let line = self.read_line(maxlen.saturating_sub(1) as usize)?;
                self.mem.write(buf, &line)?;
                self.mem.write(buf + line.len() as u64, &[0])?;
                Ok(line.len() as u64)
            }
            "bs_read_alloc" => {
                let line = self.read_line(1023)?;
                let p = self.alloc(line.len() as u64 + 1)?;
                self.mem.write(p, &line)?;
                self.mem.write(p + line.len() as u64, &[0])?;
                Ok(p)
            }
            "bs_read_int" => {
                let line = self.read_line(30)?;
                Ok(parse_int(&line) as u64)
            }
            "bs_open" => {
                let path = self.mem.cstr(args[0])?;
                let mode = args[1];
                let file = match mode {
                    0 => File::open(&path),
                    1 => File::create(&path),
                    _ => OpenOptions::new().read(true).write(true).create(true).open(&path),
                };
                match file {
                    Ok(f) => {
                        let h = self.next_handle;
                        self.next_handle += 1;
                        self.files.insert(h, f);
                        Ok(h)
                    }
                    Err(_) => Ok(INVALID_HANDLE),
                }
            }
            "bs_file_read" => {
                let buf = args[1];
                let len = args[2] as usize;
                let mut tmp = vec![0u8; len];
                if args[0] == 0 {
                    match std::io::stdin().read(&mut tmp) {
                        Ok(n) => {
                            self.mem.write(buf, &tmp[..n])?;
                            return Ok(n as u64);
                        }
                        Err(_) => return Ok(0),
                    }
                }
                let Some(f) = self.files.get_mut(&args[0]) else {
                    return Ok(0);
                };
                match f.read(&mut tmp) {
                    Ok(n) => {
                        self.mem.write(buf, &tmp[..n])?;
                        Ok(n as u64)
                    }
                    Err(_) => Ok(0),
                }
            }
            "bs_file_write" => {
                let bytes = self.mem.read(args[1], args[2])?.to_vec();
                if args[0] == 1 {
                    let _ = std::io::stdout().write_all(&bytes);
                    let _ = std::io::stdout().flush();
                    return Ok(bytes.len() as u64);
                }
                if args[0] == 2 {
                    let _ = std::io::stderr().write_all(&bytes);
                    let _ = std::io::stderr().flush();
                    return Ok(bytes.len() as u64);
                }
                let Some(f) = self.files.get_mut(&args[0]) else {
                    return Ok(0);
                };
                match f.write(&bytes) {
                    Ok(n) => Ok(n as u64),
                    Err(_) => Ok(0),
                }
            }
            "bs_close" => {
                self.files.remove(&args[0]);
                Ok(0)
            }
            "bs_file_size" => {
                let Some(f) = self.files.get(&args[0]) else {
                    return Ok(0);
                };
                Ok(f.metadata().map(|m| m.len()).unwrap_or(0))
            }
            "bs_argc" => Ok(self.args.len() as u64),
            "bs_argv" => {
                let i = args[0] as i64;
                if i < 0 || i as usize >= self.arg_ptrs.len() {
                    Ok(0)
                } else {
                    Ok(self.arg_ptrs[i as usize])
                }
            }
            "bs_memcpy" => {
                self.mem.copy(args[0], args[1], args[2])?;
                Ok(args[0])
            }
            "bs_memset" => {
                let a = self.mem.check(args[0], args[2])?;
                self.mem.buf[a..a + args[2] as usize].fill(args[1] as u8);
                Ok(args[0])
            }
            "bs_memcmp" => {
                let a = self.mem.read(args[0], args[2])?;
                let b = self.mem.read(args[1], args[2])?;
                let r = a
                    .iter()
                    .zip(b.iter())
                    .find(|(x, y)| x != y)
                    .map(|(x, y)| *x as i64 - *y as i64)
                    .unwrap_or(0);
                Ok(r as u64)
            }
            "bs_strcmp" => {
                let a = self.mem.cstr(args[0])?;
                let b = self.mem.cstr(args[1])?;
                let (ab, bb) = (a.as_bytes(), b.as_bytes());
                let n = ab.len().min(bb.len());
                for i in 0..n {
                    if ab[i] != bb[i] {
                        return Ok((ab[i] as i64 - bb[i] as i64) as u64);
                    }
                }
                Ok((ab.len() as i64 - bb.len() as i64) as u64)
            }
            "bs_strcpy" => {
                let s = self.mem.cstr(args[1])?;
                self.mem.write(args[0], s.as_bytes())?;
                self.mem.write(args[0] + s.len() as u64, &[0])?;
                Ok(args[0])
            }
            "bs_malloc" => self.alloc(args[0]),
            "bs_free" => Ok(0),
            "bs_exit" => {
                self.exited = Some(args[0] as i64);
                Ok(0)
            }
            "bs_str_cat" => {
                let a = self.mem.cstr(args[0])?;
                let b = self.mem.cstr(args[1])?;
                let mut combined = Vec::with_capacity(a.len() + b.len() + 1);
                combined.extend_from_slice(a.as_bytes());
                combined.extend_from_slice(b.as_bytes());
                combined.push(0);
                let p = self.alloc(combined.len() as u64)?;
                self.mem.write(p, &combined)?;
                Ok(p)
            }
            "bs_substr" => {
                let s = self.mem.cstr(args[0])?;
                let bytes = s.as_bytes();
                let n = bytes.len() as i64;
                let st = (args[1] as i64).clamp(0, n) as usize;
                let avail = bytes.len() - st;
                let ln = (args[2] as i64).clamp(0, avail as i64) as usize;
                let p = self.alloc(ln as u64 + 1)?;
                if ln > 0 {
                    self.mem.write(p, &bytes[st..st + ln])?;
                }
                self.mem.write(p + ln as u64, &[0])?;
                Ok(p)
            }
            "bs_str_find" => {
                if args[0] == 0 || args[1] == 0 {
                    return Ok((-1i64) as u64);
                }
                let hay = self.mem.cstr(args[0])?;
                let needle = self.mem.cstr(args[1])?;
                let idx = hay.find(&needle).map(|i| i as i64).unwrap_or(-1);
                Ok(idx as u64)
            }
            "bs_read_bytes" | "bs_read_file" => {
                let path = self.mem.cstr(args[0])?;
                let out_len_ptr = if name == "bs_read_bytes" { args[1] } else { 0 };
                let Ok(bytes) = std::fs::read(&path) else {
                    return Ok(0);
                };
                let p = self.alloc(bytes.len() as u64 + 1)?;
                if !bytes.is_empty() {
                    self.mem.write(p, &bytes)?;
                }
                self.mem.write(p + bytes.len() as u64, &[0])?;
                if out_len_ptr != 0 {
                    self.mem.write_u64(out_len_ptr, bytes.len() as u64)?;
                }
                Ok(p)
            }
            "bs_write_bytes" => {
                let path = self.mem.cstr(args[0])?;
                let bytes = self.mem.read(args[1], args[2])?.to_vec();
                Ok(std::fs::write(&path, &bytes).is_ok() as u64)
            }
            "bs_file_exists" => {
                let path = self.mem.cstr(args[0])?;
                Ok(std::fs::File::open(&path).is_ok() as u64)
            }
            "bs_delete_file" => {
                let path = self.mem.cstr(args[0])?;
                Ok(std::fs::remove_file(&path).is_ok() as u64)
            }
            "bs_sleep_ms" => {
                let ms = args[0] as i64;
                if ms > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(ms as u64));
                }
                Ok(0)
            }
            "bs_ticks_ms" => Ok(self.start_time.elapsed().as_millis() as u64),
            "bs_spawn" => {
                let cmd = self.mem.cstr(args[0])?;
                match spawn_host_cmd(&cmd) {
                    Ok(child) => {
                        let id = self.next_handle;
                        self.next_handle += 1;
                        self.procs.insert(id, child);
                        Ok(id)
                    }
                    Err(_) => Ok(0),
                }
            }
            "bs_wait" => {
                let Some(mut child) = self.procs.remove(&args[0]) else {
                    return Ok((-1i64) as u64);
                };
                match child.wait() {
                    Ok(st) => Ok(st.code().unwrap_or(-1) as i64 as u64),
                    Err(_) => Ok((-1i64) as u64),
                }
            }
            "bs_exec" => {
                let cmd = self.mem.cstr(args[0])?;
                match spawn_host_cmd(&cmd).and_then(|mut c| c.wait()) {
                    Ok(st) => Ok(st.code().unwrap_or(-1) as i64 as u64),
                    Err(_) => Ok((-1i64) as u64),
                }
            }
            "bs_getenv" => {
                let name = self.mem.cstr(args[0])?;
                let val = std::env::var(&name).unwrap_or_default();
                let bytes = val.as_bytes();
                let p = self.alloc(bytes.len() as u64 + 1)?;
                if !bytes.is_empty() {
                    self.mem.write(p, bytes)?;
                }
                self.mem.write(p + bytes.len() as u64, &[0])?;
                Ok(p)
            }
            "bs_exe_path" => {
                let path_s = std::env::current_exe()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let bytes = path_s.as_bytes();
                let p = self.alloc(bytes.len() as u64 + 1)?;
                if !bytes.is_empty() {
                    self.mem.write(p, bytes)?;
                }
                self.mem.write(p + bytes.len() as u64, &[0])?;
                Ok(p)
            }
            other => Err(format!("interpreter: unsupported runtime helper '{}'", other)),
        }
    }

    fn alloc(&mut self, size: u64) -> Result<u64, String> {
        let size = (size.max(1) + 15) & !15;
        let p = self.heap;
        let end = p
            .checked_add(size)
            .ok_or_else(|| "out of memory".to_string())?;
        if end > HEAP_BASE + HEAP_LIMIT {
            return Err("out of memory (interpreter heap limit reached)".into());
        }
        if end as usize > self.mem.buf.len() {
            self.mem.buf.resize(end as usize, 0);
        }
        self.mem.zero(p, size)?;
        self.heap = end;
        Ok(p)
    }

    fn read_line(&mut self, max: usize) -> Result<Vec<u8>, String> {
        self.out.flush().ok();
        let mut out = Vec::new();
        let mut byte = [0u8; 1];
        while out.len() < max {
            let n = self.stdin.read(&mut byte).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            match byte[0] {
                b'\r' => continue,
                b'\n' => break,
                c => out.push(c),
            }
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// number formatting (mirrors the machine-code runtime)
// ---------------------------------------------------------------------------

fn print_int(v: i64) -> String {
    let mut s = String::new();
    let (neg, mut mag) = if v < 0 {
        (true, (v as u64).wrapping_neg())
    } else {
        (false, v as u64)
    };
    let mut digits = Vec::new();
    loop {
        digits.push(b'0' + (mag % 10) as u8);
        mag /= 10;
        if mag == 0 {
            break;
        }
    }
    if neg {
        s.push('-');
    }
    for d in digits.iter().rev() {
        s.push(*d as char);
    }
    s
}

fn print_float(x: f64) -> String {
    if x.is_nan() {
        return if x.is_sign_negative() {
            "-nan".into()
        } else {
            "nan".into()
        };
    }
    if x.is_infinite() {
        return if x < 0.0 { "-inf".into() } else { "inf".into() };
    }
    let neg = x.is_sign_negative();
    let a = x.abs();
    let ip = f64_to_i64(a.trunc());
    let frac = a - ip as f64;
    let digits = (frac * 1_000_000.0) as i64;
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    out.push_str(&print_int(ip));
    out.push('.');
    let mut rem = digits;
    let mut div = 100_000i64;
    for _ in 0..6 {
        let d = rem / div;
        rem %= div;
        out.push((b'0' + d as u8) as char);
        div /= 10;
    }
    out
}

/// `cvttsd2si`: invalid/overflowing conversions yield `i64::MIN`.
fn f64_to_i64(x: f64) -> i64 {
    if x.is_nan() || x >= 9_223_372_036_854_775_808.0 || x < -9_223_372_036_854_775_808.0 {
        i64::MIN
    } else {
        x as i64
    }
}

fn parse_int(bytes: &[u8]) -> i64 {
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    let mut neg = false;
    if i < bytes.len() && bytes[i] == b'-' {
        neg = true;
        i += 1;
    } else if i < bytes.len() && bytes[i] == b'+' {
        i += 1;
    }
    let mut v: i64 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        v = v.wrapping_mul(10).wrapping_add((bytes[i] - b'0') as i64);
        i += 1;
    }
    if neg {
        v.wrapping_neg()
    } else {
        v
    }
}

// ---------------------------------------------------------------------------
// entry point
// ---------------------------------------------------------------------------

/// Spawn a child process using platform rules matching the native runtime.
fn spawn_host_cmd(cmd: &str) -> std::io::Result<std::process::Child> {
    let trimmed = cmd.trim_start();
    if trimmed.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "empty command",
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let (prog, rest) = if let Some(after_q) = trimmed.strip_prefix('"') {
            if let Some(end) = after_q.find('"') {
                (&after_q[..end], after_q[end + 1..].trim_start())
            } else {
                (trimmed, "")
            }
        } else {
            match trimmed.find(char::is_whitespace) {
                Some(idx) => (&trimmed[..idx], trimmed[idx..].trim_start()),
                None => (trimmed, ""),
            }
        };
        let mut c = std::process::Command::new(prog);
        if !rest.is_empty() {
            c.raw_arg(rest);
        }
        c.spawn()
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(trimmed)
            .spawn()
    }
}

/// Execute a lowered program.  Returns `main`'s exit code.
pub fn run(module: IrModule, dump: bool, args: Vec<String>) -> Result<i32, String> {
    let mut prog = HashMap::with_capacity(module.fns.len());
    for f in module.fns {
        if dump {
            eprintln!("{}", f.dump());
        }
        prog.insert(f.name.clone(), f);
    }
    let mut m = Machine::new(&module.rdata, &module.data, args)?;
    let code = m.call(&prog, ENTRY, &[], &[], false, None)?;
    m.out.flush().ok();
    Ok(m.exited.unwrap_or(code as i64) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_formatting() {
        assert_eq!(print_int(0), "0");
        assert_eq!(print_int(-1), "-1");
        assert_eq!(print_int(i64::MIN), "-9223372036854775808");
    }

    #[test]
    fn float_formatting() {
        assert_eq!(print_float(1.5), "1.500000");
        assert_eq!(print_float(-2.25), "-2.250000");
        assert_eq!(print_float(f64::NAN), "nan");
        assert_eq!(print_float(f64::NEG_INFINITY), "-inf");
        assert_eq!(print_float(-0.0), "-0.000000");
    }

    #[test]
    fn int_parsing() {
        assert_eq!(parse_int(b"  -42abc"), -42);
        assert_eq!(parse_int(b"+7"), 7);
        assert_eq!(parse_int(b""), 0);
    }
}
