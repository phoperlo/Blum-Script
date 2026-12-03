//! ELF64 relocatable object writer (`ET_REL`, `EM_X86_64`).
//!
//! The Linux counterpart of [`crate::coff`]: the same machine code and the same
//! relocation list, but described with ELF sections, a `.symtab`, relocations
//! and debug information.  `ld`/`lld`/`gcc` can link the result with C code, or
//! it can be inspected with `readelf` and debugged with `gdb`.
//!
//! Sections
//! --------
//! * `.text`, `.rdata`, `.data` — code, literals, runtime header + globals;
//! * `.rela.text`, `.rela.data` — `R_X86_64_PC32` / `R_X86_64_64`;
//! * `.debug_abbrev`, `.debug_info`, `.debug_line`, `.debug_str` — a minimal
//!   DWARF compile unit built from [`crate::dwarf`];
//! * `.rela.debug_info`, `.rela.debug_line` — address relocations so the
//!   debugger sees the final `.text` address;
//! * `.note.GNU-stack` — tells linkers the object does not need an executable
//!   stack.
//!
//! Every PC-relative fixup becomes `R_X86_64_PC32` against the matching
//! section symbol; local jumps are resolved in place because their target is
//! known when the object is written.

use crate::dwarf;
use crate::x64::{Asm, Fixup};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

const SHT_PROGBITS: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;
const SHT_RELA: u32 = 4;

const SHF_WRITE: u64 = 0x1;
const SHF_ALLOC: u64 = 0x2;
const SHF_EXECINSTR: u64 = 0x4;

const STB_LOCAL: u8 = 0;
const STB_GLOBAL: u8 = 1;
const STT_OBJECT: u8 = 1;
const STT_FUNC: u8 = 2;
const STT_SECTION: u8 = 3;

const R_X86_64_64: u32 = 1;
const R_X86_64_PC32: u32 = 2;

// Section indices.  `.shstrtab` must stay at its historical index because the
// ELF header points at it; the rest is internal.
const SEC_TEXT: u32 = 1;
const SEC_RDATA: u32 = 2;
const SEC_DATA: u32 = 3;
const SEC_RELA_TEXT: u32 = 4;
const SEC_RELA_DATA: u32 = 5;
const SEC_SYMTAB: u32 = 6;
const SEC_STRTAB: u32 = 7;
const SEC_SHSTRTAB: u32 = 8;
const SEC_DEBUG_ABBREV: u32 = 9;
const SEC_DEBUG_INFO: u32 = 10;
const SEC_DEBUG_LINE: u32 = 11;
const SEC_DEBUG_STR: u32 = 12;
const SEC_RELA_DEBUG_INFO: u32 = 13;
const SEC_RELA_DEBUG_LINE: u32 = 14;
const SEC_GNU_STACK: u32 = 15;
const NSEC: u32 = 16;

pub struct Object<'a> {
    pub asm: &'a Asm,
    pub rdata: &'a [u8],
    pub data: &'a [u8],
    pub fns: &'a [(String, u32)],
    pub globals: &'a [(String, u32)],
    pub entry: u32,
    pub lines: &'a [(u32, u32)],
    pub source: &'a str,
}

struct Sym {
    name: String,
    info: u8,
    shndx: u16,
    value: u64,
}

impl Sym {
    fn new(name: &str, bind: u8, typ: u8, shndx: u16, value: u64) -> Sym {
        Sym {
            name: name.to_string(),
            info: (bind << 4) | typ,
            shndx,
            value,
        }
    }
}

struct Rela {
    offset: u64,
    sym: u32,
    typ: u32,
    addend: i64,
}

fn align_up(v: u64, a: u64) -> u64 {
    (v + a - 1) / a * a
}

fn put_u16(buf: &mut [u8], at: usize, v: u16) {
    buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn put_u32(buf: &mut [u8], at: usize, v: u32) {
    buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_u64(buf: &mut [u8], at: usize, v: u64) {
    buf[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

pub fn build(obj: &Object) -> Result<Vec<u8>, String> {
    let asm = obj.asm;

    let mut text = asm.code.clone();
    let pad = align_up(text.len() as u64, 16) as usize - text.len();
    text.extend(std::iter::repeat(0u8).take(pad));

    let mut rdata = obj.rdata.to_vec();
    while rdata.len() % 8 != 0 {
        rdata.push(0);
    }
    let mut data = obj.data.to_vec();
    while data.len() % 8 != 0 {
        data.push(0);
    }

    // ---- debug information ----------------------------------------------
    let debug = dwarf::build(
        obj.lines,
        asm.code.len() as u32,
        obj.source,
        None,
    );

    // ---- symbols ---------------------------------------------------------
    // 0 = null, 1..=3 = section symbols, then globals.
    let mut syms: Vec<Sym> = vec![
        Sym::new("", STB_LOCAL, 0, 0, 0),
        Sym::new("", STB_LOCAL, STT_SECTION, SEC_TEXT as u16, 0),
        Sym::new("", STB_LOCAL, STT_SECTION, SEC_RDATA as u16, 0),
        Sym::new("", STB_LOCAL, STT_SECTION, SEC_DATA as u16, 0),
    ];
    let first_global = syms.len() as u32;
    let mut index: HashMap<String, u32> = HashMap::new();
    let push = |syms: &mut Vec<Sym>, index: &mut HashMap<String, u32>, s: Sym| -> u32 {
        let i = syms.len() as u32;
        index.insert(s.name.clone(), i);
        syms.push(s);
        i
    };

    for (name, off) in obj.fns {
        if !index.contains_key(name) {
            push(
                &mut syms,
                &mut index,
                Sym::new(name, STB_GLOBAL, STT_FUNC, SEC_TEXT as u16, *off as u64),
            );
        }
    }
    for (name, off) in obj.globals {
        if !index.contains_key(name) {
            push(
                &mut syms,
                &mut index,
                Sym::new(name, STB_GLOBAL, STT_OBJECT, SEC_DATA as u16, *off as u64),
            );
        }
    }
    push(
        &mut syms,
        &mut index,
        Sym::new(
            "blumsc_start",
            STB_GLOBAL,
            STT_FUNC,
            SEC_TEXT as u16,
            obj.entry as u64,
        ),
    );

    // Exported pointer to the entry point, like the COFF writer.
    let entry_ptr_off = data.len() as u64;
    data.extend_from_slice(&0u64.to_le_bytes());
    push(
        &mut syms,
        &mut index,
        Sym::new(
            "__blumsc_entry_ptr",
            STB_GLOBAL,
            STT_OBJECT,
            SEC_DATA as u16,
            entry_ptr_off,
        ),
    );

    // ---- relocations -----------------------------------------------------
    let mut rela_text: Vec<Rela> = Vec::new();
    let mut rela_data: Vec<Rela> = Vec::new();
    let mut rela_debug_info: Vec<Rela> = Vec::new();
    let mut rela_debug_line: Vec<Rela> = Vec::new();

    for (at, fix) in &asm.fixups {
        let a = *at as usize;
        if a + 4 > text.len() {
            return Err("internal: fixup outside .text".into());
        }
        match fix {
            Fixup::Local(l) => {
                let target = asm.labels[*l as usize]
                    .ok_or_else(|| format!("internal: unbound label #{}", l))?;
                put_u32(&mut text, a, (target as i64 - (*at as i64 + 4)) as u32);
            }
            Fixup::Rdata(o) => {
                put_u32(&mut text, a, 0);
                rela_text.push(Rela {
                    offset: *at as u64,
                    sym: SEC_RDATA,
                    typ: R_X86_64_PC32,
                    addend: *o as i64 - 4,
                });
            }
            Fixup::Data(o) => {
                put_u32(&mut text, a, 0);
                rela_text.push(Rela {
                    offset: *at as u64,
                    sym: SEC_DATA,
                    typ: R_X86_64_PC32,
                    addend: *o as i64 - 4,
                });
            }
            Fixup::DataAfter(o, n) => {
                put_u32(&mut text, a, 0);
                rela_text.push(Rela {
                    offset: *at as u64,
                    sym: SEC_DATA,
                    typ: R_X86_64_PC32,
                    addend: *o as i64 - *n as i64 - 4,
                });
            }
            Fixup::Iat(i) => {
                return Err(format!(
                    "internal: import #{} in a Linux object (no import table)",
                    i
                ))
            }
        }
    }

    let entry_sym = index["blumsc_start"];
    rela_data.push(Rela {
        offset: entry_ptr_off,
        sym: entry_sym,
        typ: R_X86_64_64,
        addend: 0,
    });

    for (at, addend) in &debug.info_relocs {
        rela_debug_info.push(Rela {
            offset: *at,
            sym: SEC_TEXT,
            typ: R_X86_64_64,
            addend: *addend as i64,
        });
    }
    for (at, addend) in &debug.line_relocs {
        rela_debug_line.push(Rela {
            offset: *at,
            sym: SEC_TEXT,
            typ: R_X86_64_64,
            addend: *addend as i64,
        });
    }

    // ---- string tables ---------------------------------------------------
    let mut strtab: Vec<u8> = vec![0];
    let mut str_off: HashMap<String, u32> = HashMap::new();
    for s in &syms {
        if s.name.is_empty() {
            continue;
        }
        if !str_off.contains_key(&s.name) {
            let o = strtab.len() as u32;
            strtab.extend_from_slice(s.name.as_bytes());
            strtab.push(0);
            str_off.insert(s.name.clone(), o);
        }
    }

    let names = [
        ".text",
        ".rdata",
        ".data",
        ".rela.text",
        ".rela.data",
        ".symtab",
        ".strtab",
        ".shstrtab",
        ".debug_abbrev",
        ".debug_info",
        ".debug_line",
        ".debug_str",
        ".rela.debug_info",
        ".rela.debug_line",
        ".note.GNU-stack",
    ];
    let mut shstrtab: Vec<u8> = vec![0];
    let mut name_off: HashMap<&str, u32> = HashMap::new();
    for n in names {
        let o = shstrtab.len() as u32;
        shstrtab.extend_from_slice(n.as_bytes());
        shstrtab.push(0);
        name_off.insert(n, o);
    }

    // ---- file layout -----------------------------------------------------
    let mut off = 64u64;
    let place = |off: &mut u64, len: u64, align: u64| -> u64 {
        let at = align_up(*off, align);
        *off = at + len;
        at
    };
    let text_off = place(&mut off, text.len() as u64, 16);
    let rdata_off = place(&mut off, rdata.len() as u64, 8);
    let data_off = place(&mut off, data.len() as u64, 8);
    let rela_text_off = place(&mut off, 24 * rela_text.len() as u64, 8);
    let rela_data_off = place(&mut off, 24 * rela_data.len() as u64, 8);
    let symtab_off = place(&mut off, 24 * syms.len() as u64, 8);
    let strtab_off = place(&mut off, strtab.len() as u64, 1);
    let shstrtab_off = place(&mut off, shstrtab.len() as u64, 1);
    let abbrev_off = place(&mut off, debug.abbrev.len() as u64, 1);
    let info_off = place(&mut off, debug.info.len() as u64, 1);
    let line_off = place(&mut off, debug.line.len() as u64, 1);
    let debug_str_off = place(&mut off, debug.str_.len() as u64, 1);
    let rela_info_off = place(&mut off, 24 * rela_debug_info.len() as u64, 8);
    let rela_line_off = place(&mut off, 24 * rela_debug_line.len() as u64, 8);
    let note_off = place(&mut off, 0, 1);
    let shoff = align_up(off, 8);
    let total = shoff + 64 * NSEC as u64;

    let mut out = vec![0u8; total as usize];

    // ---- ELF header ------------------------------------------------------
    out[0..4].copy_from_slice(b"\x7fELF");
    out[4] = 2; // ELFCLASS64
    out[5] = 1; // ELFDATA2LSB
    out[6] = 1; // EV_CURRENT
    put_u16(&mut out, 16, 1); // ET_REL
    put_u16(&mut out, 18, 62); // EM_X86_64
    put_u32(&mut out, 20, 1);
    put_u64(&mut out, 40, shoff);
    put_u16(&mut out, 52, 64);
    put_u16(&mut out, 58, 64);
    put_u16(&mut out, 60, NSEC as u16);
    put_u16(&mut out, 62, SEC_SHSTRTAB as u16);

    // ---- section bodies --------------------------------------------------
    out[text_off as usize..text_off as usize + text.len()].copy_from_slice(&text);
    out[rdata_off as usize..rdata_off as usize + rdata.len()].copy_from_slice(&rdata);
    out[data_off as usize..data_off as usize + data.len()].copy_from_slice(&data);
    out[abbrev_off as usize..abbrev_off as usize + debug.abbrev.len()]
        .copy_from_slice(&debug.abbrev);
    out[info_off as usize..info_off as usize + debug.info.len()].copy_from_slice(&debug.info);
    out[line_off as usize..line_off as usize + debug.line.len()].copy_from_slice(&debug.line);
    out[debug_str_off as usize..debug_str_off as usize + debug.str_.len()]
        .copy_from_slice(&debug.str_);

    let put_relas = |buf: &mut Vec<u8>, base: u64, list: &[Rela]| {
        for (i, r) in list.iter().enumerate() {
            let at = base as usize + i * 24;
            put_u64(buf, at, r.offset);
            put_u64(
                buf,
                at + 8,
                ((r.sym as u64) << 32) | r.typ as u64,
            );
            put_u64(buf, at + 16, r.addend as u64);
        }
    };
    put_relas(&mut out, rela_text_off, &rela_text);
    put_relas(&mut out, rela_data_off, &rela_data);
    put_relas(&mut out, rela_info_off, &rela_debug_info);
    put_relas(&mut out, rela_line_off, &rela_debug_line);

    for (i, s) in syms.iter().enumerate() {
        let at = symtab_off as usize + i * 24;
        put_u32(&mut out, at, *str_off.get(&s.name).unwrap_or(&0));
        out[at + 4] = s.info;
        put_u16(&mut out, at + 6, s.shndx);
        put_u64(&mut out, at + 8, s.value);
    }
    out[strtab_off as usize..strtab_off as usize + strtab.len()].copy_from_slice(&strtab);
    out[shstrtab_off as usize..shstrtab_off as usize + shstrtab.len()].copy_from_slice(&shstrtab);
    let _ = note_off; // zero-sized, nothing to copy

    // ---- section headers -------------------------------------------------
    let shdr = |buf: &mut [u8], i: u32, name: &str, typ: u32, flags: u64, offset: u64, size: u64, link: u32, info: u32, align: u64, entsize: u64| {
        let at = shoff as usize + i as usize * 64;
        let n = if i == 0 { 0 } else { name_off[name] };
        put_u32(buf, at, n);
        put_u32(buf, at + 4, typ);
        put_u64(buf, at + 8, flags);
        put_u64(buf, at + 24, offset);
        put_u64(buf, at + 32, size);
        put_u32(buf, at + 40, link);
        put_u32(buf, at + 44, info);
        put_u64(buf, at + 48, align);
        put_u64(buf, at + 56, entsize);
    };

    shdr(&mut out, 0, "", 0, 0, 0, 0, 0, 0, 0, 0);
    shdr(
        &mut out,
        SEC_TEXT,
        ".text",
        SHT_PROGBITS,
        SHF_ALLOC | SHF_EXECINSTR,
        text_off,
        text.len() as u64,
        0,
        0,
        16,
        0,
    );
    shdr(
        &mut out,
        SEC_RDATA,
        ".rdata",
        SHT_PROGBITS,
        SHF_ALLOC,
        rdata_off,
        rdata.len() as u64,
        0,
        0,
        8,
        0,
    );
    shdr(
        &mut out,
        SEC_DATA,
        ".data",
        SHT_PROGBITS,
        SHF_ALLOC | SHF_WRITE,
        data_off,
        data.len() as u64,
        0,
        0,
        8,
        0,
    );
    shdr(
        &mut out,
        SEC_RELA_TEXT,
        ".rela.text",
        SHT_RELA,
        0,
        rela_text_off,
        24 * rela_text.len() as u64,
        SEC_SYMTAB,
        SEC_TEXT,
        8,
        24,
    );
    shdr(
        &mut out,
        SEC_RELA_DATA,
        ".rela.data",
        SHT_RELA,
        0,
        rela_data_off,
        24 * rela_data.len() as u64,
        SEC_SYMTAB,
        SEC_DATA,
        8,
        24,
    );
    shdr(
        &mut out,
        SEC_SYMTAB,
        ".symtab",
        SHT_SYMTAB,
        0,
        symtab_off,
        24 * syms.len() as u64,
        SEC_STRTAB,
        first_global,
        8,
        24,
    );
    shdr(
        &mut out,
        SEC_STRTAB,
        ".strtab",
        SHT_STRTAB,
        0,
        strtab_off,
        strtab.len() as u64,
        0,
        0,
        1,
        0,
    );
    shdr(
        &mut out,
        SEC_SHSTRTAB,
        ".shstrtab",
        SHT_STRTAB,
        0,
        shstrtab_off,
        shstrtab.len() as u64,
        0,
        0,
        1,
        0,
    );
    shdr(
        &mut out,
        SEC_DEBUG_ABBREV,
        ".debug_abbrev",
        SHT_PROGBITS,
        0,
        abbrev_off,
        debug.abbrev.len() as u64,
        0,
        0,
        1,
        0,
    );
    shdr(
        &mut out,
        SEC_DEBUG_INFO,
        ".debug_info",
        SHT_PROGBITS,
        0,
        info_off,
        debug.info.len() as u64,
        0,
        0,
        1,
        0,
    );
    shdr(
        &mut out,
        SEC_DEBUG_LINE,
        ".debug_line",
        SHT_PROGBITS,
        0,
        line_off,
        debug.line.len() as u64,
        0,
        0,
        1,
        0,
    );
    shdr(
        &mut out,
        SEC_DEBUG_STR,
        ".debug_str",
        SHT_PROGBITS,
        0,
        debug_str_off,
        debug.str_.len() as u64,
        0,
        0,
        1,
        0,
    );
    shdr(
        &mut out,
        SEC_RELA_DEBUG_INFO,
        ".rela.debug_info",
        SHT_RELA,
        0,
        rela_info_off,
        24 * rela_debug_info.len() as u64,
        SEC_SYMTAB,
        SEC_DEBUG_INFO,
        8,
        24,
    );
    shdr(
        &mut out,
        SEC_RELA_DEBUG_LINE,
        ".rela.debug_line",
        SHT_RELA,
        0,
        rela_line_off,
        24 * rela_debug_line.len() as u64,
        SEC_SYMTAB,
        SEC_DEBUG_LINE,
        8,
        24,
    );
    shdr(
        &mut out,
        SEC_GNU_STACK,
        ".note.GNU-stack",
        SHT_PROGBITS,
        0,
        note_off,
        0,
        0,
        0,
        1,
        0,
    );

    Ok(out)
}

pub fn write_obj(path: &Path, obj: &Object) -> Result<(), String> {
    let image = build(obj)?;
    fs::write(path, &image).map_err(|e| format!("cannot write '{}': {}", path.display(), e))
}
