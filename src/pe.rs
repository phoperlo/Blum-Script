//! Minimal PE32+ (Windows x64 console executable) writer.
//!
//! Lays out `.text`, `.rdata`, `.data` and `.idata`, resolves every relocation
//! produced by `crate::x64::Asm`, builds the kernel32 import table and writes a
//! ready-to-run `.exe`.

use crate::x64::{Asm, Fixup};
use std::fs;
use std::path::Path;

const SECT_ALIGN: u32 = 0x1000;
const FILE_ALIGN: u32 = 0x200;
const IMAGE_BASE: u64 = 0x1_4000_0000;
const HEADERS: u32 = 0x200;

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

fn put_u64(buf: &mut [u8], at: usize, v: u64) {
    buf[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

fn section_header(
    name: &str,
    vsize: u32,
    rva: u32,
    raw_size: u32,
    raw_ptr: u32,
    chars: u32,
) -> [u8; 40] {
    let mut h = [0u8; 40];
    let nb = name.as_bytes();
    h[..nb.len().min(8)].copy_from_slice(&nb[..nb.len().min(8)]);
    put_u32(&mut h, 8, vsize);
    put_u32(&mut h, 12, rva);
    put_u32(&mut h, 16, raw_size);
    put_u32(&mut h, 20, raw_ptr);
    put_u32(&mut h, 36, chars);
    h
}

/// Write a complete executable to disk.
pub fn write_exe(
    path: &Path,
    asm: &Asm,
    rdata: &[u8],
    data: &[u8],
    imports: &[(&str, &str)],
    entry: u32,
) -> Result<(), String> {
    let image = link(asm, rdata, data, imports, entry)?;
    fs::write(path, &image).map_err(|e| format!("cannot write '{}': {}", path.display(), e))
}

/// Build the complete PE image in memory.
pub fn link(
    asm: &Asm,
    rdata: &[u8],
    data: &[u8],
    imports: &[(&str, &str)],
    entry: u32,
) -> Result<Vec<u8>, String> {
    if imports.is_empty() {
        return Err("internal: no imports".into());
    }
    let dll = imports[0].0;
    if imports.iter().any(|(d, _)| *d != dll) {
        return Err("internal: multiple DLLs not supported".into());
    }

    let n = imports.len() as u32;

    // ---- import section layout ----
    let mut off: u32 = 40; // descriptor + terminator
    let ilt_off = off;
    off += (n + 1) * 8;
    let iat_off = off;
    off += (n + 1) * 8;
    let mut hint_offs: Vec<u32> = Vec::new();
    for (_, name) in imports {
        hint_offs.push(off);
        off += 2 + name.len() as u32 + 1;
        if off % 2 == 1 {
            off += 1;
        }
    }
    let dll_off = off;
    off += dll.len() as u32 + 1;
    let idata_size = off;

    // ---- section RVAs ----
    let text_len = asm.code.len() as u32;
    let rdata_len = rdata.len() as u32;
    let data_len = data.len() as u32;

    let text_rva = SECT_ALIGN;
    let rdata_rva = text_rva + align_up(text_len, SECT_ALIGN);
    let data_rva = rdata_rva + align_up(rdata_len, SECT_ALIGN);
    let idata_rva = data_rva + align_up(data_len, SECT_ALIGN);

    // ---- build import table ----
    let mut idata = vec![0u8; idata_size as usize];
    put_u32(&mut idata, 0, idata_rva + ilt_off); // OriginalFirstThunk
    put_u32(&mut idata, 12, idata_rva + dll_off); // Name
    put_u32(&mut idata, 16, idata_rva + iat_off); // FirstThunk
    idata[dll_off as usize..dll_off as usize + dll.len()].copy_from_slice(dll.as_bytes());

    for (i, (_, name)) in imports.iter().enumerate() {
        let h = hint_offs[i];
        idata[h as usize..h as usize + 2].copy_from_slice(&0u16.to_le_bytes());
        let ns = h as usize + 2;
        idata[ns..ns + name.len()].copy_from_slice(name.as_bytes());
        let rva = (idata_rva + h) as u64;
        put_u64(&mut idata, (ilt_off + 8 * i as u32) as usize, rva);
        put_u64(&mut idata, (iat_off + 8 * i as u32) as usize, rva);
    }

    // ---- relocate code ----
    let mut code = asm.code.clone();
    for (at, fix) in &asm.fixups {
        let a = *at as usize;
        let here = text_rva as i64 + *at as i64 + 4;
        let disp: i64 = match fix {
            Fixup::Local(l) => {
                let target = asm.labels[*l as usize]
                    .ok_or_else(|| format!("internal: unbound label #{}", l))?;
                target as i64 - (*at as i64 + 4)
            }
            Fixup::Iat(i) => (idata_rva + iat_off + 8 * *i) as i64 - here,
            Fixup::Rdata(o) => (rdata_rva + *o) as i64 - here,
            Fixup::Data(o) => (data_rva + *o) as i64 - here,
            Fixup::DataAfter(o, n) => {
                (data_rva + *o) as i64 - (text_rva as i64 + *at as i64 + 4 + *n as i64)
            }
        };
        if disp < i32::MIN as i64 || disp > i32::MAX as i64 {
            return Err("internal: relocation out of range, image too large".into());
        }
        code[a..a + 4].copy_from_slice(&(disp as i32).to_le_bytes());
    }

    // ---- file layout ----
    let text_raw = align_up(text_len, FILE_ALIGN);
    let rdata_raw = align_up(rdata_len, FILE_ALIGN);
    let data_raw = align_up(data_len, FILE_ALIGN);
    let idata_raw = align_up(idata_size, FILE_ALIGN);

    let text_ptr = HEADERS;
    let rdata_ptr = text_ptr + text_raw;
    let data_ptr = rdata_ptr + rdata_raw;
    let idata_ptr = data_ptr + data_raw;

    let size_of_image = align_up(idata_rva + idata_size, SECT_ALIGN);
    let entry_rva = text_rva + entry;

    // ---- DOS + PE headers ----
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"MZ");
    out.resize(0x3C, 0);
    out.extend_from_slice(&0x40u32.to_le_bytes());
    out.resize(0x40, 0);
    out.extend_from_slice(b"PE\0\0");

    // COFF
    out.extend_from_slice(&0x8664u16.to_le_bytes()); // machine amd64
    out.extend_from_slice(&4u16.to_le_bytes()); // number of sections
    out.extend_from_slice(&0u32.to_le_bytes()); // timestamp
    out.extend_from_slice(&0u32.to_le_bytes()); // symbol table
    out.extend_from_slice(&0u32.to_le_bytes()); // symbol count
    out.extend_from_slice(&240u16.to_le_bytes()); // optional header size
    out.extend_from_slice(&0x0022u16.to_le_bytes()); // exe | large address aware

    // optional header (PE32+)
    let mut opt = vec![0u8; 240];
    put_u16(&mut opt, 0, 0x20B);
    opt[2] = 1; // linker major
    put_u32(&mut opt, 4, text_raw); // SizeOfCode
    put_u32(
        &mut opt,
        8,
        rdata_raw + data_raw + idata_raw, // SizeOfInitializedData
    );
    put_u32(&mut opt, 16, entry_rva);
    put_u32(&mut opt, 20, text_rva); // BaseOfCode
    put_u64(&mut opt, 24, IMAGE_BASE);
    put_u32(&mut opt, 32, SECT_ALIGN);
    put_u32(&mut opt, 36, FILE_ALIGN);
    put_u16(&mut opt, 40, 6); // OS major
    put_u16(&mut opt, 48, 6); // subsystem major
    put_u32(&mut opt, 56, size_of_image);
    put_u32(&mut opt, 60, HEADERS);
    put_u16(&mut opt, 68, 3); // console
    put_u16(&mut opt, 70, 0x0100); // NX compatible
    put_u64(&mut opt, 72, 0x10_0000); // stack reserve
    put_u64(&mut opt, 80, 0x1000); // stack commit
    put_u64(&mut opt, 88, 0x10_0000); // heap reserve
    put_u64(&mut opt, 96, 0x1000); // heap commit
    put_u32(&mut opt, 108, 16); // number of directories
    // directory[1] = import table
    put_u32(&mut opt, 112 + 8, idata_rva);
    put_u32(&mut opt, 112 + 12, 40);
    out.extend_from_slice(&opt);

    // section table
    out.extend_from_slice(&section_header(
        ".text",
        text_len,
        text_rva,
        text_raw,
        text_ptr,
        0x6000_0020,
    ));
    out.extend_from_slice(&section_header(
        ".rdata",
        rdata_len,
        rdata_rva,
        rdata_raw,
        rdata_ptr,
        0x4000_0040,
    ));
    out.extend_from_slice(&section_header(
        ".data",
        data_len,
        data_rva,
        data_raw,
        data_ptr,
        0xC000_0040,
    ));
    out.extend_from_slice(&section_header(
        ".idata",
        idata_size,
        idata_rva,
        idata_raw,
        idata_ptr,
        0xC000_0040,
    ));

    // ---- section bodies ----
    out.resize(HEADERS as usize, 0);
    out.extend_from_slice(&code);
    out.resize(text_ptr as usize + text_raw as usize, 0);
    out.extend_from_slice(rdata);
    out.resize(rdata_ptr as usize + rdata_raw as usize, 0);
    out.extend_from_slice(data);
    out.resize(data_ptr as usize + data_raw as usize, 0);
    out.extend_from_slice(&idata);
    out.resize(idata_ptr as usize + idata_raw as usize, 0);

    Ok(out)
}

// ---------------------------------------------------------------------------
// Shared libraries (DLL)
// ---------------------------------------------------------------------------

const HEADERS_DLL: u32 = 0x400;

/// Write a Windows DLL with an export table.
#[allow(clippy::too_many_arguments)]
pub fn write_dll(
    path: &Path,
    asm: &Asm,
    rdata: &[u8],
    data: &[u8],
    imports: &[(&str, &str)],
    entry: u32,
    exports: &[(String, u32)],
    globals: &[(String, u32)],
    dll_name: &str,
) -> Result<(), String> {
    let image = link_dll(asm, rdata, data, imports, entry, exports, globals, dll_name)?;
    fs::write(path, &image).map_err(|e| format!("cannot write '{}': {}", path.display(), e))
}

/// Build a PE32+ DLL image in memory.  `exports` are `(symbol, .text offset)`
/// and `globals` are `(symbol, .data offset)`.
#[allow(clippy::too_many_arguments)]
pub fn link_dll(
    asm: &Asm,
    rdata: &[u8],
    data: &[u8],
    imports: &[(&str, &str)],
    entry: u32,
    exports: &[(String, u32)],
    globals: &[(String, u32)],
    dll_name: &str,
) -> Result<Vec<u8>, String> {
    if imports.is_empty() {
        return Err("internal: no imports".into());
    }
    let dll = imports[0].0;
    if imports.iter().any(|(d, _)| *d != dll) {
        return Err("internal: multiple DLLs not supported".into());
    }

    // ---- export table layout ----
    #[derive(Clone, Copy)]
    enum ExportKind {
        Fn,
        Global,
    }
    let mut all_exports: Vec<(String, ExportKind, u32)> =
        Vec::with_capacity(exports.len() + globals.len());
    for (name, off) in exports {
        all_exports.push((name.clone(), ExportKind::Fn, *off));
    }
    for (name, off) in globals {
        all_exports.push((name.clone(), ExportKind::Global, *off));
    }
    all_exports.sort_by(|a, b| a.0.cmp(&b.0));
    all_exports.dedup_by(|a, b| a.0 == b.0);
    if all_exports.is_empty() {
        return Err("shared library has no exported functions or globals".into());
    }
    let ne = all_exports.len() as u32;

    let mut eoff: u32 = 40; // IMAGE_EXPORT_DIRECTORY
    let funcs_off = eoff;
    eoff += 4 * ne;
    let names_off = eoff;
    eoff += 4 * ne;
    let ords_off = eoff;
    eoff += 2 * ne;
    let dll_name_off = eoff;
    eoff += dll_name.len() as u32 + 1;
    let mut name_offs: Vec<u32> = Vec::with_capacity(all_exports.len());
    for (name, _, _) in &all_exports {
        name_offs.push(eoff);
        eoff += name.len() as u32 + 1;
    }
    let edata_size = eoff;

    // ---- import table layout ----
    let nimp = imports.len() as u32;
    let mut ioff: u32 = 40; // descriptor + terminator
    let ilt_off = ioff;
    ioff += (nimp + 1) * 8;
    let iat_off = ioff;
    ioff += (nimp + 1) * 8;
    let mut hint_offs: Vec<u32> = Vec::new();
    for (_, name) in imports {
        hint_offs.push(ioff);
        ioff += 2 + name.len() as u32 + 1;
        if ioff % 2 == 1 {
            ioff += 1;
        }
    }
    let dll_off = ioff;
    ioff += dll.len() as u32 + 1;
    let idata_size = ioff;

    // ---- section RVAs ----
    let text_len = asm.code.len() as u32;
    let rdata_len = rdata.len() as u32;
    let data_len = data.len() as u32;

    let text_rva = SECT_ALIGN;
    let rdata_rva = text_rva + align_up(text_len, SECT_ALIGN);
    let data_rva = rdata_rva + align_up(rdata_len, SECT_ALIGN);
    let idata_rva = data_rva + align_up(data_len, SECT_ALIGN);
    let edata_rva = idata_rva + align_up(idata_size, SECT_ALIGN);
    let reloc_rva = edata_rva + align_up(edata_size, SECT_ALIGN);

    // ---- import table ----
    let mut idata = vec![0u8; idata_size as usize];
    put_u32(&mut idata, 0, idata_rva + ilt_off);
    put_u32(&mut idata, 12, idata_rva + dll_off);
    put_u32(&mut idata, 16, idata_rva + iat_off);
    idata[dll_off as usize..dll_off as usize + dll.len()].copy_from_slice(dll.as_bytes());
    for (i, (_, name)) in imports.iter().enumerate() {
        let h = hint_offs[i];
        idata[h as usize..h as usize + 2].copy_from_slice(&0u16.to_le_bytes());
        let ns = h as usize + 2;
        idata[ns..ns + name.len()].copy_from_slice(name.as_bytes());
        let rva = (idata_rva + h) as u64;
        put_u64(&mut idata, (ilt_off + 8 * i as u32) as usize, rva);
        put_u64(&mut idata, (iat_off + 8 * i as u32) as usize, rva);
    }

    // ---- export table ----
    let mut edata = vec![0u8; edata_size as usize];
    put_u32(&mut edata, 12, edata_rva + dll_name_off); // Name
    put_u32(&mut edata, 16, 1); // Ordinal base
    put_u32(&mut edata, 20, ne); // NumberOfFunctions
    put_u32(&mut edata, 24, ne); // NumberOfNames
    put_u32(&mut edata, 28, edata_rva + funcs_off);
    put_u32(&mut edata, 32, edata_rva + names_off);
    put_u32(&mut edata, 36, edata_rva + ords_off);
    edata[dll_name_off as usize..dll_name_off as usize + dll_name.len()]
        .copy_from_slice(dll_name.as_bytes());
    for (i, (name, kind, off)) in all_exports.iter().enumerate() {
        let rva = match kind {
            ExportKind::Fn => text_rva + *off,
            ExportKind::Global => data_rva + *off,
        };
        put_u32(&mut edata, (funcs_off + 4 * i as u32) as usize, rva);
        put_u32(
            &mut edata,
            (names_off + 4 * i as u32) as usize,
            edata_rva + name_offs[i],
        );
        put_u16(&mut edata, (ords_off + 2 * i as u32) as usize, i as u16);
        let o = name_offs[i] as usize;
        edata[o..o + name.len()].copy_from_slice(name.as_bytes());
    }

    // ---- base relocations (one ABSOLUTE padding block) ----
    let mut reloc = vec![0u8; 12];
    put_u32(&mut reloc, 0, text_rva);
    put_u32(&mut reloc, 4, 12);
    put_u16(&mut reloc, 8, 0);
    put_u16(&mut reloc, 10, 0);

    // ---- relocate code ----
    let mut code = asm.code.clone();
    for (at, fix) in &asm.fixups {
        let a = *at as usize;
        let here = text_rva as i64 + *at as i64 + 4;
        let disp: i64 = match fix {
            Fixup::Local(l) => {
                let target = asm.labels[*l as usize]
                    .ok_or_else(|| format!("internal: unbound label #{}", l))?;
                target as i64 - (*at as i64 + 4)
            }
            Fixup::Iat(i) => (idata_rva + iat_off + 8 * *i) as i64 - here,
            Fixup::Rdata(o) => (rdata_rva + *o) as i64 - here,
            Fixup::Data(o) => (data_rva + *o) as i64 - here,
            Fixup::DataAfter(o, n) => {
                (data_rva + *o) as i64 - (text_rva as i64 + *at as i64 + 4 + *n as i64)
            }
        };
        if disp < i32::MIN as i64 || disp > i32::MAX as i64 {
            return Err("internal: relocation out of range, image too large".into());
        }
        code[a..a + 4].copy_from_slice(&(disp as i32).to_le_bytes());
    }

    // ---- file layout ----
    let text_raw = align_up(text_len, FILE_ALIGN);
    let rdata_raw = align_up(rdata_len, FILE_ALIGN);
    let data_raw = align_up(data_len, FILE_ALIGN);
    let idata_raw = align_up(idata_size, FILE_ALIGN);
    let edata_raw = align_up(edata_size, FILE_ALIGN);
    let reloc_raw = align_up(reloc.len() as u32, FILE_ALIGN);

    let text_ptr = HEADERS_DLL;
    let rdata_ptr = text_ptr + text_raw;
    let data_ptr = rdata_ptr + rdata_raw;
    let idata_ptr = data_ptr + data_raw;
    let edata_ptr = idata_ptr + idata_raw;
    let reloc_ptr = edata_ptr + edata_raw;

    let size_of_image = align_up(reloc_rva + reloc.len() as u32, SECT_ALIGN);
    let entry_rva = text_rva + entry;

    // ---- DOS + PE headers ----
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"MZ");
    out.resize(0x3C, 0);
    out.extend_from_slice(&0x40u32.to_le_bytes());
    out.resize(0x40, 0);
    out.extend_from_slice(b"PE\0\0");

    // COFF
    out.extend_from_slice(&0x8664u16.to_le_bytes()); // machine amd64
    out.extend_from_slice(&6u16.to_le_bytes()); // number of sections
    out.extend_from_slice(&0u32.to_le_bytes()); // timestamp
    out.extend_from_slice(&0u32.to_le_bytes()); // symbol table
    out.extend_from_slice(&0u32.to_le_bytes()); // symbol count
    out.extend_from_slice(&240u16.to_le_bytes()); // optional header size
    // executable image | large address aware | DLL
    out.extend_from_slice(&0x2022u16.to_le_bytes());

    // optional header (PE32+)
    let mut opt = vec![0u8; 240];
    put_u16(&mut opt, 0, 0x20B);
    opt[2] = 1; // linker major
    put_u32(&mut opt, 4, text_raw); // SizeOfCode
    put_u32(
        &mut opt,
        8,
        rdata_raw + data_raw + idata_raw + edata_raw + reloc_raw, // SizeOfInitializedData
    );
    put_u32(&mut opt, 16, entry_rva);
    put_u32(&mut opt, 20, text_rva); // BaseOfCode
    put_u64(&mut opt, 24, IMAGE_BASE);
    put_u32(&mut opt, 32, SECT_ALIGN);
    put_u32(&mut opt, 36, FILE_ALIGN);
    put_u16(&mut opt, 40, 6); // OS major
    put_u16(&mut opt, 48, 6); // subsystem major
    put_u32(&mut opt, 56, size_of_image);
    put_u32(&mut opt, 60, HEADERS_DLL);
    put_u16(&mut opt, 68, 3); // console
    put_u16(&mut opt, 70, 0x0140); // NX compatible | dynamic base
    put_u64(&mut opt, 72, 0x10_0000); // stack reserve
    put_u64(&mut opt, 80, 0x1000); // stack commit
    put_u64(&mut opt, 88, 0x10_0000); // heap reserve
    put_u64(&mut opt, 96, 0x1000); // heap commit
    put_u32(&mut opt, 108, 16); // number of directories
    // directory[0] = export table
    put_u32(&mut opt, 112, edata_rva);
    put_u32(&mut opt, 116, edata_size);
    // directory[1] = import table
    put_u32(&mut opt, 112 + 8, idata_rva);
    put_u32(&mut opt, 112 + 12, 40);
    // directory[5] = base relocations
    put_u32(&mut opt, 112 + 40, reloc_rva);
    put_u32(&mut opt, 112 + 44, reloc.len() as u32);
    out.extend_from_slice(&opt);

    // section table
    out.extend_from_slice(&section_header(
        ".text",
        text_len,
        text_rva,
        text_raw,
        text_ptr,
        0x6000_0020,
    ));
    out.extend_from_slice(&section_header(
        ".rdata",
        rdata_len,
        rdata_rva,
        rdata_raw,
        rdata_ptr,
        0x4000_0040,
    ));
    out.extend_from_slice(&section_header(
        ".data",
        data_len,
        data_rva,
        data_raw,
        data_ptr,
        0xC000_0040,
    ));
    out.extend_from_slice(&section_header(
        ".idata",
        idata_size,
        idata_rva,
        idata_raw,
        idata_ptr,
        0xC000_0040,
    ));
    out.extend_from_slice(&section_header(
        ".edata",
        edata_size,
        edata_rva,
        edata_raw,
        edata_ptr,
        0x4000_0040,
    ));
    out.extend_from_slice(&section_header(
        ".reloc",
        reloc.len() as u32,
        reloc_rva,
        reloc_raw,
        reloc_ptr,
        0x4200_0040,
    ));

    // ---- section bodies ----
    out.resize(HEADERS_DLL as usize, 0);
    out.extend_from_slice(&code);
    out.resize(text_ptr as usize + text_raw as usize, 0);
    out.extend_from_slice(rdata);
    out.resize(rdata_ptr as usize + rdata_raw as usize, 0);
    out.extend_from_slice(data);
    out.resize(data_ptr as usize + data_raw as usize, 0);
    out.extend_from_slice(&idata);
    out.resize(idata_ptr as usize + idata_raw as usize, 0);
    out.extend_from_slice(&edata);
    out.resize(edata_ptr as usize + edata_raw as usize, 0);
    out.extend_from_slice(&reloc);
    out.resize(reloc_ptr as usize + reloc_raw as usize, 0);

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dll_has_export_directory_and_dll_flag() {
        let mut asm = Asm::new();
        asm.ret();
        let img = link_dll(
            &asm,
            b"",
            &[0u8; 16],
            &[("kernel32.dll", "ExitProcess")],
            0,
            &[("demo".to_string(), 0)],
            &[("gvar".to_string(), 8)],
            "demo.dll",
        )
        .expect("dll should link");

        assert_eq!(&img[0..2], b"MZ");
        assert_eq!(&img[0x40..0x44], b"PE\0\0");
        let characteristics = u16::from_le_bytes([img[0x56], img[0x57]]);
        assert_ne!(characteristics & 0x2000, 0, "IMAGE_FILE_DLL must be set");
        let export_rva = u32::from_le_bytes(img[0xC8..0xCC].try_into().unwrap());
        assert_ne!(export_rva, 0, "export directory must be present");
        assert!(img.windows(4).any(|w| w == b"demo"));
        assert!(img.windows(4).any(|w| w == b"gvar"));
    }
}
