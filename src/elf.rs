//! Minimal ELF64 (Linux x86-64) executable writer.
//!
//! This mirrors [`crate::pe`]: the code generator produces one flat buffer of
//! machine code plus `.rdata`/`.data` blobs and a list of relocations, and the
//! writer lays them out as a static ELF image.  No interpreter, no dynamic
//! linker and no libc: every runtime routine is emitted by the compiler and
//! talks to the kernel through raw `syscall` instructions.
//!
//! Layout
//! ------
//! ```text
//!   0x400000 + 0x000   ELF header + program headers (R+X segment)
//!   0x400000 + 0x1000  .text
//!   ...                .rdata   (R)
//!   ...                .data    (RW)
//!   ...                .debug_*/.symtab/.strtab/.shstrtab (not mapped)
//! ```
//!
//! Every loaded section starts on a page boundary and its virtual address is
//! `IMAGE_BASE + file_offset`, so `p_offset % p_align == p_vaddr % p_align`
//! as the ELF specification requires.  Debug sections and the symbol table are
//! placed after `.data`, outside every `PT_LOAD`, and are described by a
//! section header table at the end of the file.  That is enough for `gdb` to
//! map machine-code offsets back to `.blm` source lines.

use crate::dwarf;
use crate::x64::{Asm, Fixup};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

const IMAGE_BASE: u64 = 0x40_0000;
const PAGE: u64 = 0x1000;

const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;

const ET_EXEC: u16 = 2;
const EM_X86_64: u16 = 62;
const EHDR_SIZE: u16 = 64;
const PHDR_SIZE: u16 = 56;
const NPHDR: u16 = 3;

const SHT_PROGBITS: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;

const SHF_WRITE: u64 = 0x1;
const SHF_ALLOC: u64 = 0x2;
const SHF_EXECINSTR: u64 = 0x4;

const STB_LOCAL: u8 = 0;
const STB_GLOBAL: u8 = 1;
const STT_OBJECT: u8 = 1;
const STT_FUNC: u8 = 2;
const STT_SECTION: u8 = 3;

// Section indices.
const SEC_TEXT: u32 = 1;
const SEC_RDATA: u32 = 2;
const SEC_DATA: u32 = 3;
const SEC_SYMTAB: u32 = 4;
const SEC_STRTAB: u32 = 5;
const SEC_SHSTRTAB: u32 = 6;
const SEC_DEBUG_ABBREV: u32 = 7;
const SEC_DEBUG_INFO: u32 = 8;
const SEC_DEBUG_LINE: u32 = 9;
const SEC_DEBUG_STR: u32 = 10;
const SEC_GNU_STACK: u32 = 11;
const NSEC: u32 = 12;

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

/// Resolve every relocation in `asm.code` for a static image at [`IMAGE_BASE`].
///
/// `lines`/`source` are the debug markers collected by the code generator; the
/// writer turns them into DWARF sections so `gdb` shows `.blm` lines.
pub fn link(
    asm: &Asm,
    rdata: &[u8],
    data: &[u8],
    entry: u32,
    fns: &[(String, u32)],
    globals: &[(String, u32)],
    lines: &[(u32, u32)],
    source: &str,
) -> Result<Vec<u8>, String> {
    let text_len = asm.code.len() as u64;
    let text_off = PAGE;
    let rdata_off = align_up(text_off + text_len, PAGE);
    let data_off = align_up(rdata_off + rdata.len() as u64, PAGE);

    let text_va = IMAGE_BASE + text_off;
    let rdata_va = IMAGE_BASE + rdata_off;
    let data_va = IMAGE_BASE + data_off;

    let mut code = asm.code.clone();
    for (at, fix) in &asm.fixups {
        let a = *at as usize;
        if a + 4 > code.len() {
            return Err("internal: fixup outside .text".into());
        }
        let here = text_va as i64 + *at as i64 + 4;
        let disp: i64 = match fix {
            Fixup::Local(l) => {
                let target = asm.labels[*l as usize]
                    .ok_or_else(|| format!("internal: unbound label #{}", l))?;
                text_va as i64 + target as i64 - here
            }
            Fixup::Rdata(o) => rdata_va as i64 + *o as i64 - here,
            Fixup::Data(o) => data_va as i64 + *o as i64 - here,
            Fixup::DataAfter(o, n) => data_va as i64 + *o as i64 - (here + *n as i64),
            Fixup::Iat(i) => {
                return Err(format!(
                    "internal: import #{} in a Linux image (no dynamic symbols)",
                    i
                ))
            }
        };
        if disp < i32::MIN as i64 || disp > i32::MAX as i64 {
            return Err("internal: relocation out of range, image too large".into());
        }
        code[a..a + 4].copy_from_slice(&(disp as i32).to_le_bytes());
    }

    // ---- debug information ----------------------------------------------
    let debug = dwarf::build(lines, asm.code.len() as u32, source, Some(text_va));

    // ---- symbols ---------------------------------------------------------
    let mut syms: Vec<Sym> = vec![
        Sym::new("", STB_LOCAL, 0, 0, 0),
        Sym::new("", STB_LOCAL, STT_SECTION, SEC_TEXT as u16, 0),
        Sym::new("", STB_LOCAL, STT_SECTION, SEC_RDATA as u16, 0),
        Sym::new("", STB_LOCAL, STT_SECTION, SEC_DATA as u16, 0),
    ];
    let first_global = syms.len() as u32;
    let mut index: HashMap<String, u32> = HashMap::new();
    fn push(syms: &mut Vec<Sym>, index: &mut HashMap<String, u32>, s: Sym) -> u32 {
        let i = syms.len() as u32;
        index.insert(s.name.clone(), i);
        syms.push(s);
        i
    }
    for (name, off) in fns {
        if !index.contains_key(name) {
            push(
                &mut syms,
                &mut index,
                Sym::new(
                    name,
                    STB_GLOBAL,
                    STT_FUNC,
                    SEC_TEXT as u16,
                    text_va + *off as u64,
                ),
            );
        }
    }
    for (name, off) in globals {
        if !index.contains_key(name) {
            push(
                &mut syms,
                &mut index,
                Sym::new(
                    name,
                    STB_GLOBAL,
                    STT_OBJECT,
                    SEC_DATA as u16,
                    data_va + *off as u64,
                ),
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
            text_va + entry as u64,
        ),
    );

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
        ".symtab",
        ".strtab",
        ".shstrtab",
        ".debug_abbrev",
        ".debug_info",
        ".debug_line",
        ".debug_str",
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

    // ---- file layout ----
    // The first segment covers the headers and the text, which lives at
    // `text_off` inside it, so its file size is `text_off + text_len`.
    let text_size = text_off + text_len;
    let mut off = data_off + data.len() as u64;
    let mut place = |len: u64, align: u64| -> u64 {
        let at = align_up(off, align);
        off = at + len;
        at
    };
    let symtab_off = place(24 * syms.len() as u64, 8);
    let strtab_off = place(strtab.len() as u64, 1);
    let shstrtab_off = place(shstrtab.len() as u64, 1);
    let abbrev_off = place(debug.abbrev.len() as u64, 1);
    let info_off = place(debug.info.len() as u64, 1);
    let line_off = place(debug.line.len() as u64, 1);
    let debug_str_off = place(debug.str_.len() as u64, 1);
    let note_off = place(0, 1);
    let shoff = align_up(off, 8);
    let total = shoff + 64 * NSEC as u64;

    let mut out = vec![0u8; total as usize];

    // ---- ELF header ----
    out[0..4].copy_from_slice(b"\x7fELF");
    out[4] = 2; // ELFCLASS64
    out[5] = 1; // ELFDATA2LSB
    out[6] = 1; // EV_CURRENT
    out[7] = 0; // ELFOSABI_SYSV
    put_u16(&mut out, 16, ET_EXEC);
    put_u16(&mut out, 18, EM_X86_64);
    put_u32(&mut out, 20, 1); // EV_CURRENT
    put_u64(&mut out, 24, text_va + entry as u64);
    put_u64(&mut out, 32, EHDR_SIZE as u64); // e_phoff
    put_u64(&mut out, 40, shoff); // e_shoff
    put_u32(&mut out, 48, 0); // e_flags
    put_u16(&mut out, 52, EHDR_SIZE);
    put_u16(&mut out, 54, PHDR_SIZE);
    put_u16(&mut out, 56, NPHDR);
    put_u16(&mut out, 58, 64); // e_shentsize
    put_u16(&mut out, 60, NSEC as u16); // e_shnum
    put_u16(&mut out, 62, SEC_SHSTRTAB as u16); // e_shstrndx

    // ---- program headers ----
    let ph = |buf: &mut [u8], i: usize, flags: u32, off: u64, vaddr: u64, size: u64| {
        let at = EHDR_SIZE as usize + i * PHDR_SIZE as usize;
        put_u32(buf, at, PT_LOAD);
        put_u32(buf, at + 4, flags);
        put_u64(buf, at + 8, off);
        put_u64(buf, at + 16, vaddr);
        put_u64(buf, at + 24, vaddr);
        put_u64(buf, at + 32, size);
        put_u64(buf, at + 40, size);
        put_u64(buf, at + 48, PAGE);
    };
    ph(&mut out, 0, PF_R | PF_X, 0, IMAGE_BASE, text_size);
    ph(&mut out, 1, PF_R, rdata_off, rdata_va, rdata.len() as u64);
    ph(&mut out, 2, PF_R | PF_W, data_off, data_va, data.len() as u64);

    // ---- section bodies ----
    out[text_off as usize..text_off as usize + code.len()].copy_from_slice(&code);
    out[rdata_off as usize..rdata_off as usize + rdata.len()].copy_from_slice(rdata);
    out[data_off as usize..data_off as usize + data.len()].copy_from_slice(data);
    out[abbrev_off as usize..abbrev_off as usize + debug.abbrev.len()]
        .copy_from_slice(&debug.abbrev);
    out[info_off as usize..info_off as usize + debug.info.len()].copy_from_slice(&debug.info);
    out[line_off as usize..line_off as usize + debug.line.len()].copy_from_slice(&debug.line);
    out[debug_str_off as usize..debug_str_off as usize + debug.str_.len()]
        .copy_from_slice(&debug.str_);
    out[strtab_off as usize..strtab_off as usize + strtab.len()].copy_from_slice(&strtab);
    out[shstrtab_off as usize..shstrtab_off as usize + shstrtab.len()].copy_from_slice(&shstrtab);
    let _ = note_off; // zero-sized, nothing to copy

    for (i, s) in syms.iter().enumerate() {
        let at = symtab_off as usize + i * 24;
        put_u32(&mut out, at, *str_off.get(&s.name).unwrap_or(&0));
        out[at + 4] = s.info;
        put_u16(&mut out, at + 6, s.shndx);
        put_u64(&mut out, at + 8, s.value);
    }

    // ---- section headers -------------------------------------------------
    let shdr = |buf: &mut [u8], i: u32, name: &str, typ: u32, flags: u64, addr: u64, offset: u64, size: u64, link: u32, info: u32, align: u64, entsize: u64| {
        let at = shoff as usize + i as usize * 64;
        let n = if i == 0 { 0 } else { name_off[name] };
        put_u32(buf, at, n);
        put_u32(buf, at + 4, typ);
        put_u64(buf, at + 8, flags);
        put_u64(buf, at + 16, addr);
        put_u64(buf, at + 24, offset);
        put_u64(buf, at + 32, size);
        put_u32(buf, at + 40, link);
        put_u32(buf, at + 44, info);
        put_u64(buf, at + 48, align);
        put_u64(buf, at + 56, entsize);
    };

    shdr(&mut out, 0, "", 0, 0, 0, 0, 0, 0, 0, 0, 0);
    shdr(
        &mut out,
        SEC_TEXT,
        ".text",
        SHT_PROGBITS,
        SHF_ALLOC | SHF_EXECINSTR,
        text_va,
        text_off,
        text_len,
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
        rdata_va,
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
        data_va,
        data_off,
        data.len() as u64,
        0,
        0,
        8,
        0,
    );
    shdr(
        &mut out,
        SEC_SYMTAB,
        ".symtab",
        SHT_SYMTAB,
        0,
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
        SEC_GNU_STACK,
        ".note.GNU-stack",
        SHT_PROGBITS,
        0,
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

pub fn write_exe(
    path: &Path,
    asm: &Asm,
    rdata: &[u8],
    data: &[u8],
    entry: u32,
    fns: &[(String, u32)],
    globals: &[(String, u32)],
    lines: &[(u32, u32)],
    source: &str,
) -> Result<(), String> {
    let image = link(asm, rdata, data, entry, fns, globals, lines, source)?;
    fs::write(path, &image).map_err(|e| format!("cannot write '{}': {}", path.display(), e))?;
    // Make the file executable: `build` may be the only step before running.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            let mut perm = meta.permissions();
            perm.set_mode(perm.mode() | 0o755);
            let _ = fs::set_permissions(path, perm);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Shared objects (.so)
// ---------------------------------------------------------------------------

const ET_DYN: u16 = 3;
const PT_DYNAMIC: u32 = 2;
const PT_GNU_STACK: u32 = 0x6474_e551;
const SHT_HASH: u32 = 5;
const SHT_DYNAMIC: u32 = 6;
const SHT_DYNSYM: u32 = 11;

const DT_NULL: i64 = 0;
const DT_HASH: i64 = 4;
const DT_STRTAB: i64 = 5;
const DT_SYMTAB: i64 = 6;
const DT_STRSZ: i64 = 10;
const DT_SYMENT: i64 = 11;
const DT_INIT: i64 = 12;
const DT_SONAME: i64 = 14;

fn elf_hash(name: &str) -> u32 {
    let mut h: u32 = 0;
    for b in name.bytes() {
        h = (h << 4).wrapping_add(b as u32);
        let g = h & 0xf000_0000;
        if g != 0 {
            h ^= g >> 24;
        }
        h &= !g;
    }
    h
}

/// Write a Linux shared object (`ET_DYN`) with an exported dynamic symbol table.
#[allow(clippy::too_many_arguments)]
pub fn write_so(
    path: &Path,
    asm: &Asm,
    rdata: &[u8],
    data: &[u8],
    init: u32,
    fns: &[(String, u32)],
    globals: &[(String, u32)],
    lines: &[(u32, u32)],
    source: &str,
    soname: &str,
) -> Result<(), String> {
    let image = link_so(asm, rdata, data, init, fns, globals, lines, source, soname)?;
    fs::write(path, &image).map_err(|e| format!("cannot write '{}': {}", path.display(), e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            let mut perm = meta.permissions();
            perm.set_mode(perm.mode() | 0o755);
            let _ = fs::set_permissions(path, perm);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn link_so(
    asm: &Asm,
    rdata: &[u8],
    data: &[u8],
    init: u32,
    fns: &[(String, u32)],
    globals: &[(String, u32)],
    lines: &[(u32, u32)],
    source: &str,
    soname: &str,
) -> Result<Vec<u8>, String> {
    const SEC_TEXT: u32 = 1;
    const SEC_RDATA: u32 = 2;
    const SEC_DATA: u32 = 3;
    const SEC_DYNSYM: u32 = 4;
    const SEC_DYNSTR: u32 = 5;
    const SEC_HASH: u32 = 6;
    const SEC_DYNAMIC: u32 = 7;
    const SEC_SYMTAB: u32 = 8;
    const SEC_STRTAB: u32 = 9;
    const SEC_SHSTRTAB: u32 = 10;
    const SEC_DEBUG_ABBREV: u32 = 11;
    const SEC_DEBUG_INFO: u32 = 12;
    const SEC_DEBUG_LINE: u32 = 13;
    const SEC_DEBUG_STR: u32 = 14;
    const SEC_GNU_STACK: u32 = 15;
    const NSEC: u32 = 16;

    let text_len = asm.code.len() as u64;
    let text_off = PAGE;
    let rdata_off = align_up(text_off + text_len, PAGE);
    let data_off = align_up(rdata_off + rdata.len() as u64, PAGE);

    // ET_DYN is based at 0, so virtual addresses are file offsets.
    let text_va = text_off;
    let rdata_va = rdata_off;
    let data_va = data_off;

    // ---- relocate code ----
    let mut code = asm.code.clone();
    for (at, fix) in &asm.fixups {
        let a = *at as usize;
        if a + 4 > code.len() {
            return Err("internal: fixup outside .text".into());
        }
        let here = text_va as i64 + *at as i64 + 4;
        let disp: i64 = match fix {
            Fixup::Local(l) => {
                let target = asm.labels[*l as usize]
                    .ok_or_else(|| format!("internal: unbound label #{}", l))?;
                text_va as i64 + target as i64 - here
            }
            Fixup::Rdata(o) => rdata_va as i64 + *o as i64 - here,
            Fixup::Data(o) => data_va as i64 + *o as i64 - here,
            Fixup::DataAfter(o, n) => data_va as i64 + *o as i64 - (here + *n as i64),
            Fixup::Iat(i) => {
                return Err(format!(
                    "internal: import #{} in a Linux shared object (no dynamic imports)",
                    i
                ))
            }
        };
        if disp < i32::MIN as i64 || disp > i32::MAX as i64 {
            return Err("internal: relocation out of range, image too large".into());
        }
        code[a..a + 4].copy_from_slice(&(disp as i32).to_le_bytes());
    }

    // ---- exported symbols ----
    struct Export {
        name: String,
        typ: u8,
        shndx: u16,
        value: u64,
        size: u64,
    }

    let mut exports: Vec<Export> = Vec::new();
    let mut sorted_fns = fns.to_vec();
    sorted_fns.sort_by_key(|(_, off)| *off);
    for (i, (name, off)) in sorted_fns.iter().enumerate() {
        let end = if i + 1 < sorted_fns.len() {
            sorted_fns[i + 1].1
        } else {
            text_len as u32
        };
        let size = end.saturating_sub(*off) as u64;
        exports.push(Export {
            name: name.clone(),
            typ: STT_FUNC,
            shndx: SEC_TEXT as u16,
            value: text_va + *off as u64,
            size,
        });
    }
    for (name, off) in globals {
        exports.push(Export {
            name: name.clone(),
            typ: STT_OBJECT,
            shndx: SEC_DATA as u16,
            value: data_va + *off as u64,
            size: 0,
        });
    }
    exports.sort_by(|a, b| a.name.cmp(&b.name));
    exports.dedup_by(|a, b| a.name == b.name);
    if exports.is_empty() {
        return Err("shared object has no exported functions or globals".into());
    }

    // ---- .dynstr ----
    let mut dynstr: Vec<u8> = vec![0];
    let soname_off = if soname.is_empty() {
        0
    } else {
        let o = dynstr.len() as u32;
        dynstr.extend_from_slice(soname.as_bytes());
        dynstr.push(0);
        o
    };
    let mut name_off: HashMap<String, u32> = HashMap::new();
    for e in &exports {
        let o = dynstr.len() as u32;
        dynstr.extend_from_slice(e.name.as_bytes());
        dynstr.push(0);
        name_off.insert(e.name.clone(), o);
    }

    // ---- .dynsym ----
    let mut dynsym = vec![0u8; 24]; // null symbol
    for e in &exports {
        let at = dynsym.len();
        dynsym.resize(at + 24, 0);
        put_u32(&mut dynsym, at, name_off[&e.name]);
        dynsym[at + 4] = (STB_GLOBAL << 4) | e.typ;
        dynsym[at + 5] = 0;
        put_u16(&mut dynsym, at + 6, e.shndx);
        put_u64(&mut dynsym, at + 8, e.value);
        put_u64(&mut dynsym, at + 16, e.size);
    }

    // ---- .hash (SysV) ----
    let nsyms = exports.len() as u32 + 1;
    let nbucket = ((nsyms as f64).sqrt() as u32).max(1);
    let nchain = nsyms;
    let mut hash = vec![0u32; 2 + nbucket as usize + nchain as usize];
    hash[0] = nbucket;
    hash[1] = nchain;
    let buckets = 2usize;
    let chains = 2 + nbucket as usize;
    for (i, e) in exports.iter().enumerate() {
        let sym = i + 1;
        let h = (elf_hash(&e.name) % nbucket) as usize;
        hash[chains + sym] = hash[buckets + h];
        hash[buckets + h] = sym as u32;
    }
    let mut hash_bytes = vec![0u8; hash.len() * 4];
    for (i, v) in hash.iter().enumerate() {
        put_u32(&mut hash_bytes, i * 4, *v);
    }

    // ---- .dynamic ----
    let mut dynamic: Vec<u8> = Vec::new();
    let mut push_dyn = |tag: i64, val: u64| {
        dynamic.extend_from_slice(&tag.to_le_bytes());
        dynamic.extend_from_slice(&val.to_le_bytes());
    };

    // ---- debug information ----
    let debug = dwarf::build(lines, asm.code.len() as u32, source, Some(text_va));

    // ---- place mapped dynamic tables after .data ----
    let hash_off = align_up(data_off + data.len() as u64, 8);
    let dynsym_off = align_up(hash_off + hash_bytes.len() as u64, 8);
    let dynstr_off = dynsym_off + dynsym.len() as u64;
    let dyn_off = align_up(dynstr_off + dynstr.len() as u64, 8);

    push_dyn(DT_HASH, hash_off);
    push_dyn(DT_STRTAB, dynstr_off);
    push_dyn(DT_SYMTAB, dynsym_off);
    push_dyn(DT_STRSZ, dynstr.len() as u64);
    push_dyn(DT_SYMENT, 24);
    push_dyn(DT_INIT, text_va + init as u64);
    if !soname.is_empty() {
        push_dyn(DT_SONAME, soname_off as u64);
    }
    push_dyn(DT_NULL, 0);

    let rw_end = dyn_off + dynamic.len() as u64;

    // ---- .symtab / .strtab ----
    let mut syms: Vec<Sym> = vec![
        Sym::new("", STB_LOCAL, 0, 0, 0),
        Sym::new("", STB_LOCAL, STT_SECTION, SEC_TEXT as u16, 0),
        Sym::new("", STB_LOCAL, STT_SECTION, SEC_RDATA as u16, 0),
        Sym::new("", STB_LOCAL, STT_SECTION, SEC_DATA as u16, 0),
    ];
    let first_global = syms.len() as u32;
    let mut sym_index: HashMap<String, u32> = HashMap::new();
    let mut push_sym = |syms: &mut Vec<Sym>, s: Sym| {
        if sym_index.contains_key(&s.name) {
            return;
        }
        sym_index.insert(s.name.clone(), syms.len() as u32);
        syms.push(s);
    };
    for e in &exports {
        push_sym(
            &mut syms,
            Sym::new(&e.name, STB_GLOBAL, e.typ, e.shndx, e.value),
        );
    }
    push_sym(
        &mut syms,
        Sym::new(
            "blumsc_init",
            STB_GLOBAL,
            STT_FUNC,
            SEC_TEXT as u16,
            text_va + init as u64,
        ),
    );

    let mut strtab: Vec<u8> = vec![0];
    let mut str_off: HashMap<String, u32> = HashMap::new();
    for s in &syms {
        if s.name.is_empty() || str_off.contains_key(&s.name) {
            continue;
        }
        let o = strtab.len() as u32;
        strtab.extend_from_slice(s.name.as_bytes());
        strtab.push(0);
        str_off.insert(s.name.clone(), o);
    }

    let names = [
        ".text",
        ".rdata",
        ".data",
        ".dynsym",
        ".dynstr",
        ".hash",
        ".dynamic",
        ".symtab",
        ".strtab",
        ".shstrtab",
        ".debug_abbrev",
        ".debug_info",
        ".debug_line",
        ".debug_str",
        ".note.GNU-stack",
    ];
    let mut shstrtab: Vec<u8> = vec![0];
    let mut sh_name: HashMap<&str, u32> = HashMap::new();
    for n in names {
        let o = shstrtab.len() as u32;
        shstrtab.extend_from_slice(n.as_bytes());
        shstrtab.push(0);
        sh_name.insert(n, o);
    }

    // ---- file layout ----
    let mut off = rw_end;
    let mut place = |len: u64, align: u64| -> u64 {
        let at = align_up(off, align);
        off = at + len;
        at
    };
    let symtab_off = place(24 * syms.len() as u64, 8);
    let strtab_off = place(strtab.len() as u64, 1);
    let shstrtab_off = place(shstrtab.len() as u64, 1);
    let abbrev_off = place(debug.abbrev.len() as u64, 1);
    let info_off = place(debug.info.len() as u64, 1);
    let line_off = place(debug.line.len() as u64, 1);
    let debug_str_off = place(debug.str_.len() as u64, 1);
    let note_off = place(0, 1);
    let shoff = align_up(off, 8);
    let total = shoff + 64 * NSEC as u64;

    let mut out = vec![0u8; total as usize];

    // ---- ELF header ----
    out[0..4].copy_from_slice(b"\x7fELF");
    out[4] = 2; // ELFCLASS64
    out[5] = 1; // ELFDATA2LSB
    out[6] = 1; // EV_CURRENT
    out[7] = 0; // ELFOSABI_SYSV
    put_u16(&mut out, 16, ET_DYN);
    put_u16(&mut out, 18, EM_X86_64);
    put_u32(&mut out, 20, 1); // EV_CURRENT
    put_u64(&mut out, 24, text_va + init as u64); // e_entry
    put_u64(&mut out, 32, EHDR_SIZE as u64); // e_phoff
    put_u64(&mut out, 40, shoff); // e_shoff
    put_u32(&mut out, 48, 0); // e_flags
    put_u16(&mut out, 52, EHDR_SIZE);
    put_u16(&mut out, 54, PHDR_SIZE);
    put_u16(&mut out, 56, 5); // PT_LOAD x3 + PT_DYNAMIC + PT_GNU_STACK
    put_u16(&mut out, 58, 64); // e_shentsize
    put_u16(&mut out, 60, NSEC as u16);
    put_u16(&mut out, 62, SEC_SHSTRTAB as u16);

    // ---- program headers ----
    let ph = |buf: &mut [u8], i: usize, typ: u32, flags: u32, off: u64, vaddr: u64, size: u64, align: u64| {
        let at = EHDR_SIZE as usize + i * PHDR_SIZE as usize;
        put_u32(buf, at, typ);
        put_u32(buf, at + 4, flags);
        put_u64(buf, at + 8, off);
        put_u64(buf, at + 16, vaddr);
        put_u64(buf, at + 24, vaddr);
        put_u64(buf, at + 32, size);
        put_u64(buf, at + 40, size);
        put_u64(buf, at + 48, align);
    };
    ph(
        &mut out,
        0,
        PT_LOAD,
        PF_R | PF_X,
        0,
        0,
        text_off + text_len,
        PAGE,
    );
    ph(
        &mut out,
        1,
        PT_LOAD,
        PF_R,
        rdata_off,
        rdata_va,
        rdata.len() as u64,
        PAGE,
    );
    ph(
        &mut out,
        2,
        PT_LOAD,
        PF_R | PF_W,
        data_off,
        data_va,
        rw_end - data_off,
        PAGE,
    );
    ph(
        &mut out,
        3,
        PT_DYNAMIC,
        PF_R | PF_W,
        dyn_off,
        dyn_off,
        dynamic.len() as u64,
        8,
    );
    ph(&mut out, 4, PT_GNU_STACK, PF_R | PF_W, 0, 0, 0, 16);

    // ---- section bodies ----
    out[text_off as usize..text_off as usize + code.len()].copy_from_slice(&code);
    out[rdata_off as usize..rdata_off as usize + rdata.len()].copy_from_slice(rdata);
    out[data_off as usize..data_off as usize + data.len()].copy_from_slice(data);
    out[hash_off as usize..hash_off as usize + hash_bytes.len()].copy_from_slice(&hash_bytes);
    out[dynsym_off as usize..dynsym_off as usize + dynsym.len()].copy_from_slice(&dynsym);
    out[dynstr_off as usize..dynstr_off as usize + dynstr.len()].copy_from_slice(&dynstr);
    out[dyn_off as usize..dyn_off as usize + dynamic.len()].copy_from_slice(&dynamic);
    out[abbrev_off as usize..abbrev_off as usize + debug.abbrev.len()]
        .copy_from_slice(&debug.abbrev);
    out[info_off as usize..info_off as usize + debug.info.len()].copy_from_slice(&debug.info);
    out[line_off as usize..line_off as usize + debug.line.len()].copy_from_slice(&debug.line);
    out[debug_str_off as usize..debug_str_off as usize + debug.str_.len()]
        .copy_from_slice(&debug.str_);
    out[strtab_off as usize..strtab_off as usize + strtab.len()].copy_from_slice(&strtab);
    out[shstrtab_off as usize..shstrtab_off as usize + shstrtab.len()].copy_from_slice(&shstrtab);
    let _ = note_off;

    for (i, s) in syms.iter().enumerate() {
        let at = symtab_off as usize + i * 24;
        put_u32(&mut out, at, *str_off.get(&s.name).unwrap_or(&0));
        out[at + 4] = s.info;
        put_u16(&mut out, at + 6, s.shndx);
        put_u64(&mut out, at + 8, s.value);
    }

    // ---- section headers ----
    let shdr = |buf: &mut [u8], i: u32, name: &str, typ: u32, flags: u64, addr: u64, offset: u64, size: u64, link: u32, info: u32, align: u64, entsize: u64| {
        let at = shoff as usize + i as usize * 64;
        let n = if i == 0 { 0 } else { sh_name[name] };
        put_u32(buf, at, n);
        put_u32(buf, at + 4, typ);
        put_u64(buf, at + 8, flags);
        put_u64(buf, at + 16, addr);
        put_u64(buf, at + 24, offset);
        put_u64(buf, at + 32, size);
        put_u32(buf, at + 40, link);
        put_u32(buf, at + 44, info);
        put_u64(buf, at + 48, align);
        put_u64(buf, at + 56, entsize);
    };

    shdr(&mut out, 0, "", 0, 0, 0, 0, 0, 0, 0, 0, 0);
    shdr(
        &mut out,
        SEC_TEXT,
        ".text",
        SHT_PROGBITS,
        SHF_ALLOC | SHF_EXECINSTR,
        text_va,
        text_off,
        text_len,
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
        rdata_va,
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
        data_va,
        data_off,
        data.len() as u64,
        0,
        0,
        8,
        0,
    );
    shdr(
        &mut out,
        SEC_DYNSYM,
        ".dynsym",
        SHT_DYNSYM,
        SHF_ALLOC,
        dynsym_off,
        dynsym_off,
        dynsym.len() as u64,
        SEC_DYNSTR,
        1,
        8,
        24,
    );
    shdr(
        &mut out,
        SEC_DYNSTR,
        ".dynstr",
        SHT_STRTAB,
        SHF_ALLOC,
        dynstr_off,
        dynstr_off,
        dynstr.len() as u64,
        0,
        0,
        1,
        0,
    );
    shdr(
        &mut out,
        SEC_HASH,
        ".hash",
        SHT_HASH,
        SHF_ALLOC,
        hash_off,
        hash_off,
        hash_bytes.len() as u64,
        SEC_DYNSYM,
        0,
        4,
        4,
    );
    shdr(
        &mut out,
        SEC_DYNAMIC,
        ".dynamic",
        SHT_DYNAMIC,
        SHF_ALLOC | SHF_WRITE,
        dyn_off,
        dyn_off,
        dynamic.len() as u64,
        SEC_DYNSTR,
        0,
        8,
        16,
    );
    shdr(
        &mut out,
        SEC_SYMTAB,
        ".symtab",
        SHT_SYMTAB,
        0,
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
        SEC_GNU_STACK,
        ".note.GNU-stack",
        SHT_PROGBITS,
        0,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_is_et_dyn_with_init_and_export() {
        let mut asm = Asm::new();
        asm.ret();
        let img = link_so(
            &asm,
            b"",
            b"",
            0,
            &[("demo".to_string(), 0)],
            &[],
            &[],
            "demo.blm",
            "demo.so",
        )
        .expect("shared object should link");

        assert_eq!(&img[0..4], b"\x7fELF");
        assert_eq!(u16::from_le_bytes([img[16], img[17]]), ET_DYN);
        assert_eq!(u16::from_le_bytes([img[56], img[57]]), 5, "phnum");
        assert!(img.windows(4).any(|w| w == b"demo"));

        // PT_DYNAMIC is the fourth program header.
        let phoff = u64::from_le_bytes(img[32..40].try_into().unwrap()) as usize;
        let dyn_ph = phoff + 3 * 56;
        let dyn_off = u64::from_le_bytes(img[dyn_ph + 8..dyn_ph + 16].try_into().unwrap()) as usize;
        let dyn_size =
            u64::from_le_bytes(img[dyn_ph + 32..dyn_ph + 40].try_into().unwrap()) as usize;
        let mut has_init = false;
        for i in 0..dyn_size / 16 {
            let at = dyn_off + i * 16;
            let tag = i64::from_le_bytes(img[at..at + 8].try_into().unwrap());
            if tag == DT_INIT {
                has_init = true;
            }
        }
        assert!(has_init, "DT_INIT must be present");
    }
}
