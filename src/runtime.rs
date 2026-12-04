//! BlumScript runtime, written directly in machine code.
//!
//! These routines are emitted by the compiler itself; there is no C file, no
//! libc and no external runtime object.
//!
//! Two targets share all of the formatting code and differ only in the I/O
//! primitives:
//!
//! * [`emit`] — Windows: `kernel32.dll` (`WriteFile`, `ReadFile`, `CreateFileA`,
//!   `HeapAlloc`, `ExitProcess`), arguments in the Microsoft x64 convention.
//! * [`emit_linux`] — Linux: raw `syscall` (`write`, `read`, `openat`, `close`,
//!   `lseek`, `mmap`, `exit_group`), same register convention because user code
//!   is generated once for both targets.

use crate::abi::*;
use crate::x64::*;
use std::collections::HashMap;

pub type Labels = HashMap<String, u32>;

// ---------------------------------------------------------------------------
// shared helpers
// ---------------------------------------------------------------------------

/// `bs_strlen(rcx = ptr) -> rax`
fn strlen(asm: &mut Asm) -> u32 {
    let sl = asm.label();
    asm.bind(sl);
    asm.mov_rr(RDX, RCX);
    let loop_l = asm.label();
    let done_l = asm.label();
    asm.bind(loop_l);
    asm.cmp_mem8_imm8(RDX, 0, 0);
    asm.jcc(CC_E, done_l);
    asm.inc_r(RDX);
    asm.jmp(loop_l);
    asm.bind(done_l);
    asm.mov_rr(RAX, RDX);
    asm.sub_rr(RAX, RCX);
    asm.ret();
    sl
}

/// `bs_argc() -> rax` — number of command-line arguments, including the
/// program name.
fn argc(asm: &mut Asm) -> u32 {
    let f = asm.label();
    asm.bind(f);
    asm.load_rip(RAX, Fixup::Data(D_ARGC));
    asm.ret();
    f
}

/// `bs_argv(rcx = index) -> rax` — `argv[index]`, or `null` when the index is
/// outside `0..argc`.
fn argv(asm: &mut Asm) -> u32 {
    let f = asm.label();
    let null = asm.label();
    asm.bind(f);
    asm.test_rr(RCX, RCX);
    asm.jcc(CC_S, null);
    asm.load_rip(RAX, Fixup::Data(D_ARGC));
    asm.cmp_rr(RCX, RAX);
    asm.jcc(CC_GE, null);
    asm.load_rip(R10, Fixup::Data(D_ARGV));
    asm.mov_rr(RAX, RCX);
    asm.shl_imm(RAX, 3);
    asm.add_rr(RAX, R10);
    asm.load(RAX, RAX, 0);
    asm.ret();
    asm.bind(null);
    asm.xor_rr(RAX, RAX);
    asm.ret();
    f
}

/// Windows entry helper: split `GetCommandLineA()` into `argc`/`argv`.
///
/// The parser follows the usual Windows rules for spaces and double quotes;
/// backslash escaping is intentionally simple (a backslash is copied as-is),
/// which is enough for file paths.  Arguments are copied into one heap block
/// and the pointer array into another, so they stay valid for the whole run.
fn init_args_win(asm: &mut Asm, ma: u32) -> u32 {
    let f = asm.label();
    let scan = asm.label();
    let scan_done = asm.label();
    let skip = asm.label();
    let space = asm.label();
    let start = asm.label();
    let chars = asm.label();
    let quote = asm.label();
    let not_quote = asm.label();
    let copy = asm.label();
    let arg_done = asm.label();
    let done = asm.label();
    let conv = asm.label();
    let conv_done = asm.label();

    asm.bind(f);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.push_r(RBX);
    asm.push_r(R12);
    asm.push_r(R13);
    asm.push_r(R14);
    asm.push_r(R15);
    asm.sub_rsp(72); // shadow space + 4 stack arguments + alignment

    // UTF-16 command line, so paths outside the ANSI code page survive.
    asm.call_iat(I_GETCOMMANDLINEW);
    asm.mov_rr(R14, RAX);

    // Length in UTF-16 code units.
    asm.mov_rr(R15, R14);
    asm.xor_rr(R13, R13);
    asm.bind(scan);
    asm.load16zx(RAX, R15, 0);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, scan_done);
    asm.add_imm32(R15, 2);
    asm.inc_r(R13);
    asm.jmp(scan);
    asm.bind(scan_done);

    // Wide copy buffer: (len + 1) * 2 bytes.
    asm.mov_rr(RCX, R13);
    asm.add_imm32(RCX, 1);
    asm.shl_imm(RCX, 1);
    asm.call_rel(ma);
    asm.mov_rr(RDI, RAX);

    // Argument pointer array: (len / 2 + 2) * 8 bytes.
    asm.mov_rr(RCX, R13);
    asm.shr_imm(RCX, 1);
    asm.add_imm32(RCX, 2);
    asm.shl_imm(RCX, 3);
    asm.call_rel(ma);
    asm.mov_rr(RBX, RAX);

    asm.mov_rr(RSI, R14);
    asm.xor_rr(R12, R12); // argc
    asm.mov_imm64(R14, 1); // quote toggle

    asm.bind(skip);
    asm.load16zx(RAX, RSI, 0);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, done);
    asm.cmp_imm8(RAX, b' ');
    asm.jcc(CC_E, space);
    asm.cmp_imm8(RAX, 9);
    asm.jcc(CC_E, space);
    asm.jmp(start);

    asm.bind(space);
    asm.add_imm32(RSI, 2);
    asm.jmp(skip);

    asm.bind(start);
    asm.mov_rr(RDX, R12);
    asm.shl_imm(RDX, 3);
    asm.add_rr(RDX, RBX);
    asm.store(RDX, 0, RDI); // argv[argc] = dst
    asm.inc_r(R12);
    asm.xor_rr(R13, R13); // not inside quotes

    asm.bind(chars);
    asm.load16zx(RAX, RSI, 0);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, done);
    asm.cmp_imm8(RAX, b'"');
    asm.jcc(CC_E, quote);
    asm.jmp(not_quote);

    asm.bind(quote);
    asm.xor_rr(R13, R14); // toggle inside/outside quotes
    asm.add_imm32(RSI, 2);
    asm.jmp(chars);

    asm.bind(not_quote);
    asm.test_rr(R13, R13);
    asm.jcc(CC_NE, copy);
    asm.cmp_imm8(RAX, b' ');
    asm.jcc(CC_E, arg_done);
    asm.cmp_imm8(RAX, 9);
    asm.jcc(CC_E, arg_done);

    asm.bind(copy);
    asm.store16(RDI, 0, RAX);
    asm.add_imm32(RDI, 2);
    asm.add_imm32(RSI, 2);
    asm.jmp(chars);

    asm.bind(arg_done);
    asm.xor_rr(RAX, RAX);
    asm.store16(RDI, 0, RAX);
    asm.add_imm32(RDI, 2);
    asm.jmp(skip);

    asm.bind(done);
    // Terminate the last argument and the pointer array.
    asm.xor_rr(RAX, RAX);
    asm.store16(RDI, 0, RAX);
    asm.mov_rr(RDX, R12);
    asm.shl_imm(RDX, 3);
    asm.add_rr(RDX, RBX);
    asm.store(RDX, 0, RAX);

    // Convert every UTF-16 argument to UTF-8.  `WideCharToMultiByte` takes
    // eight arguments: four in registers and four on the stack.
    asm.xor_rr(R13, R13);
    asm.bind(conv);
    asm.cmp_rr(R13, R12);
    asm.jcc(CC_GE, conv_done);
    asm.mov_rr(RAX, R13);
    asm.shl_imm(RAX, 3);
    asm.add_rr(RAX, RBX);
    asm.load(R15, RAX, 0); // wide string

    asm.mov_imm64(RCX, 65001); // CP_UTF8
    asm.xor_rr(RDX, RDX); // dwFlags
    asm.mov_rr(R8, R15);
    asm.mov_imm64(R9, -1); // -1 = NUL-terminated
    asm.xor_rr(RAX, RAX);
    asm.store(RSP, 32, RAX); // lpMultiByteStr = NULL (measure)
    asm.store_imm32(RSP, 40, 0); // cbMultiByte
    asm.store(RSP, 48, RAX); // lpDefaultChar
    asm.store(RSP, 56, RAX); // lpUsedDefaultChar
    asm.call_iat(I_WIDECHARTOMULTIBYTE);
    asm.mov_rr(R14, RAX); // required byte count

    asm.mov_rr(RCX, R14);
    asm.call_rel(ma);
    asm.mov_rr(RDI, RAX);

    asm.mov_imm64(RCX, 65001);
    asm.xor_rr(RDX, RDX);
    asm.mov_rr(R8, R15);
    asm.mov_imm64(R9, -1);
    asm.store(RSP, 32, RDI);
    asm.store(RSP, 40, R14);
    asm.xor_rr(RAX, RAX);
    asm.store(RSP, 48, RAX);
    asm.store(RSP, 56, RAX);
    asm.call_iat(I_WIDECHARTOMULTIBYTE);

    asm.mov_rr(RAX, R13);
    asm.shl_imm(RAX, 3);
    asm.add_rr(RAX, RBX);
    asm.store(RAX, 0, RDI); // argv[i] = UTF-8 copy
    asm.inc_r(R13);
    asm.jmp(conv);

    asm.bind(conv_done);
    asm.store_rip(R12, Fixup::Data(D_ARGC));
    asm.store_rip(RBX, Fixup::Data(D_ARGV));

    asm.add_rsp(72);
    asm.pop_r(R15);
    asm.pop_r(R14);
    asm.pop_r(R13);
    asm.pop_r(R12);
    asm.pop_r(RBX);
    asm.leave();
    asm.ret();
    f
}

/// `bs_print_int(rcx)` — signed decimal.
fn print_int(asm: &mut Asm, w: u32) -> u32 {
    let pi = asm.label();
    asm.bind(pi);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(64);
    asm.mov_rr(RAX, RCX);
    asm.lea(R8, RSP, 63);
    asm.mov_rr(R9, R8);
    asm.xor_rr(R10, R10);
    asm.test_rr(RAX, RAX);
    let pos = asm.label();
    asm.jcc(CC_NS, pos);
    asm.mov_imm64(R10, 1);
    asm.neg_r(RAX);
    asm.bind(pos);
    asm.mov_imm64(RCX, 10);
    let iloop = asm.label();
    let iout = asm.label();
    asm.bind(iloop);
    asm.xor_rr(RDX, RDX);
    asm.div_r(RCX);
    asm.add_imm8(RDX, b'0');
    asm.dec_r(R9);
    asm.store8(R9, 0, RDX);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_NE, iloop);
    asm.test_rr(R10, R10);
    asm.jcc(CC_E, iout);
    asm.dec_r(R9);
    asm.store8_imm8(R9, 0, b'-');
    asm.bind(iout);
    asm.mov_rr(RCX, R9);
    asm.mov_rr(RDX, R8);
    asm.sub_rr(RDX, R9);
    asm.call_rel(w);
    asm.leave();
    asm.ret();
    pi
}

/// `bs_print_uint(rcx)` — unsigned decimal.
fn print_uint(asm: &mut Asm, w: u32) -> u32 {
    let pu = asm.label();
    asm.bind(pu);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(64);
    asm.mov_rr(RAX, RCX);
    asm.lea(R8, RSP, 63);
    asm.mov_rr(R9, R8);
    asm.mov_imm64(RCX, 10);
    let uloop = asm.label();
    asm.bind(uloop);
    asm.xor_rr(RDX, RDX);
    asm.div_r(RCX);
    asm.add_imm8(RDX, b'0');
    asm.dec_r(R9);
    asm.store8(R9, 0, RDX);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_NE, uloop);
    asm.mov_rr(RCX, R9);
    asm.mov_rr(RDX, R8);
    asm.sub_rr(RDX, R9);
    asm.call_rel(w);
    asm.leave();
    asm.ret();
    pu
}

/// `bs_print_hex(rcx)` — `0x...` lowercase.
fn print_hex(asm: &mut Asm, w: u32) -> u32 {
    let ph = asm.label();
    asm.bind(ph);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(64);
    asm.mov_rr(RAX, RCX);
    asm.lea(R8, RSP, 63);
    asm.mov_rr(R9, R8);
    asm.mov_imm64(RCX, 16);
    let hloop = asm.label();
    let hdigit = asm.label();
    let hstore = asm.label();
    asm.bind(hloop);
    asm.xor_rr(RDX, RDX);
    asm.div_r(RCX);
    asm.cmp_imm8(RDX, 10);
    asm.jcc(CC_B, hdigit);
    asm.add_imm8(RDX, b'a' - 10);
    asm.jmp(hstore);
    asm.bind(hdigit);
    asm.add_imm8(RDX, b'0');
    asm.bind(hstore);
    asm.dec_r(R9);
    asm.store8(R9, 0, RDX);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_NE, hloop);
    asm.dec_r(R9);
    asm.store8_imm8(R9, 0, b'x');
    asm.dec_r(R9);
    asm.store8_imm8(R9, 0, b'0');
    asm.mov_rr(RCX, R9);
    asm.mov_rr(RDX, R8);
    asm.sub_rr(RDX, R9);
    asm.call_rel(w);
    asm.leave();
    asm.ret();
    ph
}

/// `bs_print_str(rcx = ptr)` — `null` for a null pointer.
fn print_str(asm: &mut Asm, w: u32, sl: u32, null_off: u32) -> u32 {
    let ps = asm.label();
    asm.bind(ps);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(32);
    let have = asm.label();
    asm.test_rr(RCX, RCX);
    asm.jcc(CC_NE, have);
    asm.lea_rip(RCX, Fixup::Rdata(null_off));
    asm.bind(have);
    asm.store(RSP, 24, RCX);
    asm.call_rel(sl);
    asm.mov_rr(RDX, RAX);
    asm.load(RCX, RSP, 24);
    asm.call_rel(w);
    asm.leave();
    asm.ret();
    ps
}

/// `bs_print_float(xmm0 = double)` — sign, integer part, `.`, six digits.
fn print_float(asm: &mut Asm, w: u32, pi: u32) -> u32 {
    let pf = asm.label();
    asm.bind(pf);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(96);
    asm.movsd_mem_xmm(RBP, -8, XMM0);

    let f_nan = asm.label();
    let f_inf = asm.label();
    asm.movq_r64_xmm(RAX, XMM0);
    asm.mov_imm64(RCX, 0x7FFF_FFFF_FFFF_FFFFu64 as i64);
    asm.and_rr(RAX, RCX);
    asm.mov_imm64(RDX, 0x7FF0_0000_0000_0000u64 as i64);
    asm.cmp_rr(RAX, RDX);
    asm.jcc(CC_A, f_nan);
    asm.jcc(CC_E, f_inf);

    let f_pos = asm.label();
    asm.movq_r64_xmm(RAX, XMM0);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_NS, f_pos);
    asm.mov_imm64(RCX, b'-' as i64);
    asm.store_rip8(RCX, Fixup::Data(D_CHARBUF));
    asm.lea_rip(RCX, Fixup::Data(D_CHARBUF));
    asm.mov_imm64(RDX, 1);
    asm.call_rel(w);
    asm.movsd_xmm_mem(XMM0, RBP, -8);
    asm.movq_r64_xmm(RAX, XMM0);
    asm.shl_imm(RAX, 1);
    asm.shr_imm(RAX, 1);
    asm.movq_xmm_r64(XMM0, RAX);
    asm.movsd_mem_xmm(RBP, -8, XMM0);

    asm.bind(f_pos);
    asm.cvttsd2si(RAX, XMM0);
    asm.store(RBP, -16, RAX);
    asm.cvtsi2sd(XMM1, RAX);
    asm.subsd(XMM0, XMM1);
    asm.mov_imm64(RAX, 1_000_000);
    asm.cvtsi2sd(XMM2, RAX);
    asm.mulsd(XMM0, XMM2);
    asm.cvttsd2si(RAX, XMM0);
    asm.store(RBP, -24, RAX);

    asm.load(RCX, RBP, -16);
    asm.call_rel(pi);

    asm.mov_imm64(RCX, b'.' as i64);
    asm.store_rip8(RCX, Fixup::Data(D_CHARBUF));
    asm.lea_rip(RCX, Fixup::Data(D_CHARBUF));
    asm.mov_imm64(RDX, 1);
    asm.call_rel(w);

    asm.mov_imm64(RAX, 100_000);
    asm.store(RBP, -32, RAX);
    asm.mov_imm64(RAX, 6);
    asm.store(RBP, -40, RAX);

    let d_loop = asm.label();
    asm.bind(d_loop);
    asm.load(R8, RBP, -24);
    asm.load(R9, RBP, -32);
    asm.mov_rr(RAX, R8);
    asm.mov_imm64(RDX, 0);
    asm.div_r(R9);
    asm.store(RBP, -24, RDX);
    asm.add_imm32(RAX, b'0' as i32);
    asm.store_rip8(RAX, Fixup::Data(D_CHARBUF));
    asm.lea_rip(RCX, Fixup::Data(D_CHARBUF));
    asm.mov_imm64(RDX, 1);
    asm.call_rel(w);
    asm.load(RAX, RBP, -32);
    asm.mov_imm64(RCX, 10);
    asm.mov_imm64(RDX, 0);
    asm.div_r(RCX);
    asm.store(RBP, -32, RAX);
    asm.load(RAX, RBP, -40);
    asm.dec_r(RAX);
    asm.store(RBP, -40, RAX);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_NE, d_loop);
    asm.leave();
    asm.ret();

    let nan_pos = asm.label();
    asm.bind(f_nan);
    asm.movq_r64_xmm(RAX, XMM0);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_NS, nan_pos);
    asm.mov_imm64(RCX, b'-' as i64);
    asm.store_rip8(RCX, Fixup::Data(D_CHARBUF));
    asm.lea_rip(RCX, Fixup::Data(D_CHARBUF));
    asm.mov_imm64(RDX, 1);
    asm.call_rel(w);
    asm.movsd_xmm_mem(XMM0, RBP, -8);
    asm.bind(nan_pos);
    asm.mov_imm64(RAX, (b'n' as i64) | ((b'a' as i64) << 8) | ((b'n' as i64) << 16));
    asm.store(RBP, -48, RAX);
    asm.lea(RCX, RBP, -48);
    asm.mov_imm64(RDX, 3);
    asm.call_rel(w);
    asm.leave();
    asm.ret();

    let inf_pos = asm.label();
    asm.bind(f_inf);
    asm.movq_r64_xmm(RAX, XMM0);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_NS, inf_pos);
    asm.mov_imm64(RCX, b'-' as i64);
    asm.store_rip8(RCX, Fixup::Data(D_CHARBUF));
    asm.lea_rip(RCX, Fixup::Data(D_CHARBUF));
    asm.mov_imm64(RDX, 1);
    asm.call_rel(w);
    asm.bind(inf_pos);
    asm.mov_imm64(RAX, (b'i' as i64) | ((b'n' as i64) << 8) | ((b'f' as i64) << 16));
    asm.store(RBP, -48, RAX);
    asm.lea(RCX, RBP, -48);
    asm.mov_imm64(RDX, 3);
    asm.call_rel(w);
    asm.leave();
    asm.ret();
    pf
}

/// `bs_read_alloc() -> rax` — heap string.
fn read_alloc(asm: &mut Asm, rd: u32, ma: u32) -> u32 {
    let rda = asm.label();
    asm.bind(rda);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(64);
    asm.lea_rip(RCX, Fixup::Data(D_INBUF));
    asm.mov_imm64(RDX, (INBUF_LEN - 1) as i64);
    asm.call_rel(rd);
    asm.store(RBP, -8, RAX);
    asm.mov_rr(RCX, RAX);
    asm.inc_r(RCX);
    asm.call_rel(ma);
    asm.store(RBP, -16, RAX);
    asm.lea_rip(R8, Fixup::Data(D_INBUF));
    asm.mov_rr(R9, RAX);
    asm.load(RCX, RBP, -8);
    let cpy = asm.label();
    let cpy_done = asm.label();
    asm.bind(cpy);
    asm.test_rr(RCX, RCX);
    asm.jcc(CC_E, cpy_done);
    asm.load8zx(RDX, R8, 0);
    asm.store8(R9, 0, RDX);
    asm.inc_r(R8);
    asm.inc_r(R9);
    asm.dec_r(RCX);
    asm.jmp(cpy);
    asm.bind(cpy_done);
    asm.xor_rr(RDX, RDX);
    asm.store8(R9, 0, RDX);
    asm.load(RAX, RBP, -16);
    asm.leave();
    asm.ret();
    rda
}

/// `bs_read_int() -> rax`
fn read_int(asm: &mut Asm, rd: u32) -> u32 {
    let ri = asm.label();
    asm.bind(ri);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(64);
    asm.lea(RCX, RBP, -48);
    asm.mov_imm64(RDX, 31);
    asm.call_rel(rd);
    asm.lea(R8, RBP, -48);
    asm.xor_rr(RAX, RAX);
    asm.xor_rr(R9, R9);

    let skip = asm.label();
    let skip_adv = asm.label();
    let chk_minus = asm.label();
    let chk_plus = asm.label();
    let digits = asm.label();
    let d_end = asm.label();
    let i_done = asm.label();

    asm.bind(skip);
    asm.load8zx(RCX, R8, 0);
    asm.cmp_imm8(RCX, b' ');
    asm.jcc(CC_E, skip_adv);
    asm.cmp_imm8(RCX, b'\t');
    asm.jcc(CC_NE, chk_minus);
    asm.bind(skip_adv);
    asm.inc_r(R8);
    asm.jmp(skip);

    asm.bind(chk_minus);
    asm.cmp_imm8(RCX, b'-');
    asm.jcc(CC_NE, chk_plus);
    asm.mov_imm64(R9, 1);
    asm.inc_r(R8);
    asm.jmp(digits);

    asm.bind(chk_plus);
    asm.cmp_imm8(RCX, b'+');
    asm.jcc(CC_NE, digits);
    asm.inc_r(R8);

    asm.bind(digits);
    asm.load8zx(RCX, R8, 0);
    asm.cmp_imm8(RCX, b'0');
    asm.jcc(CC_B, d_end);
    asm.cmp_imm8(RCX, b'9');
    asm.jcc(CC_A, d_end);
    asm.add_imm32(RCX, -(b'0' as i32));
    asm.mov_imm64(RDX, 10);
    asm.imul_rr(RAX, RDX);
    asm.add_rr(RAX, RCX);
    asm.inc_r(R8);
    asm.jmp(digits);

    asm.bind(d_end);
    asm.test_rr(R9, R9);
    asm.jcc(CC_E, i_done);
    asm.neg_r(RAX);
    asm.bind(i_done);
    asm.leave();
    asm.ret();
    ri
}

// ---------------------------------------------------------------------------
// Windows backend
// ---------------------------------------------------------------------------

/// `bs_write(rcx = ptr, rdx = len)` — stdout via `WriteFile`.
fn write_win(asm: &mut Asm) -> u32 {
    let w = asm.label();
    asm.bind(w);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(48);
    asm.mov_rr(R9, RSP);
    asm.mov_rr(R8, RDX);
    asm.mov_rr(RDX, RCX);
    asm.load_rip(RCX, Fixup::Data(D_STDOUT));
    asm.store_imm32(RSP, 32, 0);
    asm.call_iat(I_WRITEFILE);
    asm.leave();
    asm.ret();
    w
}

/// `bs_read(rcx = buf, rdx = maxlen) -> rax` — one line from stdin.
fn read_win(asm: &mut Asm) -> u32 {
    let rd = asm.label();
    asm.bind(rd);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(96);
    asm.store(RBP, -8, RCX);
    asm.store(RBP, -16, RDX);
    asm.mov_imm64(RAX, 0);
    asm.store(RBP, -24, RAX);
    asm.mov_imm64(RCX, -10);
    asm.call_iat(I_GETSTDHANDLE);
    asm.store(RBP, -32, RAX);

    let rloop = asm.label();
    let rdrop = asm.label();
    let rdone = asm.label();
    asm.bind(rloop);
    asm.load(R10, RBP, -24);
    asm.load(R11, RBP, -16);
    asm.dec_r(R11);
    asm.cmp_rr(R10, R11);
    asm.jcc(CC_BE, rdrop);
    asm.jmp(rdone);

    asm.bind(rdrop);
    asm.load(RCX, RBP, -32);
    asm.lea(RDX, RBP, -48);
    asm.mov_imm64(R8, 1);
    asm.lea(R9, RBP, -56);
    asm.store_imm32(RSP, 32, 0);
    asm.store_imm32(RBP, -56, 0);
    asm.call_iat(I_READFILE);
    asm.load(R10, RBP, -56);
    asm.test_rr(R10, R10);
    asm.jcc(CC_E, rdone);

    asm.load8zx(RCX, RBP, -48);
    asm.cmp_imm8(RCX, b'\r');
    asm.jcc(CC_E, rloop);
    asm.cmp_imm8(RCX, b'\n');
    asm.jcc(CC_E, rdone);

    asm.load(R10, RBP, -8);
    asm.load(RAX, RBP, -24);
    asm.add_rr(R10, RAX);
    asm.store8(R10, 0, RCX);
    asm.inc_r(RAX);
    asm.store(RBP, -24, RAX);
    asm.jmp(rloop);

    asm.bind(rdone);
    asm.load(R10, RBP, -8);
    asm.load(RAX, RBP, -24);
    asm.add_rr(R10, RAX);
    asm.xor_rr(RCX, RCX);
    asm.store8(R10, 0, RCX);
    asm.leave();
    asm.ret();
    rd
}

fn open_win(asm: &mut Asm) -> u32 {
    let op = asm.label();
    asm.bind(op);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(96);
    let m_write = asm.label();
    let m_rw = asm.label();
    let op_go = asm.label();
    asm.cmp_imm32(RDX, 0);
    asm.jcc(CC_NE, m_write);
    asm.mov_imm64(RDX, 0x8000_0000i64);
    asm.mov_imm64(R10, 3);
    asm.jmp(op_go);
    asm.bind(m_write);
    asm.cmp_imm32(RDX, 1);
    asm.jcc(CC_NE, m_rw);
    asm.mov_imm64(RDX, 0x4000_0000i64);
    asm.mov_imm64(R10, 2);
    asm.jmp(op_go);
    asm.bind(m_rw);
    asm.mov_imm64(RDX, 0xC000_0000i64);
    asm.mov_imm64(R10, 4);
    asm.bind(op_go);
    asm.xor_rr(R8, R8);
    asm.xor_rr(R9, R9);
    asm.store(RSP, 32, R10);
    asm.store_imm32(RSP, 40, 0x80);
    asm.store_imm32(RSP, 48, 0);
    asm.call_iat(I_CREATEFILEA);
    asm.leave();
    asm.ret();
    op
}

fn file_read_win(asm: &mut Asm) -> u32 {
    let frd = asm.label();
    asm.bind(frd);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(64);
    let go = asm.label();
    asm.test_rr(RCX, RCX);
    asm.jcc(CC_NE, go);
    asm.store(RBP, -8, RDX);
    asm.store(RBP, -16, R8);
    asm.mov_imm64(RCX, -10);
    asm.call_iat(I_GETSTDHANDLE);
    asm.mov_rr(RCX, RAX);
    asm.load(RDX, RBP, -8);
    asm.load(R8, RBP, -16);
    asm.bind(go);
    asm.xor_rr(RAX, RAX);
    asm.store(RBP, -32, RAX);
    asm.lea(R9, RBP, -32);
    asm.store_imm32(RSP, 32, 0);
    asm.call_iat(I_READFILE);
    asm.load(RAX, RBP, -32);
    asm.leave();
    asm.ret();
    frd
}

fn file_write_win(asm: &mut Asm) -> u32 {
    let fwr = asm.label();
    asm.bind(fwr);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(64);
    let chk_err = asm.label();
    let std_resolve = asm.label();
    let go = asm.label();
    asm.cmp_imm32(RCX, 1);
    asm.jcc(CC_NE, chk_err);
    asm.mov_imm64(RCX, -11);
    asm.jmp(std_resolve);
    asm.bind(chk_err);
    asm.cmp_imm32(RCX, 2);
    asm.jcc(CC_NE, go);
    asm.mov_imm64(RCX, -12);
    asm.bind(std_resolve);
    asm.store(RBP, -8, RDX);
    asm.store(RBP, -16, R8);
    asm.call_iat(I_GETSTDHANDLE);
    asm.mov_rr(RCX, RAX);
    asm.load(RDX, RBP, -8);
    asm.load(R8, RBP, -16);
    asm.bind(go);
    asm.xor_rr(RAX, RAX);
    asm.store(RBP, -32, RAX);
    asm.lea(R9, RBP, -32);
    asm.store_imm32(RSP, 32, 0);
    asm.call_iat(I_WRITEFILE);
    asm.load(RAX, RBP, -32);
    asm.leave();
    asm.ret();
    fwr
}

fn close_win(asm: &mut Asm) -> u32 {
    let cl = asm.label();
    asm.bind(cl);
    asm.sub_rsp(40);
    asm.call_iat(I_CLOSEHANDLE);
    asm.add_rsp(40);
    asm.ret();
    cl
}

fn file_size_win(asm: &mut Asm) -> u32 {
    let fsz = asm.label();
    asm.bind(fsz);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(48);
    asm.lea(RDX, RBP, -16);
    asm.call_iat(I_GETFILESIZEEX);
    asm.load(RAX, RBP, -16);
    asm.leave();
    asm.ret();
    fsz
}

fn malloc_win(asm: &mut Asm, ma: u32) -> u32 {
    asm.bind(ma);
    asm.sub_rsp(40);
    asm.store(RSP, 32, RCX);
    asm.call_iat(I_GETPROCESSHEAP);
    asm.mov_rr(RCX, RAX);
    asm.xor_rr(RDX, RDX);
    asm.load(R8, RSP, 32);
    asm.call_iat(I_HEAPALLOC);
    asm.add_rsp(40);
    asm.ret();
    ma
}

fn free_win(asm: &mut Asm) -> u32 {
    let fr = asm.label();
    asm.bind(fr);
    asm.sub_rsp(40);
    asm.store(RSP, 32, RCX);
    asm.call_iat(I_GETPROCESSHEAP);
    asm.mov_rr(RCX, RAX);
    asm.xor_rr(RDX, RDX);
    asm.load(R8, RSP, 32);
    asm.call_iat(I_HEAPFREE);
    asm.add_rsp(40);
    asm.ret();
    fr
}

/// `bs_memcpy(rcx = dst, rdx = src, r8 = n) -> rax = dst`
fn memcpy(asm: &mut Asm) -> u32 {
    let f = asm.label();
    asm.bind(f);
    asm.mov_rr(RAX, RCX);
    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.mov_rr(RDI, RCX);
    asm.mov_rr(RSI, RDX);
    asm.mov_rr(RCX, R8);
    asm.rep_movsb();
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.ret();
    f
}

/// `bs_memset(rcx = dst, rdx = byte, r8 = n) -> rax = dst`
fn memset(asm: &mut Asm) -> u32 {
    let f = asm.label();
    asm.bind(f);
    asm.mov_rr(R9, RCX);
    asm.push_r(RDI);
    asm.mov_rr(RDI, RCX);
    asm.mov_rr(RCX, R8);
    asm.mov_rr(RAX, RDX);
    asm.rep_stosb();
    asm.pop_r(RDI);
    asm.mov_rr(RAX, R9);
    asm.ret();
    f
}

/// `bs_memcmp(rcx = a, rdx = b, r8 = n) -> rax`
fn memcmp(asm: &mut Asm) -> u32 {
    let f = asm.label();
    let lp = asm.label();
    let diff = asm.label();
    let eq = asm.label();
    asm.bind(f);
    asm.test_rr(R8, R8);
    asm.jcc(CC_E, eq);
    asm.bind(lp);
    asm.load8zx(RAX, RCX, 0);
    asm.load8zx(R10, RDX, 0);
    asm.cmp_rr(RAX, R10);
    asm.jcc(CC_NE, diff);
    asm.inc_r(RCX);
    asm.inc_r(RDX);
    asm.dec_r(R8);
    asm.jcc(CC_NE, lp);
    asm.bind(eq);
    asm.xor_rr(RAX, RAX);
    asm.ret();
    asm.bind(diff);
    asm.sub_rr(RAX, R10);
    asm.ret();
    f
}

/// `bs_strcmp(rcx = a, rdx = b) -> rax`
fn strcmp(asm: &mut Asm) -> u32 {
    let f = asm.label();
    let lp = asm.label();
    let diff = asm.label();
    let eq = asm.label();
    asm.bind(f);
    asm.bind(lp);
    asm.load8zx(RAX, RCX, 0);
    asm.load8zx(R10, RDX, 0);
    asm.cmp_rr(RAX, R10);
    asm.jcc(CC_NE, diff);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, eq);
    asm.inc_r(RCX);
    asm.inc_r(RDX);
    asm.jmp(lp);
    asm.bind(eq);
    asm.xor_rr(RAX, RAX);
    asm.ret();
    asm.bind(diff);
    asm.sub_rr(RAX, R10);
    asm.ret();
    f
}

/// `bs_strcpy(rcx = dst, rdx = src) -> rax = dst`
fn strcpy(asm: &mut Asm) -> u32 {
    let f = asm.label();
    let lp = asm.label();
    asm.bind(f);
    asm.mov_rr(RAX, RCX);
    asm.bind(lp);
    asm.load8zx(R10, RDX, 0);
    asm.store8(RCX, 0, R10);
    asm.inc_r(RCX);
    asm.inc_r(RDX);
    asm.test_rr(R10, R10);
    asm.jcc(CC_NE, lp);
    asm.ret();
    f
}

/// `bs_str_cat(rcx = a, rdx = b) -> rax` — heap-allocated concatenation (`null` treated as `""`).
fn str_cat(asm: &mut Asm, sl: u32, mc: u32, ma: u32) -> u32 {
    let f = asm.label();
    asm.bind(f);
    asm.push_r(RBX);
    asm.push_r(R12);
    asm.push_r(R13);
    asm.push_r(R14);
    asm.push_r(R15);
    asm.sub_rsp(32);

    asm.mov_rr(R12, RCX);
    asm.mov_rr(R13, RDX);
    asm.xor_rr(R14, R14);
    asm.xor_rr(R15, R15);

    let skip_a = asm.label();
    asm.test_rr(R12, R12);
    asm.jcc(CC_E, skip_a);
    asm.mov_rr(RCX, R12);
    asm.call_rel(sl);
    asm.mov_rr(R14, RAX);
    asm.bind(skip_a);

    let skip_b = asm.label();
    asm.test_rr(R13, R13);
    asm.jcc(CC_E, skip_b);
    asm.mov_rr(RCX, R13);
    asm.call_rel(sl);
    asm.mov_rr(R15, RAX);
    asm.bind(skip_b);

    asm.mov_rr(RCX, R14);
    asm.add_rr(RCX, R15);
    asm.inc_r(RCX);
    asm.call_rel(ma);
    asm.mov_rr(RBX, RAX);

    let cp_b = asm.label();
    asm.test_rr(R14, R14);
    asm.jcc(CC_E, cp_b);
    asm.mov_rr(RCX, RBX);
    asm.mov_rr(RDX, R12);
    asm.mov_rr(R8, R14);
    asm.call_rel(mc);
    asm.bind(cp_b);

    let nul = asm.label();
    asm.test_rr(R15, R15);
    asm.jcc(CC_E, nul);
    asm.mov_rr(RCX, RBX);
    asm.add_rr(RCX, R14);
    asm.mov_rr(RDX, R13);
    asm.mov_rr(R8, R15);
    asm.call_rel(mc);
    asm.bind(nul);

    asm.mov_rr(R10, RBX);
    asm.add_rr(R10, R14);
    asm.add_rr(R10, R15);
    asm.xor_rr(RAX, RAX);
    asm.store8(R10, 0, RAX);
    asm.mov_rr(RAX, RBX);

    asm.add_rsp(32);
    asm.pop_r(R15);
    asm.pop_r(R14);
    asm.pop_r(R13);
    asm.pop_r(R12);
    asm.pop_r(RBX);
    asm.ret();
    f
}

/// `bs_substr(rcx = s, rdx = start, r8 = len) -> rax` — bounds-clamped heap slice.
fn substr_rt(asm: &mut Asm, sl: u32, mc: u32, ma: u32) -> u32 {
    let f = asm.label();
    asm.bind(f);
    asm.push_r(RBX);
    asm.push_r(R12);
    asm.push_r(R13);
    asm.push_r(R14);
    asm.sub_rsp(40);

    asm.mov_rr(R12, RCX);
    asm.mov_rr(R13, RDX);
    asm.mov_rr(R14, R8);
    asm.xor_rr(RAX, RAX);
    let got_len = asm.label();
    asm.test_rr(R12, R12);
    asm.jcc(CC_E, got_len);
    asm.mov_rr(RCX, R12);
    asm.call_rel(sl);
    asm.bind(got_len);

    let s_nn = asm.label();
    let s_ok = asm.label();
    asm.test_rr(R13, R13);
    asm.jcc(CC_GE, s_nn);
    asm.xor_rr(R13, R13);
    asm.bind(s_nn);
    asm.cmp_rr(R13, RAX);
    asm.jcc(CC_LE, s_ok);
    asm.mov_rr(R13, RAX);
    asm.bind(s_ok);

    asm.mov_rr(R10, RAX);
    asm.sub_rr(R10, R13);
    let l_nn = asm.label();
    let l_ok = asm.label();
    asm.test_rr(R14, R14);
    asm.jcc(CC_GE, l_nn);
    asm.xor_rr(R14, R14);
    asm.bind(l_nn);
    asm.cmp_rr(R14, R10);
    asm.jcc(CC_LE, l_ok);
    asm.mov_rr(R14, R10);
    asm.bind(l_ok);

    asm.mov_rr(RCX, R14);
    asm.inc_r(RCX);
    asm.call_rel(ma);
    asm.mov_rr(RBX, RAX);

    let cp_done = asm.label();
    asm.test_rr(R14, R14);
    asm.jcc(CC_LE, cp_done);
    asm.mov_rr(RCX, RBX);
    asm.mov_rr(RDX, R12);
    asm.add_rr(RDX, R13);
    asm.mov_rr(R8, R14);
    asm.call_rel(mc);
    asm.bind(cp_done);

    asm.mov_rr(R10, RBX);
    asm.add_rr(R10, R14);
    asm.xor_rr(RAX, RAX);
    asm.store8(R10, 0, RAX);
    asm.mov_rr(RAX, RBX);

    asm.add_rsp(40);
    asm.pop_r(R14);
    asm.pop_r(R13);
    asm.pop_r(R12);
    asm.pop_r(RBX);
    asm.ret();
    f
}

/// `bs_str_find(rcx = haystack, rdx = needle) -> rax = index or -1`.
fn str_find_rt(asm: &mut Asm, sl: u32) -> u32 {
    let f = asm.label();
    let not_found = asm.label();
    let non_empty = asm.label();
    let outer = asm.label();
    let inner = asm.label();
    let next_i = asm.label();
    let found = asm.label();
    let done = asm.label();

    asm.bind(f);
    asm.push_r(RBX);
    asm.push_r(R12);
    asm.push_r(R13);
    asm.push_r(R14);
    asm.sub_rsp(40);

    asm.test_rr(RCX, RCX);
    asm.jcc(CC_E, not_found);
    asm.test_rr(RDX, RDX);
    asm.jcc(CC_E, not_found);
    asm.mov_rr(R12, RCX);
    asm.mov_rr(R13, RDX);
    asm.call_rel(sl);
    asm.mov_rr(R14, RAX);
    asm.mov_rr(RCX, R13);
    asm.call_rel(sl);
    asm.mov_rr(RBX, RAX);

    asm.test_rr(RBX, RBX);
    asm.jcc(CC_NE, non_empty);
    asm.xor_rr(RAX, RAX);
    asm.jmp(done);

    asm.bind(non_empty);
    asm.cmp_rr(RBX, R14);
    asm.jcc(CC_G, not_found);
    asm.sub_rr(R14, RBX);
    asm.xor_rr(RCX, RCX);

    asm.bind(outer);
    asm.cmp_rr(RCX, R14);
    asm.jcc(CC_G, not_found);
    asm.xor_rr(R8, R8);

    asm.bind(inner);
    asm.cmp_rr(R8, RBX);
    asm.jcc(CC_GE, found);
    asm.mov_rr(R9, R12);
    asm.add_rr(R9, RCX);
    asm.add_rr(R9, R8);
    asm.load8zx(R10, R9, 0);
    asm.mov_rr(R9, R13);
    asm.add_rr(R9, R8);
    asm.load8zx(R11, R9, 0);
    asm.cmp_rr(R10, R11);
    asm.jcc(CC_NE, next_i);
    asm.inc_r(R8);
    asm.jmp(inner);

    asm.bind(next_i);
    asm.inc_r(RCX);
    asm.jmp(outer);

    asm.bind(found);
    asm.mov_rr(RAX, RCX);
    asm.jmp(done);

    asm.bind(not_found);
    asm.mov_imm64(RAX, -1);

    asm.bind(done);
    asm.add_rsp(40);
    asm.pop_r(R14);
    asm.pop_r(R13);
    asm.pop_r(R12);
    asm.pop_r(RBX);
    asm.ret();
    f
}

/// `bs_read_bytes(rcx = path, rdx = out_len: *int) -> rax = *byte | null`
fn read_bytes_rt(asm: &mut Asm, op: u32, fsz: u32, ma: u32, rd: u32, cl: u32) -> u32 {
    let f = asm.label();
    let rloop = asm.label();
    let rdone = asm.label();
    let skip_out = asm.label();
    let fail_close = asm.label();
    let fail_null = asm.label();
    let done = asm.label();

    asm.bind(f);
    asm.push_r(RBX);
    asm.push_r(R12);
    asm.push_r(R13);
    asm.push_r(R14);
    asm.push_r(R15);
    asm.sub_rsp(32);

    asm.mov_rr(R12, RDX);
    asm.test_rr(RCX, RCX);
    asm.jcc(CC_E, fail_null);
    asm.xor_rr(RDX, RDX);
    asm.call_rel(op);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, fail_null);
    asm.cmp_imm32(RAX, -1);
    asm.jcc(CC_E, fail_null);

    asm.mov_rr(RBX, RAX);
    asm.mov_rr(RCX, RBX);
    asm.call_rel(fsz);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_S, fail_close);

    asm.mov_rr(R13, RAX);
    asm.mov_rr(RCX, R13);
    asm.inc_r(RCX);
    asm.call_rel(ma);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, fail_close);

    asm.mov_rr(R14, RAX);
    asm.xor_rr(R15, R15);

    asm.bind(rloop);
    asm.cmp_rr(R15, R13);
    asm.jcc(CC_GE, rdone);
    asm.mov_rr(RCX, RBX);
    asm.mov_rr(RDX, R14);
    asm.add_rr(RDX, R15);
    asm.mov_rr(R8, R13);
    asm.sub_rr(R8, R15);
    asm.call_rel(rd);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_LE, rdone);
    asm.add_rr(R15, RAX);
    asm.jmp(rloop);

    asm.bind(rdone);
    asm.mov_rr(RCX, RBX);
    asm.call_rel(cl);
    asm.mov_rr(R10, R14);
    asm.add_rr(R10, R15);
    asm.xor_rr(RAX, RAX);
    asm.store8(R10, 0, RAX);
    asm.test_rr(R12, R12);
    asm.jcc(CC_E, skip_out);
    asm.store(R12, 0, R15);
    asm.bind(skip_out);
    asm.mov_rr(RAX, R14);
    asm.jmp(done);

    asm.bind(fail_close);
    asm.mov_rr(RCX, RBX);
    asm.call_rel(cl);
    asm.bind(fail_null);
    asm.xor_rr(RAX, RAX);

    asm.bind(done);
    asm.add_rsp(32);
    asm.pop_r(R15);
    asm.pop_r(R14);
    asm.pop_r(R13);
    asm.pop_r(R12);
    asm.pop_r(RBX);
    asm.ret();
    f
}

/// `bs_read_file(rcx = path) -> rax = string | null`
fn read_file_rt(asm: &mut Asm, rbytes: u32) -> u32 {
    let f = asm.label();
    asm.bind(f);
    asm.xor_rr(RDX, RDX);
    asm.jmp(rbytes);
    f
}

/// `bs_write_bytes(rcx = path, rdx = data, r8 = len) -> rax = bool`
fn write_bytes_rt(asm: &mut Asm, op: u32, wr: u32, cl: u32) -> u32 {
    let f = asm.label();
    let wloop = asm.label();
    let ok_done = asm.label();
    let fail_close = asm.label();
    let fail_ret = asm.label();
    let done = asm.label();

    asm.bind(f);
    asm.push_r(RBX);
    asm.push_r(R12);
    asm.push_r(R13);
    asm.push_r(R14);
    asm.sub_rsp(40);

    asm.mov_rr(R12, RDX);
    asm.mov_rr(R13, R8);
    asm.test_rr(RCX, RCX);
    asm.jcc(CC_E, fail_ret);
    asm.mov_imm64(RDX, 1);
    asm.call_rel(op);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, fail_ret);
    asm.cmp_imm32(RAX, -1);
    asm.jcc(CC_E, fail_ret);

    asm.mov_rr(RBX, RAX);
    asm.xor_rr(R14, R14);

    asm.bind(wloop);
    asm.cmp_rr(R14, R13);
    asm.jcc(CC_GE, ok_done);
    asm.mov_rr(RCX, RBX);
    asm.mov_rr(RDX, R12);
    asm.add_rr(RDX, R14);
    asm.mov_rr(R8, R13);
    asm.sub_rr(R8, R14);
    asm.call_rel(wr);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_LE, fail_close);
    asm.add_rr(R14, RAX);
    asm.jmp(wloop);

    asm.bind(ok_done);
    asm.mov_rr(RCX, RBX);
    asm.call_rel(cl);
    asm.mov_imm64(RAX, 1);
    asm.jmp(done);

    asm.bind(fail_close);
    asm.mov_rr(RCX, RBX);
    asm.call_rel(cl);
    asm.bind(fail_ret);
    asm.xor_rr(RAX, RAX);

    asm.bind(done);
    asm.add_rsp(40);
    asm.pop_r(R14);
    asm.pop_r(R13);
    asm.pop_r(R12);
    asm.pop_r(RBX);
    asm.ret();
    f
}

/// `bs_file_exists(rcx = path) -> rax = bool`
fn file_exists_rt(asm: &mut Asm, op: u32, cl: u32) -> u32 {
    let f = asm.label();
    let no = asm.label();
    let done = asm.label();
    asm.bind(f);
    asm.sub_rsp(40);
    asm.test_rr(RCX, RCX);
    asm.jcc(CC_E, no);
    asm.xor_rr(RDX, RDX);
    asm.call_rel(op);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, no);
    asm.cmp_imm32(RAX, -1);
    asm.jcc(CC_E, no);
    asm.mov_rr(RCX, RAX);
    asm.call_rel(cl);
    asm.mov_imm64(RAX, 1);
    asm.jmp(done);
    asm.bind(no);
    asm.xor_rr(RAX, RAX);
    asm.bind(done);
    asm.add_rsp(40);
    asm.ret();
    f
}

/// `bs_exec(rcx = cmd) -> rax = exit_code | -1`
fn exec_rt(asm: &mut Asm, sp: u32, wt: u32) -> u32 {
    let f = asm.label();
    let fail = asm.label();
    let done = asm.label();
    asm.bind(f);
    asm.sub_rsp(40);
    asm.call_rel(sp);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, fail);
    asm.mov_rr(RCX, RAX);
    asm.call_rel(wt);
    asm.jmp(done);
    asm.bind(fail);
    asm.mov_imm64(RAX, -1);
    asm.bind(done);
    asm.add_rsp(40);
    asm.ret();
    f
}

fn exit_win(asm: &mut Asm) -> u32 {
    let f = asm.label();
    asm.bind(f);
    asm.sub_rsp(40);
    asm.call_iat(I_EXITPROCESS);
    asm.ud2();
    f
}

fn delete_file_win(asm: &mut Asm) -> u32 {
    let f = asm.label();
    asm.bind(f);
    asm.sub_rsp(40);
    asm.call_iat(I_DELETEFILEA);
    asm.test_rr(RAX, RAX);
    asm.setcc_r(CC_NE, RAX);
    asm.movzx_rr8(RAX, RAX);
    asm.add_rsp(40);
    asm.ret();
    f
}

fn sleep_ms_win(asm: &mut Asm) -> u32 {
    let f = asm.label();
    asm.bind(f);
    asm.sub_rsp(40);
    asm.call_iat(I_SLEEP);
    asm.add_rsp(40);
    asm.ret();
    f
}

fn ticks_ms_win(asm: &mut Asm) -> u32 {
    let f = asm.label();
    asm.bind(f);
    asm.sub_rsp(40);
    asm.call_iat(I_GETTICKCOUNT64);
    asm.add_rsp(40);
    asm.ret();
    f
}

fn spawn_win(asm: &mut Asm, sl: u32, mc: u32, ma: u32, fr: u32) -> u32 {
    let f = asm.label();
    let fail_free = asm.label();
    let fail = asm.label();
    let done = asm.label();

    asm.bind(f);
    asm.push_r(RBX);
    asm.push_r(R12);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(256);

    asm.test_rr(RCX, RCX);
    asm.jcc(CC_E, fail);
    asm.mov_rr(R12, RCX);
    asm.call_rel(sl);
    asm.mov_rr(RBX, RAX);
    asm.mov_rr(RCX, RBX);
    asm.inc_r(RCX);
    asm.call_rel(ma);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, fail);

    asm.mov_rr(RCX, RAX);
    asm.mov_rr(RDX, R12);
    asm.mov_rr(R8, RBX);
    asm.inc_r(R8);
    asm.mov_rr(R12, RAX);
    asm.call_rel(mc);

    // Zero STARTUPINFOA ([rbp-112..-8]) and PROCESS_INFORMATION ([rbp-144..-120])
    asm.xor_rr(RAX, RAX);
    let mut off = -144;
    while off < 0 {
        asm.store(RBP, off, RAX);
        off += 8;
    }
    asm.store_imm32(RBP, -112, 104); // si.cb = sizeof(STARTUPINFOA)

    asm.xor_rr(RCX, RCX);
    asm.mov_rr(RDX, R12);
    asm.xor_rr(R8, R8);
    asm.xor_rr(R9, R9);
    asm.store_imm32(RSP, 32, 1); // bInheritHandles = TRUE
    asm.xor_rr(RAX, RAX);
    asm.store(RSP, 40, RAX);
    asm.store(RSP, 48, RAX);
    asm.store(RSP, 56, RAX);
    asm.lea(RAX, RBP, -112);
    asm.store(RSP, 64, RAX);
    asm.lea(RAX, RBP, -144);
    asm.store(RSP, 72, RAX);
    asm.call_iat(I_CREATEPROCESSA);
    asm.mov_rr(RBX, RAX);

    asm.mov_rr(RCX, R12);
    asm.call_rel(fr);

    asm.test_rr(RBX, RBX);
    asm.jcc(CC_E, fail_free);

    asm.load(RCX, RBP, -136); // hThread
    asm.call_iat(I_CLOSEHANDLE);
    asm.load(RAX, RBP, -144); // hProcess
    asm.jmp(done);

    asm.bind(fail_free);
    asm.bind(fail);
    asm.xor_rr(RAX, RAX);

    asm.bind(done);
    asm.leave();
    asm.pop_r(R12);
    asm.pop_r(RBX);
    asm.ret();
    f
}

fn wait_win(asm: &mut Asm) -> u32 {
    let f = asm.label();
    let fail = asm.label();
    let ok = asm.label();
    let done = asm.label();

    asm.bind(f);
    asm.test_rr(RCX, RCX);
    asm.jcc(CC_E, fail);
    asm.cmp_imm32(RCX, -1);
    asm.jcc(CC_E, fail);

    asm.push_r(RBX);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(48);

    asm.mov_rr(RBX, RCX);
    asm.mov_imm64(RDX, 0xFFFFFFFF);
    asm.call_iat(I_WAITFORSINGLEOBJECT);

    asm.xor_rr(RAX, RAX);
    asm.store(RBP, -8, RAX);
    asm.mov_rr(RCX, RBX);
    asm.lea(RDX, RBP, -8);
    asm.call_iat(I_GETEXITCODEPROCESS);
    asm.store(RBP, -16, RAX);

    asm.mov_rr(RCX, RBX);
    asm.call_iat(I_CLOSEHANDLE);

    asm.load(R10, RBP, -16);
    asm.test_rr(R10, R10);
    asm.jcc(CC_NE, ok);
    asm.mov_imm64(RAX, -1);
    asm.jmp(done);

    asm.bind(ok);
    asm.load(RAX, RBP, -8);

    asm.bind(done);
    asm.leave();
    asm.pop_r(RBX);
    asm.ret();

    asm.bind(fail);
    asm.mov_imm64(RAX, -1);
    asm.ret();
    f
}

/// Emit every Windows runtime helper and return their labels.
pub fn emit(asm: &mut Asm, null_off: u32) -> Labels {
    let mut l = Labels::new();
    // forward declaration: bs_read_alloc uses bs_malloc, defined later
    let ma = asm.label();

    let w = write_win(asm);
    l.insert("bs_write".into(), w);
    let sl = strlen(asm);
    l.insert("bs_strlen".into(), sl);
    let mc = memcpy(asm);
    l.insert("bs_memcpy".into(), mc);
    let ms = memset(asm);
    l.insert("bs_memset".into(), ms);
    let mm = memcmp(asm);
    l.insert("bs_memcmp".into(), mm);
    let sc = strcmp(asm);
    l.insert("bs_strcmp".into(), sc);
    let sy = strcpy(asm);
    l.insert("bs_strcpy".into(), sy);
    let ac = argc(asm);
    l.insert("bs_argc".into(), ac);
    let av = argv(asm);
    l.insert("bs_argv".into(), av);
    let ia = init_args_win(asm, ma);
    l.insert("bs_init_args".into(), ia);
    let pi = print_int(asm, w);
    l.insert("bs_print_int".into(), pi);
    let pu = print_uint(asm, w);
    l.insert("bs_print_uint".into(), pu);
    let ph = print_hex(asm, w);
    l.insert("bs_print_hex".into(), ph);
    let ps = print_str(asm, w, sl, null_off);
    l.insert("bs_print_str".into(), ps);
    let rd = read_win(asm);
    l.insert("bs_read".into(), rd);
    let rda = read_alloc(asm, rd, ma);
    l.insert("bs_read_alloc".into(), rda);
    let ri = read_int(asm, rd);
    l.insert("bs_read_int".into(), ri);
    let op = open_win(asm);
    l.insert("bs_open".into(), op);
    let frd = file_read_win(asm);
    l.insert("bs_file_read".into(), frd);
    let fwr = file_write_win(asm);
    l.insert("bs_file_write".into(), fwr);
    let cl = close_win(asm);
    l.insert("bs_close".into(), cl);
    let fsz = file_size_win(asm);
    l.insert("bs_file_size".into(), fsz);
    let pf = print_float(asm, w, pi);
    l.insert("bs_print_float".into(), pf);
    malloc_win(asm, ma);
    l.insert("bs_malloc".into(), ma);
    let fr = free_win(asm);
    l.insert("bs_free".into(), fr);
    l.insert("bs_exit".into(), exit_win(asm));

    l.insert("bs_str_cat".into(), str_cat(asm, sl, mc, ma));
    l.insert("bs_substr".into(), substr_rt(asm, sl, mc, ma));
    l.insert("bs_str_find".into(), str_find_rt(asm, sl));
    let rb = read_bytes_rt(asm, op, fsz, ma, frd, cl);
    l.insert("bs_read_bytes".into(), rb);
    l.insert("bs_read_file".into(), read_file_rt(asm, rb));
    l.insert("bs_write_bytes".into(), write_bytes_rt(asm, op, fwr, cl));
    l.insert("bs_file_exists".into(), file_exists_rt(asm, op, cl));
    l.insert("bs_delete_file".into(), delete_file_win(asm));
    l.insert("bs_sleep_ms".into(), sleep_ms_win(asm));
    l.insert("bs_ticks_ms".into(), ticks_ms_win(asm));
    let sp = spawn_win(asm, sl, mc, ma, fr);
    let wt = wait_win(asm);
    l.insert("bs_spawn".into(), sp);
    l.insert("bs_wait".into(), wt);
    l.insert("bs_exec".into(), exec_rt(asm, sp, wt));
    l.insert("bs_getenv".into(), getenv_win(asm, ma));
    l.insert("bs_exe_path".into(), exe_path_win(asm, ma));

    l
}

fn getenv_win(asm: &mut Asm, ma: u32) -> u32 {
    let f = asm.label();
    let not_found = asm.label();
    asm.bind(f);
    asm.push_r(RBX);
    asm.push_r(R12);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(48);
    asm.mov_rr(RBX, RCX);

    asm.mov_rr(RCX, RBX);
    asm.xor_rr(RDX, RDX);
    asm.xor_rr(R8, R8);
    asm.call_iat(I_GETENVIRONMENTVARIABLEA);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, not_found);

    asm.mov_rr(R12, RAX);
    asm.mov_rr(RCX, RAX);
    asm.call_rel(ma);
    asm.store(RBP, -8, RAX);

    asm.mov_rr(RCX, RBX);
    asm.mov_rr(RDX, RAX);
    asm.mov_rr(R8, R12);
    asm.call_iat(I_GETENVIRONMENTVARIABLEA);
    asm.load(RAX, RBP, -8);
    asm.leave();
    asm.pop_r(R12);
    asm.pop_r(RBX);
    asm.ret();

    asm.bind(not_found);
    asm.mov_imm64(RCX, 1);
    asm.call_rel(ma);
    asm.xor_rr(RCX, RCX);
    asm.store8(RAX, 0, RCX);
    asm.leave();
    asm.pop_r(R12);
    asm.pop_r(RBX);
    asm.ret();
    f
}

fn exe_path_win(asm: &mut Asm, ma: u32) -> u32 {
    let f = asm.label();
    let ok = asm.label();
    asm.bind(f);
    asm.push_r(RBX);
    asm.sub_rsp(32);
    asm.mov_imm64(RCX, 4096);
    asm.call_rel(ma);
    asm.mov_rr(RBX, RAX);
    asm.xor_rr(RCX, RCX);
    asm.mov_rr(RDX, RBX);
    asm.mov_imm64(R8, 4096);
    asm.call_iat(I_GETMODULEFILENAMEA);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_NE, ok);
    asm.xor_rr(RCX, RCX);
    asm.store8(RBX, 0, RCX);
    asm.bind(ok);
    asm.mov_rr(RAX, RBX);
    asm.add_rsp(32);
    asm.pop_r(RBX);
    asm.ret();
    f
}

// ---------------------------------------------------------------------------
// Linux backend (raw syscalls, same register convention)
// ---------------------------------------------------------------------------

/// `bs_write(rcx = ptr, rdx = len)` — `write(1, ptr, len)`.
fn write_linux(asm: &mut Asm) -> u32 {
    let w = asm.label();
    asm.bind(w);
    // RDI/RSI are callee-saved in the generated code's convention.
    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.mov_rr(RSI, RCX);
    asm.mov_imm64(RDI, 1);
    asm.mov_imm64(RAX, 1);
    asm.syscall();
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.ret();
    w
}

/// `bs_read(rcx = buf, rdx = maxlen) -> rax` — one line from stdin.
fn read_linux(asm: &mut Asm) -> u32 {
    let rd = asm.label();
    asm.bind(rd);
    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(64);
    asm.store(RBP, -8, RCX);
    asm.store(RBP, -16, RDX);
    asm.mov_imm64(RAX, 0);
    asm.store(RBP, -24, RAX);

    let rloop = asm.label();
    let rdrop = asm.label();
    let rdone = asm.label();
    asm.bind(rloop);
    asm.load(R10, RBP, -24);
    asm.load(R11, RBP, -16);
    asm.dec_r(R11);
    asm.cmp_rr(R10, R11);
    asm.jcc(CC_BE, rdrop);
    asm.jmp(rdone);

    asm.bind(rdrop);
    asm.mov_imm64(RAX, 0); // read
    asm.xor_rr(RDI, RDI); // stdin
    asm.lea(RSI, RBP, -32);
    asm.mov_imm64(RDX, 1);
    asm.syscall();
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, rdone);

    asm.load8zx(RCX, RBP, -32);
    asm.cmp_imm8(RCX, b'\r');
    asm.jcc(CC_E, rloop);
    asm.cmp_imm8(RCX, b'\n');
    asm.jcc(CC_E, rdone);

    asm.load(R10, RBP, -8);
    asm.load(RAX, RBP, -24);
    asm.add_rr(R10, RAX);
    asm.store8(R10, 0, RCX);
    asm.inc_r(RAX);
    asm.store(RBP, -24, RAX);
    asm.jmp(rloop);

    asm.bind(rdone);
    asm.load(R10, RBP, -8);
    asm.load(RAX, RBP, -24);
    asm.add_rr(R10, RAX);
    asm.xor_rr(RCX, RCX);
    asm.store8(R10, 0, RCX);
    asm.leave();
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.ret();
    rd
}

/// `bs_open(rcx = path, rdx = mode) -> rax` — `openat(AT_FDCWD, ...)`.
fn open_linux(asm: &mut Asm) -> u32 {
    let op = asm.label();
    asm.bind(op);
    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(32);
    asm.store(RBP, -8, RCX);

    let m_write = asm.label();
    let m_rw = asm.label();
    let op_go = asm.label();
    asm.cmp_imm32(RDX, 0);
    asm.jcc(CC_NE, m_write);
    asm.mov_imm64(R8, 0); // O_RDONLY
    asm.jmp(op_go);
    asm.bind(m_write);
    asm.cmp_imm32(RDX, 1);
    asm.jcc(CC_NE, m_rw);
    asm.mov_imm64(R8, 0o1101); // O_WRONLY | O_CREAT | O_TRUNC
    asm.jmp(op_go);
    asm.bind(m_rw);
    asm.mov_imm64(R8, 0o102); // O_RDWR | O_CREAT
    asm.bind(op_go);
    asm.mov_imm64(RAX, 257); // openat
    asm.mov_imm64(RDI, -100); // AT_FDCWD
    asm.load(RSI, RBP, -8);
    asm.mov_rr(RDX, R8);
    asm.mov_imm64(R10, 0o644);
    asm.syscall();
    let ok = asm.label();
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_NS, ok);
    asm.mov_imm64(RAX, -1);
    asm.bind(ok);
    asm.leave();
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.ret();
    op
}

fn file_read_linux(asm: &mut Asm) -> u32 {
    let frd = asm.label();
    asm.bind(frd);
    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.mov_rr(RDI, RCX);
    asm.mov_rr(RSI, RDX);
    asm.mov_rr(RDX, R8);
    asm.mov_imm64(RAX, 0);
    asm.syscall();
    let ok = asm.label();
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_NS, ok);
    asm.xor_rr(RAX, RAX);
    asm.bind(ok);
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.ret();
    frd
}

fn file_write_linux(asm: &mut Asm) -> u32 {
    let fwr = asm.label();
    asm.bind(fwr);
    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.mov_rr(RDI, RCX);
    asm.mov_rr(RSI, RDX);
    asm.mov_rr(RDX, R8);
    asm.mov_imm64(RAX, 1);
    asm.syscall();
    let ok = asm.label();
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_NS, ok);
    asm.xor_rr(RAX, RAX);
    asm.bind(ok);
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.ret();
    fwr
}

fn close_linux(asm: &mut Asm) -> u32 {
    let cl = asm.label();
    asm.bind(cl);
    asm.push_r(RDI);
    asm.mov_rr(RDI, RCX);
    asm.mov_imm64(RAX, 3); // close
    asm.syscall();
    asm.pop_r(RDI);
    asm.ret();
    cl
}

/// `bs_file_size(rcx = fd) -> rax` — `lseek` to the end and back.
fn file_size_linux(asm: &mut Asm) -> u32 {
    let fsz = asm.label();
    asm.bind(fsz);
    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(32);
    asm.store(RBP, -8, RCX);

    asm.mov_imm64(RAX, 8); // lseek
    asm.mov_rr(RDI, RCX);
    asm.xor_rr(RSI, RSI);
    asm.mov_imm64(RDX, 1); // SEEK_CUR
    asm.syscall();
    asm.store(RBP, -16, RAX);

    asm.mov_imm64(RAX, 8);
    asm.load(RDI, RBP, -8);
    asm.xor_rr(RSI, RSI);
    asm.mov_imm64(RDX, 2); // SEEK_END
    asm.syscall();
    asm.store(RBP, -24, RAX);

    asm.mov_imm64(RAX, 8);
    asm.load(RDI, RBP, -8);
    asm.load(RSI, RBP, -16);
    asm.xor_rr(RDX, RDX); // SEEK_SET
    asm.syscall();

    asm.load(RAX, RBP, -24);
    asm.leave();
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.ret();
    fsz
}

/// `bs_malloc(rcx = size) -> rax` — one anonymous `mmap` per allocation.
fn malloc_linux(asm: &mut Asm, ma: u32) -> u32 {
    asm.bind(ma);
    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.mov_rr(RSI, RCX);
    asm.mov_imm64(RDX, 15);
    asm.add_rr(RSI, RDX);
    asm.mov_imm64(RDX, -16);
    asm.and_rr(RSI, RDX); // round up to 16
    asm.xor_rr(RDI, RDI); // addr = NULL
    asm.mov_imm64(RDX, 3); // PROT_READ | PROT_WRITE
    asm.mov_imm64(R10, 0x22); // MAP_PRIVATE | MAP_ANONYMOUS
    asm.mov_imm64(R8, -1); // fd
    asm.xor_rr(R9, R9); // offset
    asm.mov_imm64(RAX, 9); // mmap
    asm.syscall();
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.ret();
    ma
}

fn free_linux(asm: &mut Asm) -> u32 {
    let fr = asm.label();
    asm.bind(fr);
    asm.ret();
    fr
}

/// `bs_exit(rcx = code)` — `exit_group`.
fn exit_linux(asm: &mut Asm) -> u32 {
    let ex = asm.label();
    asm.bind(ex);
    asm.mov_rr(RDI, RCX);
    asm.mov_imm64(RAX, 231);
    asm.syscall();
    asm.ud2();
    ex
}

fn delete_file_linux(asm: &mut Asm) -> u32 {
    let f = asm.label();
    asm.bind(f);
    asm.push_r(RDI);
    asm.mov_rr(RDI, RCX);
    asm.mov_imm64(RAX, 87); // unlink
    asm.syscall();
    asm.test_rr(RAX, RAX);
    asm.setcc_r(CC_E, RAX);
    asm.movzx_rr8(RAX, RAX);
    asm.pop_r(RDI);
    asm.ret();
    f
}

fn sleep_ms_linux(asm: &mut Asm) -> u32 {
    let f = asm.label();
    let done = asm.label();
    asm.bind(f);
    asm.test_rr(RCX, RCX);
    asm.jcc(CC_LE, done);
    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(32);

    asm.mov_rr(RAX, RCX);
    asm.cqo();
    asm.mov_imm64(R10, 1000);
    asm.idiv_r(R10); // RAX = sec, RDX = ms rem
    asm.store(RBP, -16, RAX);
    asm.mov_imm64(R10, 1_000_000);
    asm.imul_rr(RDX, R10);
    asm.store(RBP, -8, RDX);

    asm.lea(RDI, RBP, -16);
    asm.xor_rr(RSI, RSI);
    asm.mov_imm64(RAX, 35); // nanosleep
    asm.syscall();

    asm.leave();
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.bind(done);
    asm.ret();
    f
}

fn ticks_ms_linux(asm: &mut Asm) -> u32 {
    let f = asm.label();
    asm.bind(f);
    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(32);

    asm.mov_imm64(RDI, 1); // CLOCK_MONOTONIC
    asm.lea(RSI, RBP, -16);
    asm.mov_imm64(RAX, 228); // clock_gettime
    asm.syscall();

    asm.load(RAX, RBP, -16); // tv_sec
    asm.mov_imm64(R10, 1000);
    asm.imul_rr(RAX, R10);
    asm.mov_rr(RCX, RAX);
    asm.load(RAX, RBP, -8); // tv_nsec
    asm.cqo();
    asm.mov_imm64(R10, 1_000_000);
    asm.idiv_r(R10);
    asm.add_rr(RAX, RCX);

    asm.leave();
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.ret();
    f
}

fn spawn_linux(asm: &mut Asm) -> u32 {
    let f = asm.label();
    let parent_or_fail = asm.label();
    let fail = asm.label();
    let done = asm.label();

    asm.bind(f);
    asm.test_rr(RCX, RCX);
    asm.jcc(CC_E, fail);

    asm.push_r(RBX);
    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(64);

    asm.mov_rr(RBX, RCX);
    asm.mov_imm64(RAX, 57); // fork
    asm.syscall();
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_NE, parent_or_fail);

    // child: execve("/bin/sh", ["/bin/sh", "-c", cmd, NULL], NULL)
    asm.mov_imm64(RAX, 0x0068_732F_6E69_622Fi64); // "/bin/sh\0"
    asm.store(RBP, -16, RAX);
    asm.mov_imm64(RAX, 0x0000_632D); // "-c\0"
    asm.store(RBP, -24, RAX);
    asm.lea(RAX, RBP, -16);
    asm.store(RBP, -56, RAX);
    asm.lea(RAX, RBP, -24);
    asm.store(RBP, -48, RAX);
    asm.store(RBP, -40, RBX);
    asm.xor_rr(RAX, RAX);
    asm.store(RBP, -32, RAX);

    asm.lea(RDI, RBP, -16);
    asm.lea(RSI, RBP, -56);
    asm.xor_rr(RDX, RDX);
    asm.mov_imm64(RAX, 59); // execve
    asm.syscall();
    asm.mov_imm64(RDI, 127);
    asm.mov_imm64(RAX, 231); // exit_group
    asm.syscall();
    asm.ud2();

    asm.bind(parent_or_fail);
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_G, done);
    asm.xor_rr(RAX, RAX);

    asm.bind(done);
    asm.leave();
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.pop_r(RBX);
    asm.ret();

    asm.bind(fail);
    asm.xor_rr(RAX, RAX);
    asm.ret();
    f
}

fn wait_linux(asm: &mut Asm) -> u32 {
    let f = asm.label();
    let fail = asm.label();
    let fail2 = asm.label();
    let done = asm.label();

    asm.bind(f);
    asm.test_rr(RCX, RCX);
    asm.jcc(CC_LE, fail);

    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(32);

    asm.xor_rr(RAX, RAX);
    asm.store(RBP, -8, RAX);
    asm.mov_rr(RDI, RCX);
    asm.lea(RSI, RBP, -8);
    asm.xor_rr(RDX, RDX);
    asm.xor_rr(R10, R10);
    asm.mov_imm64(RAX, 61); // wait4
    asm.syscall();
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_S, fail2);

    asm.load(RAX, RBP, -8);
    asm.shr_imm(RAX, 8);
    asm.mov_imm64(R10, 0xFF);
    asm.and_rr(RAX, R10);
    asm.jmp(done);

    asm.bind(fail2);
    asm.mov_imm64(RAX, -1);

    asm.bind(done);
    asm.leave();
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.ret();

    asm.bind(fail);
    asm.mov_imm64(RAX, -1);
    asm.ret();
    f
}

/// Emit every Linux runtime helper and return their labels.
pub fn emit_linux(asm: &mut Asm, null_off: u32) -> Labels {
    let mut l = Labels::new();
    let ma = asm.label();

    let w = write_linux(asm);
    l.insert("bs_write".into(), w);
    let sl = strlen(asm);
    l.insert("bs_strlen".into(), sl);
    let mc = memcpy(asm);
    l.insert("bs_memcpy".into(), mc);
    let ms = memset(asm);
    l.insert("bs_memset".into(), ms);
    let mm = memcmp(asm);
    l.insert("bs_memcmp".into(), mm);
    let sc = strcmp(asm);
    l.insert("bs_strcmp".into(), sc);
    let sy = strcpy(asm);
    l.insert("bs_strcpy".into(), sy);
    let ac = argc(asm);
    l.insert("bs_argc".into(), ac);
    let av = argv(asm);
    l.insert("bs_argv".into(), av);
    let pi = print_int(asm, w);
    l.insert("bs_print_int".into(), pi);
    let pu = print_uint(asm, w);
    l.insert("bs_print_uint".into(), pu);
    let ph = print_hex(asm, w);
    l.insert("bs_print_hex".into(), ph);
    let ps = print_str(asm, w, sl, null_off);
    l.insert("bs_print_str".into(), ps);
    let rd = read_linux(asm);
    l.insert("bs_read".into(), rd);
    let rda = read_alloc(asm, rd, ma);
    l.insert("bs_read_alloc".into(), rda);
    let ri = read_int(asm, rd);
    l.insert("bs_read_int".into(), ri);
    let op = open_linux(asm);
    l.insert("bs_open".into(), op);
    let frd = file_read_linux(asm);
    l.insert("bs_file_read".into(), frd);
    let fwr = file_write_linux(asm);
    l.insert("bs_file_write".into(), fwr);
    let cl = close_linux(asm);
    l.insert("bs_close".into(), cl);
    let fsz = file_size_linux(asm);
    l.insert("bs_file_size".into(), fsz);
    let pf = print_float(asm, w, pi);
    l.insert("bs_print_float".into(), pf);
    malloc_linux(asm, ma);
    l.insert("bs_malloc".into(), ma);
    let fr = free_linux(asm);
    l.insert("bs_free".into(), fr);
    let ex = exit_linux(asm);
    l.insert("bs_exit".into(), ex);

    l.insert("bs_str_cat".into(), str_cat(asm, sl, mc, ma));
    l.insert("bs_substr".into(), substr_rt(asm, sl, mc, ma));
    l.insert("bs_str_find".into(), str_find_rt(asm, sl));
    let rb = read_bytes_rt(asm, op, fsz, ma, frd, cl);
    l.insert("bs_read_bytes".into(), rb);
    l.insert("bs_read_file".into(), read_file_rt(asm, rb));
    l.insert("bs_write_bytes".into(), write_bytes_rt(asm, op, fwr, cl));
    l.insert("bs_file_exists".into(), file_exists_rt(asm, op, cl));
    l.insert("bs_delete_file".into(), delete_file_linux(asm));
    l.insert("bs_sleep_ms".into(), sleep_ms_linux(asm));
    l.insert("bs_ticks_ms".into(), ticks_ms_linux(asm));
    let sp = spawn_linux(asm);
    let wt = wait_linux(asm);
    l.insert("bs_spawn".into(), sp);
    l.insert("bs_wait".into(), wt);
    l.insert("bs_exec".into(), exec_rt(asm, sp, wt));
    l.insert("bs_getenv".into(), getenv_linux(asm, sl, mc, ma));
    l.insert("bs_exe_path".into(), exe_path_linux(asm, ma));

    l
}

fn getenv_linux(asm: &mut Asm, sl: u32, mc: u32, ma: u32) -> u32 {
    let f = asm.label();
    let loop_e = asm.label();
    let cmp_loop = asm.label();
    let found = asm.label();
    let not_found = asm.label();
    let done = asm.label();

    asm.bind(f);
    asm.push_r(RBX);
    asm.push_r(R12);
    asm.push_r(R13);
    asm.push_r(R14);
    asm.push_r(R15);

    asm.mov_rr(R12, RCX);
    asm.call_rel(sl);
    asm.mov_rr(R13, RAX);

    asm.load_rip(RAX, Fixup::Data(D_ARGV));
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_E, not_found);
    asm.load_rip(RDX, Fixup::Data(D_ARGC));
    asm.add_imm32(RDX, 1);
    asm.shl_imm(RDX, 3);
    asm.add_rr(RAX, RDX);
    asm.mov_rr(R14, RAX);

    asm.bind(loop_e);
    asm.load(RBX, R14, 0);
    asm.test_rr(RBX, RBX);
    asm.jcc(CC_E, not_found);
    asm.add_imm32(R14, 8);

    asm.xor_rr(RCX, RCX);
    asm.bind(cmp_loop);
    asm.cmp_rr(RCX, R13);
    asm.jcc(CC_E, found);
    asm.mov_rr(RAX, RBX);
    asm.add_rr(RAX, RCX);
    asm.load8zx(R10, RAX, 0);
    asm.mov_rr(RAX, R12);
    asm.add_rr(RAX, RCX);
    asm.load8zx(R11, RAX, 0);
    asm.cmp_rr(R10, R11);
    asm.jcc(CC_NE, loop_e);
    asm.inc_r(RCX);
    asm.jmp(cmp_loop);

    asm.bind(found);
    asm.mov_rr(RAX, RBX);
    asm.add_rr(RAX, R13);
    asm.load8zx(R10, RAX, 0);
    asm.cmp_imm8(R10, b'=');
    asm.jcc(CC_NE, loop_e);
    asm.inc_r(RAX);
    asm.mov_rr(R15, RAX);
    asm.mov_rr(RCX, R15);
    asm.call_rel(sl);
    asm.add_imm32(RAX, 1);
    asm.mov_rr(R13, RAX);
    asm.mov_rr(RCX, RAX);
    asm.call_rel(ma);
    asm.mov_rr(RBX, RAX);
    asm.mov_rr(RCX, RBX);
    asm.mov_rr(RDX, R15);
    asm.mov_rr(R8, R13);
    asm.call_rel(mc);
    asm.mov_rr(RAX, RBX);
    asm.jmp(done);

    asm.bind(not_found);
    asm.mov_imm64(RCX, 1);
    asm.call_rel(ma);
    asm.xor_rr(RCX, RCX);
    asm.store8(RAX, 0, RCX);

    asm.bind(done);
    asm.pop_r(R15);
    asm.pop_r(R14);
    asm.pop_r(R13);
    asm.pop_r(R12);
    asm.pop_r(RBX);
    asm.ret();
    f
}

fn exe_path_linux(asm: &mut Asm, ma: u32) -> u32 {
    let f = asm.label();
    let empty = asm.label();
    let done = asm.label();
    asm.bind(f);
    asm.push_r(RDI);
    asm.push_r(RSI);
    asm.push_r(RBX);
    asm.push_r(RBP);
    asm.mov_rr(RBP, RSP);
    asm.sub_rsp(32);

    asm.mov_imm64(RAX, 0x65732f636f72702f);
    asm.store(RBP, -16, RAX);
    asm.mov_imm64(RAX, 0x00006578652f666c);
    asm.store(RBP, -8, RAX);

    asm.mov_imm64(RCX, 4096);
    asm.call_rel(ma);
    asm.mov_rr(RBX, RAX);

    asm.mov_imm64(RAX, 89);
    asm.lea(RDI, RBP, -16);
    asm.mov_rr(RSI, RBX);
    asm.mov_imm64(RDX, 4095);
    asm.syscall();
    asm.test_rr(RAX, RAX);
    asm.jcc(CC_LE, empty);
    asm.mov_rr(R10, RBX);
    asm.add_rr(R10, RAX);
    asm.xor_rr(RCX, RCX);
    asm.store8(R10, 0, RCX);
    asm.jmp(done);

    asm.bind(empty);
    asm.xor_rr(RCX, RCX);
    asm.store8(RBX, 0, RCX);

    asm.bind(done);
    asm.mov_rr(RAX, RBX);
    asm.leave();
    asm.pop_r(RBX);
    asm.pop_r(RSI);
    asm.pop_r(RDI);
    asm.ret();
    f
}
