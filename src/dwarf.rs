//! Minimal DWARF debug information for the ELF backend.
//!
//! Only what a debugger needs to map machine-code offsets back to `.blm`
//! source lines:
//!
//! * `.debug_abbrev` / `.debug_info` — one `DW_TAG_compile_unit` with the
//!   producer, language, source name, compilation directory and the address
//!   range of `.text` plus `DW_AT_stmt_list`;
//! * `.debug_line` — a DWARF v4 line-number program built from the
//!   `(code offset, source line)` markers collected by the assembler;
//! * `.debug_str` — the strings referenced above.
//!
//! The same builder serves relocatable objects (`text_addr = None`: address
//! fields stay zero and the caller turns the recorded offsets into
//! `R_X86_64_64` relocations against `.text`) and finished executables
//! (`text_addr = Some(va)`: addresses are written directly).

pub const DW_TAG_COMPILE_UNIT: u8 = 0x11;
pub const DW_AT_NAME: u8 = 0x03;
pub const DW_AT_STMT_LIST: u8 = 0x10;
pub const DW_AT_LOW_PC: u8 = 0x11;
pub const DW_AT_HIGH_PC: u8 = 0x12;
pub const DW_AT_LANGUAGE: u8 = 0x13;
pub const DW_AT_COMP_DIR: u8 = 0x1b;
pub const DW_AT_PRODUCER: u8 = 0x25;

const DW_FORM_ADDR: u8 = 0x01;
const DW_FORM_DATA1: u8 = 0x0b;
const DW_FORM_STRP: u8 = 0x0e;
const DW_FORM_SEC_OFFSET: u8 = 0x17;

/// DWARF language code: `DW_LANG_C99`.
const DW_LANG_C99: u8 = 0x0c;

pub struct DebugInfo {
    pub abbrev: Vec<u8>,
    pub info: Vec<u8>,
    pub line: Vec<u8>,
    pub str_: Vec<u8>,
    /// `(offset inside .debug_info, addend)` for 8-byte `.text` addresses.
    pub info_relocs: Vec<(u64, u64)>,
    /// `(offset inside .debug_line, addend)` for 8-byte `.text` addresses.
    pub line_relocs: Vec<(u64, u64)>,
}

fn uleb(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

fn sleb(out: &mut Vec<u8>, mut v: i64) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        let sign = byte & 0x40 != 0;
        let done = (v == 0 && !sign) || (v == -1 && sign);
        out.push(if done { byte } else { byte | 0x80 });
        if done {
            break;
        }
    }
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// Build all four debug sections.
///
/// `lines` are `(offset in .text, source line)`; duplicates and out-of-order
/// entries are normalised.  `source` is the file name shown by the debugger.
pub fn build(
    lines: &[(u32, u32)],
    text_len: u32,
    source: &str,
    text_addr: Option<u64>,
) -> DebugInfo {
    let producer = concat!("blumsc ", env!("CARGO_PKG_VERSION"));
    let comp_dir = ".";

    // ---- .debug_str ------------------------------------------------------
    let mut str_ = vec![0u8];
    fn add_str(str_: &mut Vec<u8>, s: &str) -> u32 {
        let off = str_.len() as u32;
        str_.extend_from_slice(s.as_bytes());
        str_.push(0);
        off
    }
    let producer_off = add_str(&mut str_, producer);
    let name_off = add_str(&mut str_, source);
    let dir_off = add_str(&mut str_, comp_dir);

    // ---- .debug_abbrev ---------------------------------------------------
    let mut abbrev = Vec::new();
    uleb(&mut abbrev, 1); // abbreviation code
    uleb(&mut abbrev, DW_TAG_COMPILE_UNIT as u64);
    abbrev.push(0); // no children
    for (at, form) in [
        (DW_AT_PRODUCER, DW_FORM_STRP),
        (DW_AT_LANGUAGE, DW_FORM_DATA1),
        (DW_AT_NAME, DW_FORM_STRP),
        (DW_AT_COMP_DIR, DW_FORM_STRP),
        (DW_AT_STMT_LIST, DW_FORM_SEC_OFFSET),
        (DW_AT_LOW_PC, DW_FORM_ADDR),
        (DW_AT_HIGH_PC, DW_FORM_ADDR),
    ] {
        uleb(&mut abbrev, at as u64);
        uleb(&mut abbrev, form as u64);
    }
    abbrev.extend_from_slice(&[0, 0]); // end of attributes
    uleb(&mut abbrev, 0); // end of abbreviation table

    // ---- .debug_info -----------------------------------------------------
    let mut info = Vec::new();
    let unit_start = info.len();
    put_u32(&mut info, 0); // patched below
    put_u16(&mut info, 4); // DWARF version
    put_u32(&mut info, 0); // .debug_abbrev offset
    info.push(8); // address size
    uleb(&mut info, 1); // abbreviation code
    put_u32(&mut info, producer_off); // DW_FORM_strp
    info.push(DW_LANG_C99);
    put_u32(&mut info, name_off); // DW_FORM_strp
    put_u32(&mut info, dir_off); // DW_FORM_strp
    put_u32(&mut info, 0); // DW_AT_stmt_list: line program at 0
    let low_at = info.len() as u64;
    put_u64(&mut info, text_addr.unwrap_or(0));
    let high_at = info.len() as u64;
    put_u64(&mut info, text_addr.map(|a| a + text_len as u64).unwrap_or(text_len as u64));
    let unit_len = (info.len() - unit_start - 4) as u32;
    info[unit_start..unit_start + 4].copy_from_slice(&unit_len.to_le_bytes());

    let mut info_relocs = Vec::new();
    if text_addr.is_none() {
        info_relocs.push((low_at, 0));
        info_relocs.push((high_at, text_len as u64));
    }

    // ---- .debug_line -----------------------------------------------------
    let mut header = Vec::new();
    header.push(1); // minimum instruction length
    header.push(1); // maximum operations per instruction (DWARF v4)
    header.push(1); // default_is_stmt
    header.push((-5i8) as u8); // line_base
    header.push(14); // line_range
    header.push(13); // opcode_base
    header.extend_from_slice(&[0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1]);
    header.push(0); // no include directories
    header.extend_from_slice(source.as_bytes());
    header.push(0);
    uleb(&mut header, 0); // directory index
    uleb(&mut header, 0); // mtime
    uleb(&mut header, 0); // size
    header.push(0); // end of file table

    let mut program = Vec::new();
    program.push(0); // extended opcode
    uleb(&mut program, 9); // length: DW_LNE_set_address opcode + 8-byte address
    program.push(2); // DW_LNE_set_address
    let addr_at_in_program = program.len() as u64;
    put_u64(&mut program, text_addr.unwrap_or(0));

    let mut marks: Vec<(u32, u32)> = lines.to_vec();
    marks.sort_by_key(|m| m.0);
    marks.dedup();
    let mut prev_off = 0u32;
    let mut prev_line = 1i64;
    for (off, line) in marks {
        if off < prev_off {
            continue;
        }
        if off > prev_off {
            program.push(2); // DW_LNS_advance_pc
            uleb(&mut program, (off - prev_off) as u64);
            prev_off = off;
        }
        let delta = line as i64 - prev_line;
        if delta != 0 {
            program.push(3); // DW_LNS_advance_line
            sleb(&mut program, delta);
            prev_line = line as i64;
        }
        program.push(1); // DW_LNS_copy
    }
    program.extend_from_slice(&[0, 1, 1]); // DW_LNE_end_sequence

    let mut line = Vec::new();
    let line_start = line.len();
    put_u32(&mut line, 0); // patched below
    put_u16(&mut line, 4);
    put_u32(&mut line, header.len() as u32);
    line.extend_from_slice(&header);
    let program_at = line.len() as u64;
    line.extend_from_slice(&program);
    let line_len = (line.len() - line_start - 4) as u32;
    line[line_start..line_start + 4].copy_from_slice(&line_len.to_le_bytes());

    let mut line_relocs = Vec::new();
    if text_addr.is_none() {
        line_relocs.push((program_at + addr_at_in_program, 0));
    }

    DebugInfo {
        abbrev,
        info,
        line,
        str_,
        info_relocs,
        line_relocs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leb128() {
        let mut v = Vec::new();
        uleb(&mut v, 624485);
        assert_eq!(v, [0xe5, 0x8e, 0x26]);
        let mut v = Vec::new();
        sleb(&mut v, -123456);
        assert_eq!(v, [0xc0, 0xbb, 0x78]);
    }

    #[test]
    fn line_unit_header_is_consistent() {
        let d = build(&[(0, 1), (10, 4)], 32, "x.blm", Some(0x401000));
        assert_eq!(&d.line[0..4], &((d.line.len() - 4) as u32).to_le_bytes());
        assert_eq!(&d.line[4..6], &4u16.to_le_bytes());
        assert!(d.line_relocs.is_empty());
        let d = build(&[], 32, "x.blm", None);
        assert_eq!(d.line_relocs.len(), 1);
        assert_eq!(d.info_relocs.len(), 2);
    }
}
