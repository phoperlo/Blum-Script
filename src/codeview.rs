//! CodeView `.debug$S` for the COFF object writer.
//!
//! `blumsc build x.blm x.obj` used to emit only machine code, so a debugger
//! could show addresses but not `.blm` source lines.  This module writes the
//! subset of CodeView that `link.exe`, `lld-link` and WinDbg need:
//!
//! * `S_OBJNAME` and `S_COMPILE3` — object identity and language;
//! * `S_GPROC32`/`S_END` — one procedure record per BlumScript function;
//! * `DEBUG_S_LINES` — line-number tables, one function per header;
//! * `DEBUG_S_STRINGTABLE` / `DEBUG_S_FILECHKSMS` — the source file name.
//!
//! Record offsets (`end`, `next`, `parent`) are byte offsets from the start of
//! the `DEBUG_S_SYMBOLS` payload, as CodeView requires.

/// `CV_SIGNATURE_C13`: every `.debug$S` begins with this magic.
const CV_SIGNATURE_C13: u32 = 4;

const DEBUG_S_SYMBOLS: u32 = 0xF1;
const DEBUG_S_LINES: u32 = 0xF2;
const DEBUG_S_STRINGTABLE: u32 = 0xF3;
const DEBUG_S_FILECHKSMS: u32 = 0xF4;

const S_END: u16 = 0x0006;
const S_OBJNAME: u16 = 0x1101;
const S_GPROC32: u16 = 0x1110;
const S_COMPILE3: u16 = 0x113C;

/// `CV_CFL_X64`.
const CV_CFL_X64: u16 = 0xD0;
/// `CV_CFL_CXX`.
const CV_CFL_CXX: u32 = 0x01;
/// `CV_LINE_STMT`.
const CV_LINE_STMT: u32 = 0x8000_0000;

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn subsection(out: &mut Vec<u8>, kind: u32, payload: &[u8]) {
    put_u32(out, kind);
    put_u32(out, payload.len() as u32);
    out.extend_from_slice(payload);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

fn record(out: &mut Vec<u8>, kind: u16, body: &[u8]) {
    put_u16(out, (body.len() + 2) as u16);
    put_u16(out, kind);
    out.extend_from_slice(body);
}

/// A function range: `[start, start + size)` in `.text`.
struct Proc<'a> {
    name: &'a str,
    start: u32,
    size: u32,
}

fn procs<'a>(fns: &'a [(String, u32)], entry: u32, text_len: u32) -> Vec<Proc<'a>> {
    let mut all: Vec<(&str, u32)> = fns
        .iter()
        .map(|(name, off)| (name.as_str(), *off))
        .collect();
    all.push(("blumsc_start", entry));
    all.sort_by_key(|(_, off)| *off);

    let mut out = Vec::new();
    for (i, (name, start)) in all.iter().enumerate() {
        // Duplicate offsets would produce overlapping procedures; keep the
        // first (the exported name) and skip the alias.
        if i > 0 && all[i - 1].1 == *start {
            continue;
        }
        let next = all.get(i + 1).map(|(_, o)| *o).unwrap_or(text_len);
        let size = next.saturating_sub(*start);
        out.push(Proc {
            name,
            start: *start,
            size,
        });
    }
    out
}

/// Build the contents of a `.debug$S` section.
pub fn build(
    fns: &[(String, u32)],
    entry: u32,
    lines: &[(u32, u32)],
    source: &str,
    text_len: u32,
) -> Vec<u8> {
    let procs = procs(fns, entry, text_len);

    let mut out = Vec::new();
    put_u32(&mut out, CV_SIGNATURE_C13);

    // ---- string table ----------------------------------------------------
    let mut strings = Vec::new();
    strings.extend_from_slice(source.as_bytes());
    strings.push(0);
    subsection(&mut out, DEBUG_S_STRINGTABLE, &strings);

    // ---- file checksums --------------------------------------------------
    // `{ offFileName = 0, cbChecksum = 0, checksumType = 0 }`; no checksum is
    // better than a wrong one, and debuggers accept this form.
    let checksums = [0u8, 0, 0, 0, 0, 0];
    subsection(&mut out, DEBUG_S_FILECHKSMS, &checksums);

    // ---- symbols ---------------------------------------------------------
    let mut sym = Vec::new();
    let mut body = Vec::new();
    put_u32(&mut body, 0); // signature
    body.extend_from_slice(source.as_bytes());
    body.push(0);
    record(&mut sym, S_OBJNAME, &body);

    let mut body = Vec::new();
    put_u32(&mut body, CV_CFL_CXX);
    put_u16(&mut body, CV_CFL_X64);
    for _ in 0..4 {
        put_u16(&mut body, 0); // front-end version
    }
    for _ in 0..4 {
        put_u16(&mut body, 0); // back-end version
    }
    body.extend_from_slice(concat!("blumsc ", env!("CARGO_PKG_VERSION")).as_bytes());
    body.push(0);
    record(&mut sym, S_COMPILE3, &body);

    for p in &procs {
        let gp_start = sym.len();
        let mut body = Vec::new();
        put_u32(&mut body, 0); // parent
        put_u32(&mut body, (gp_start + 4 + 35 + p.name.len() + 1) as u32); // end
        put_u32(&mut body, 0); // next
        put_u32(&mut body, p.size); // len
        put_u32(&mut body, 0); // dbgStart
        put_u32(&mut body, p.size); // dbgEnd
        put_u32(&mut body, 0); // typeIndex
        put_u32(&mut body, p.start); // offset in .text
        put_u16(&mut body, 1); // segment
        body.push(0); // flags
        body.extend_from_slice(p.name.as_bytes());
        body.push(0);
        record(&mut sym, S_GPROC32, &body);
        record(&mut sym, S_END, &[]);
    }
    subsection(&mut out, DEBUG_S_SYMBOLS, &sym);

    // ---- lines -----------------------------------------------------------
    let mut line_payload = Vec::new();
    for p in &procs {
        let mut marks: Vec<(u32, u32)> = lines
            .iter()
            .copied()
            .filter(|(off, _)| *off >= p.start && *off < p.start + p.size)
            .collect();
        if marks.is_empty() {
            continue;
        }
        marks.sort_by_key(|(off, _)| *off);
        marks.dedup_by_key(|(off, _)| *off);

        put_u32(&mut line_payload, p.start); // offCon
        put_u16(&mut line_payload, 1); // segCon
        put_u16(&mut line_payload, 0); // flags
        put_u32(&mut line_payload, p.size); // cbCon

        put_u32(&mut line_payload, 0); // offFile (checksum entry 0)
        put_u32(&mut line_payload, marks.len() as u32); // nLines
        put_u32(&mut line_payload, 12 + 8 * marks.len() as u32); // cbBlock
        for (off, line) in marks {
            put_u32(&mut line_payload, off - p.start);
            put_u32(&mut line_payload, line | CV_LINE_STMT);
        }
    }
    if !line_payload.is_empty() {
        subsection(&mut out, DEBUG_S_LINES, &line_payload);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    fn u16_at(b: &[u8], at: usize) -> u16 {
        u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
    }

    fn find_subsection<'a>(b: &'a [u8], kind: u32) -> Option<&'a [u8]> {
        let mut at = 4; // skip CV_SIGNATURE_C13
        while at + 8 <= b.len() {
            let k = u32_at(b, at);
            let len = u32_at(b, at + 4) as usize;
            let start = at + 8;
            if k == kind {
                return Some(&b[start..start + len]);
            }
            at = start + len;
            while at % 4 != 0 {
                at += 1;
            }
        }
        None
    }

    #[test]
    fn subsections_are_padded_and_ordered() {
        let d = build(
            &[("main".into(), 16)],
            0,
            &[(16, 1), (24, 2)],
            "x.blm",
            64,
        );
        assert!(find_subsection(&d, DEBUG_S_STRINGTABLE).is_some());
        assert!(find_subsection(&d, DEBUG_S_FILECHKSMS).is_some());
        let sym = find_subsection(&d, DEBUG_S_SYMBOLS).unwrap();
        assert_eq!(u16_at(sym, 2), S_OBJNAME);
        let lines = find_subsection(&d, DEBUG_S_LINES).unwrap();
        assert_eq!(u32_at(lines, 0), 16); // offCon
        assert_eq!(u32_at(lines, 16), 2); // nLines
        assert_eq!(u32_at(lines, 20), 28); // cbBlock
        assert_eq!(u32_at(lines, 24), 0); // first entry: offset 16 - 16
        assert_eq!(u32_at(lines, 28) & 0x00ff_ffff, 1);
        assert_eq!(u32_at(lines, 32), 8); // second entry: offset 24 - 16
        assert_eq!(u32_at(lines, 36) & 0x00ff_ffff, 2);
    }

    #[test]
    fn gproc_end_points_at_s_end() {
        let d = build(
            &[("main".into(), 40)],
            16,
            &[(40, 1)],
            "x.blm",
            64,
        );
        let sym = find_subsection(&d, DEBUG_S_SYMBOLS).unwrap();
        let mut at = 0;
        while at + 4 <= sym.len() {
            let len = u16_at(sym, at) as usize;
            let kind = u16_at(sym, at + 2);
            if kind == S_GPROC32 {
                let end = u32_at(sym, at + 8) as usize;
                let name = &sym[at + 39..at + 43];
                if name == b"main" {
                    assert_eq!(u16_at(sym, end + 2), S_END);
                    assert_eq!(u32_at(sym, at + 4 + 28), 40); // offset in .text
                    return;
                }
            }
            at += 2 + len;
        }
        panic!("no S_GPROC32 record for main");
    }
}
