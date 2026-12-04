#![allow(dead_code)]
//! Fixed ABI constants shared by the code generator and the runtime.

/// Offset in `.data` of the cached stdout handle.
pub const D_STDOUT: u32 = 0;
/// One-byte scratch buffer used when printing a `char`.
pub const D_CHARBUF: u32 = 8;
/// Console input line buffer (`read_str` / `read_int` / `read_char`).
pub const D_INBUF: u32 = 16;
/// Length of the input buffer.
pub const INBUF_LEN: u32 = 1024;
/// `argc` captured at process start.
pub const D_ARGC: u32 = D_INBUF + INBUF_LEN;
/// `char **argv` captured at process start.
pub const D_ARGV: u32 = D_ARGC + 8;
/// First offset available for user globals.
pub const D_GLOBALS: u32 = D_ARGV + 8;

pub const I_GETSTDHANDLE: u32 = 0;
pub const I_WRITEFILE: u32 = 1;
pub const I_EXITPROCESS: u32 = 2;
pub const I_GETPROCESSHEAP: u32 = 3;
pub const I_HEAPALLOC: u32 = 4;
pub const I_HEAPFREE: u32 = 5;
pub const I_READFILE: u32 = 6;
pub const I_CREATEFILEA: u32 = 7;
pub const I_CLOSEHANDLE: u32 = 8;
pub const I_GETFILESIZEEX: u32 = 9;
pub const I_GETCOMMANDLINEW: u32 = 10;
pub const I_WIDECHARTOMULTIBYTE: u32 = 11;
pub const I_CREATEPROCESSA: u32 = 12;
pub const I_WAITFORSINGLEOBJECT: u32 = 13;
pub const I_GETEXITCODEPROCESS: u32 = 14;
pub const I_DELETEFILEA: u32 = 15;
pub const I_SLEEP: u32 = 16;
pub const I_GETTICKCOUNT64: u32 = 17;
pub const I_GETENVIRONMENTVARIABLEA: u32 = 18;
pub const I_GETMODULEFILENAMEA: u32 = 19;

pub const IMPORTS: &[(&str, &str)] = &[
    ("kernel32.dll", "GetStdHandle"),
    ("kernel32.dll", "WriteFile"),
    ("kernel32.dll", "ExitProcess"),
    ("kernel32.dll", "GetProcessHeap"),
    ("kernel32.dll", "HeapAlloc"),
    ("kernel32.dll", "HeapFree"),
    ("kernel32.dll", "ReadFile"),
    ("kernel32.dll", "CreateFileA"),
    ("kernel32.dll", "CloseHandle"),
    ("kernel32.dll", "GetFileSizeEx"),
    ("kernel32.dll", "GetCommandLineW"),
    ("kernel32.dll", "WideCharToMultiByte"),
    ("kernel32.dll", "CreateProcessA"),
    ("kernel32.dll", "WaitForSingleObject"),
    ("kernel32.dll", "GetExitCodeProcess"),
    ("kernel32.dll", "DeleteFileA"),
    ("kernel32.dll", "Sleep"),
    ("kernel32.dll", "GetTickCount64"),
    ("kernel32.dll", "GetEnvironmentVariableA"),
    ("kernel32.dll", "GetModuleFileNameA"),
];

/// Size of the runtime-managed prefix in `.data`.
pub const DATA_HEAD: usize = D_GLOBALS as usize;
