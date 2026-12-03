//! Windows COFF object writer (`IMAGE_FILE_MACHINE_AMD64`).
//!
//! The PE writer in [`crate::pe`] produces a finished executable: every
//! relocation is resolved in place.  A COFF object is the opposite — it keeps
//! `.text`/`.rdata`/`.data` as *separate* blobs, describes every cross-section
//! or external reference as a relocation, and exports the interesting symbols
//! so `link.exe`/`lld-link` can combine the object with C or Rust code.
//!
//! Produced structure
//! ------------------
//! * `.text`  — machine code, `IMAGE_SCN_CNT_CODE | EXECUTE | READ`, 16-byte aligned.
//! * `.rdata` — string and float literals, 8-byte aligned.
//! * `.data`  — the runtime header (stdout handle, buffers) plus globals.
//! * symbols — section symbols, exported functions, exported globals and the
//!   undefined `__imp_<Name>` imports the linker resolves against `kernel32.lib`.
//!
//! Relocations are `IMAGE_REL_AMD64_REL32` (rip-relative, addend stored in the
//! field) — that is what every `lea`/`call`/`mov` in our code needs.  Absolute
//! 64-bit references (`IMAGE_REL_AMD64_ADDR64`) are supported by the writer for
//! future data tables and are described by [`Reloc::Abs64`].

use crate::codeview;
use crate::x64::{Asm, Fixup};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

const IMAGE_SCN_CNT_CODE: u32 = 0x0000_0020;
const IMAGE_SCN_CNT_INITIALIZED_DATA: u32 = 0x0000_0040;
const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;
const IMAGE_SCN_ALIGN_8BYTES: u32 = 0x0040_0000;
const IMAGE_SCN_ALIGN_16BYTES: u32 = 0x0050_0000;
const IMAGE_SCN_ALIGN_1BYTES: u32 = 0x0010_0000;
const IMAGE_SCN_MEM_DISCARDABLE: u32 = 0x0200_0000;

const IMAGE_SYM_CLASS_EXTERNAL: u8 = 2;
const IMAGE_SYM_CLASS_STATIC: u8 = 3;
const IMAGE_SYM_DTYPE_FUNCTION: u16 = 0x20;

const IMAGE_REL_AMD64_ADDR64: u16 = 0x0001;
const IMAGE_REL_AMD64_REL32: u16 = 0x0004;

const N_DEBUG: u16 = 0;

/// One relocation: patch 4 (REL32) or 8 (ADDR64) bytes at `at` in the section
/// the relocation belongs to.
enum Reloc {
    /// `field = symbol + addend - (field + 4)` — the linker does the last part.
    Rel32 { at: u32, sym: u32, addend: i64 },
    /// `field = symbol + addend`.
    Abs64 { at: u32, sym: u32, addend: u64 },
}

struct Sym {
    name: String,
    value: u32,
    /// 1-based section number, 0 for undefined.
    section: i16,
    typ: u16,
    class: u8,
    /// Extra bytes appended to the section contents (section symbols use it for
    /// the relocation count, but we keep aux records empty).
    aux: u8,
}

impl Sym {
    fn external(name: &str, section: i16, value: u32) -> Sym {
        Sym {
            name: name.to_string(),
            value,
            section,
            typ: 0,
            class: IMAGE_SYM_CLASS_EXTERNAL,
            aux: 0,
        }
    }

    fn function(name: &str, section: i16, value: u32) -> Sym {
        Sym {
            name: name.to_string(),
            value,
            section,
            typ: IMAGE_SYM_DTYPE_FUNCTION,
            class: IMAGE_SYM_CLASS_EXTERNAL,
            aux: 0,
        }
    }

    fn section(name: &str, number: i16) -> Sym {
        Sym {
            name: name.to_string(),
            value: 0,
            section: number,
            typ: 0,
            class: IMAGE_SYM_CLASS_STATIC,
            aux: 0,
        }
    }

    fn undefined(name: &str) -> Sym {
        Sym {
            name: name.to_string(),
            value: 0,
            section: 0,
            typ: 0,
            class: IMAGE_SYM_CLASS_EXTERNAL,
            aux: 0,
        }
    }
}

fn align_up(v: u32, a: u32) -> u32 {
    if v == 0 {
        0
    } else {
        (v + a - 1) / a * a
    }
}

fn put_u16(buf: &mut [u8], at: usize, v: u16) {
    buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn put_u32(buf: &mut [u8], at: usize, v: u32) {
    buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

#[allow(dead_code)]
fn put_u64(buf: &mut [u8], at: usize, v: u64) {
    buf[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

fn section_header(
    name: &str,
    size: u32,
    raw_ptr: u32,
    reloc_ptr: u32,
    nreloc: u16,
    chars: u32,
) -> [u8; 40] {
    let mut h = [0u8; 40];
    let nb = name.as_bytes();
    h[..nb.len().min(8)].copy_from_slice(&nb[..nb.len().min(8)]);
    // VirtualSize / VirtualAddress stay zero for objects.
    put_u32(&mut h, 16, size);
    put_u32(&mut h, 20, raw_ptr);
    put_u32(&mut h, 24, reloc_ptr);
    put_u32(&mut h, 28, 0);
    put_u16(&mut h, 32, nreloc);
    put_u16(&mut h, 34, 0);
    put_u32(&mut h, 36, chars);
    h
}

/// Everything the object writer needs from the compiler.
pub struct Object<'a> {
    pub asm: &'a Asm,
    pub rdata: &'a [u8],
    pub data: &'a [u8],
    /// `(name, .text offset)` for every user function, `main` included.
    pub fns: &'a [(String, u32)],
    /// `(name, .data offset)` for every global variable.
    pub globals: &'a [(String, u32)],
    /// `(dll, symbol)` pairs; the object references `__imp_<symbol>`.
    pub imports: &'a [(&'a str, &'a str)],
    /// `.text` offset of the generated entry point, exported as `blumsc_start`.
    pub entry: u32,
    /// `(code offset, source line)` markers for the whole `.text`.
    pub lines: &'a [(u32, u32)],
    /// Source file name recorded in CodeView.
    pub source: &'a str,
}

/// Write a COFF object file to `path`.
pub fn write_obj(path: &Path, obj: &Object) -> Result<(), String> {
    let image = build(obj)?;
    fs::write(path, &image).map_err(|e| format!("cannot write '{}': {}", path.display(), e))
}

/// Build the COFF object in memory.
pub fn build(obj: &Object) -> Result<Vec<u8>, String> {
    let asm = obj.asm;

    // ---- sections --------------------------------------------------------
    let text_len = asm.code.len() as u32;
    let mut rdata: Vec<u8> = obj.rdata.to_vec();
    while rdata.len() % 8 != 0 {
        rdata.push(0);
    }
    let mut data: Vec<u8> = obj.data.to_vec();
    while data.len() % 8 != 0 {
        data.push(0);
    }

    let mut text = asm.code.clone();
    let pad = align_up(text_len, 16) - text_len;
    text.extend(std::iter::repeat(0u8).take(pad as usize));

    // ---- CodeView --------------------------------------------------------
    let debug = codeview::build(
        obj.fns,
        obj.entry,
        obj.lines,
        obj.source,
        asm.code.len() as u32,
    );

    // ---- symbols ---------------------------------------------------------
    // Index 0..2 are the section symbols: relocations to `.rdata`/`.data` and
    // to local code all go through them.
    let mut syms: Vec<Sym> = Vec::new();
    let mut index: HashMap<String, u32> = HashMap::new();
    for (i, (name, sec)) in [(".text", 1i16), (".rdata", 2), (".data", 3)]
        .iter()
        .enumerate()
    {
        syms.push(Sym::section(name, *sec));
        index.insert((*name).to_string(), i as u32);
    }
    let push = |syms: &mut Vec<Sym>, index: &mut HashMap<String, u32>, s: Sym| -> u32 {
        let i = syms.len() as u32;
        index.insert(s.name.clone(), i);
        syms.push(s);
        i
    };

    for (name, off) in obj.fns {
        if index.contains_key(name) {
            continue;
        }
        push(&mut syms, &mut index, Sym::function(name, 1, *off));
    }
    for (name, off) in obj.globals {
        if index.contains_key(name) {
            continue;
        }
        push(&mut syms, &mut index, Sym::external(name, 3, *off));
    }
    // entry point, callable from generated or foreign code
    push(&mut syms, &mut index, Sym::function("blumsc_start", 1, obj.entry));
    // imports: `call [rip + __imp_Name]`
    for (_, name) in obj.imports {
        let sym = format!("__imp_{}", name);
        if index.contains_key(&sym) {
            continue;
        }
        push(&mut syms, &mut index, Sym::undefined(&sym));
    }

    // ---- relocations -----------------------------------------------------
    let mut text_rel: Vec<Reloc> = Vec::new();
    let rdata_rel: Vec<Reloc> = Vec::new();
    let mut data_rel: Vec<Reloc> = Vec::new();

    // An exported pointer to the entry point: a C/Rust host can call
    // `blumsc_start` through it, and the ADDR64 relocation exercises the
    // absolute-address path of the object format.
    let entry_ptr_off = data.len() as u32;
    data.extend_from_slice(&0u64.to_le_bytes());
    push(
        &mut syms,
        &mut index,
        Sym::external("__blumsc_entry_ptr", 3, entry_ptr_off),
    );
    let entry_sym = index["blumsc_start"];
    data_rel.push(Reloc::Abs64 {
        at: entry_ptr_off,
        sym: entry_sym,
        addend: 0,
    });

    let sec_rdata = index[".rdata"];
    let sec_data = index[".data"];

    for (at, fix) in &asm.fixups {
        let a = *at as usize;
        if a + 4 > text.len() {
            return Err("internal: fixup outside .text".into());
        }
        match fix {
            Fixup::Local(l) => {
                let target = asm.labels[*l as usize]
                    .ok_or_else(|| format!("internal: unbound label #{}", l))?;
                let disp = target as i64 - (*at as i64 + 4);
                put_u32(&mut text, a, disp as u32);
            }
            Fixup::Iat(i) => {
                let (_, name) = obj
                    .imports
                    .get(*i as usize)
                    .ok_or_else(|| format!("internal: import #{} missing", i))?;
                let sym = index[&format!("__imp_{}", name)];
                put_u32(&mut text, a, 0);
                text_rel.push(Reloc::Rel32 {
                    at: *at,
                    sym,
                    addend: 0,
                });
            }
            Fixup::Rdata(o) => {
                put_u32(&mut text, a, *o);
                text_rel.push(Reloc::Rel32 {
                    at: *at,
                    sym: sec_rdata,
                    addend: *o as i64,
                });
            }
            Fixup::Data(o) => {
                put_u32(&mut text, a, *o);
                text_rel.push(Reloc::Rel32 {
                    at: *at,
                    sym: sec_data,
                    addend: *o as i64,
                });
            }
            Fixup::DataAfter(o, n) => {
                let addend = *o as i64 - *n as i64;
                put_u32(&mut text, a, addend as u32);
                text_rel.push(Reloc::Rel32 {
                    at: *at,
                    sym: sec_data,
                    addend,
                });
            }
        }
    }

    // A relocation against `.rdata`/`.data` written as `put_u32(o)` already
    // stores the addend; keep the field consistent with the relocation above.

    // ---- file layout -----------------------------------------------------
    let nsec = 4u32;
    let headers = 20 + 40 * nsec;

    let mut offsets: Vec<u32> = Vec::new();
    let mut ptr = headers;
    for size in [
        text.len() as u32,
        rdata.len() as u32,
        data.len() as u32,
        debug.len() as u32,
    ] {
        offsets.push(ptr);
        ptr += align_up(size, 4);
    }
    let reloc_ptr_text = ptr;
    ptr += 10 * text_rel.len() as u32;
    let reloc_ptr_rdata = ptr;
    ptr += 10 * rdata_rel.len() as u32;
    let reloc_ptr_data = ptr;
    ptr += 10 * data_rel.len() as u32;

    // string table: symbol names longer than 8 bytes plus section names
    let mut strtab: Vec<u8> = vec![0, 0, 0, 0];
    let mut str_off: HashMap<String, u32> = HashMap::new();
    let intern = |s: &str, strtab: &mut Vec<u8>, str_off: &mut HashMap<String, u32>| -> u32 {
        if s.len() <= 8 {
            return 0;
        }
        if let Some(o) = str_off.get(s) {
            return *o;
        }
        let o = strtab.len() as u32;
        strtab.extend_from_slice(s.as_bytes());
        strtab.push(0);
        str_off.insert(s.to_string(), o);
        o
    };
    for s in &syms {
        intern(&s.name, &mut strtab, &mut str_off);
    }

    let sym_ptr = ptr;
    ptr += 18 * syms.len() as u32;
    ptr += strtab.len() as u32;

    let mut out: Vec<u8> = Vec::with_capacity(ptr as usize);

    // ---- COFF file header ------------------------------------------------
    out.extend_from_slice(&0x8664u16.to_le_bytes()); // machine amd64
    out.extend_from_slice(&(nsec as u16).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // timestamp
    out.extend_from_slice(&sym_ptr.to_le_bytes());
    out.extend_from_slice(&(syms.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // optional header size
    out.extend_from_slice(&0u16.to_le_bytes()); // characteristics

    // ---- section headers -------------------------------------------------
    out.extend_from_slice(&section_header(
        ".text",
        text.len() as u32,
        offsets[0],
        reloc_ptr_text,
        text_rel.len() as u16,
        IMAGE_SCN_CNT_CODE
            | IMAGE_SCN_MEM_EXECUTE
            | IMAGE_SCN_MEM_READ
            | IMAGE_SCN_ALIGN_16BYTES,
    ));
    out.extend_from_slice(&section_header(
        ".rdata",
        rdata.len() as u32,
        offsets[1],
        reloc_ptr_rdata,
        rdata_rel.len() as u16,
        IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ | IMAGE_SCN_ALIGN_8BYTES,
    ));
    out.extend_from_slice(&section_header(
        ".data",
        data.len() as u32,
        offsets[2],
        reloc_ptr_data,
        data_rel.len() as u16,
        IMAGE_SCN_CNT_INITIALIZED_DATA
            | IMAGE_SCN_MEM_READ
            | IMAGE_SCN_MEM_WRITE
            | IMAGE_SCN_ALIGN_8BYTES,
    ));
    out.extend_from_slice(&section_header(
        ".debug$S",
        debug.len() as u32,
        offsets[3],
        0,
        0,
        IMAGE_SCN_CNT_INITIALIZED_DATA
            | IMAGE_SCN_MEM_READ
            | IMAGE_SCN_MEM_DISCARDABLE
            | IMAGE_SCN_ALIGN_1BYTES,
    ));

    // ---- section contents ------------------------------------------------
    out.extend_from_slice(&text);
    out.resize(offsets[1] as usize, 0);
    out.extend_from_slice(&rdata);
    out.resize(offsets[2] as usize, 0);
    out.extend_from_slice(&data);
    out.resize(offsets[3] as usize, 0);
    out.extend_from_slice(&debug);
    out.resize(reloc_ptr_text as usize, 0);

    // ---- relocations -----------------------------------------------------
    let emit_relocs = |out: &mut Vec<u8>, rels: &[Reloc]| {
        for r in rels {
            let mut rec = [0u8; 10];
            match r {
                Reloc::Rel32 { at, sym, addend } => {
                    put_u32(&mut rec, 0, *at);
                    put_u32(&mut rec, 4, *sym);
                    put_u16(&mut rec, 8, IMAGE_REL_AMD64_REL32);
                    let _ = addend; // stored in the section contents
                }
                Reloc::Abs64 { at, sym, addend } => {
                    put_u32(&mut rec, 0, *at);
                    put_u32(&mut rec, 4, *sym);
                    put_u16(&mut rec, 8, IMAGE_REL_AMD64_ADDR64);
                    let _ = addend;
                }
            }
            out.extend_from_slice(&rec);
        }
    };
    emit_relocs(&mut out, &text_rel);
    emit_relocs(&mut out, &rdata_rel);
    emit_relocs(&mut out, &data_rel);
    out.resize(sym_ptr as usize, 0);

    // ---- symbol table ----------------------------------------------------
    for s in &syms {
        let mut rec = [0u8; 18];
        if s.name.len() <= 8 {
            let nb = s.name.as_bytes();
            rec[..nb.len()].copy_from_slice(nb);
        } else {
            let o = str_off[&s.name];
            put_u32(&mut rec, 4, o);
        }
        put_u32(&mut rec, 8, s.value);
        put_u16(&mut rec, 12, s.section as u16);
        put_u16(&mut rec, 14, s.typ);
        rec[16] = s.class;
        rec[17] = s.aux;
        out.extend_from_slice(&rec);
    }

    // ---- string table ----------------------------------------------------
    let total = strtab.len() as u32;
    strtab[0..4].copy_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&strtab);

    let _ = N_DEBUG;
    Ok(out)
}
