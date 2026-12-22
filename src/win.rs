//! Minimal hand-rolled Win32 interop.
//!
//! norgb ships with zero third-party dependencies, so the handful of Win32
//! functions it needs are declared here. The binary is built with the
//! `windows` subsystem: it never opens a console of its own, which is what
//! keeps login runs completely invisible.

#![allow(non_snake_case)]

use std::ffi::c_void;

const ATTACH_PARENT_PROCESS: u32 = u32::MAX; // (DWORD)-1

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const OPEN_EXISTING: u32 = 3;
const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
const INVALID_HANDLE_VALUE: isize = -1;

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileW(
        lpFileName: *const u16,
        dwDesiredAccess: u32,
        dwShareMode: u32,
        lpSecurityAttributes: *const c_void,
        dwCreationDisposition: u32,
        dwFlagsAndAttributes: u32,
        hTemplateFile: isize,
    ) -> isize;
    fn SetStdHandle(nStdHandle: u32, hHandle: isize) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn AttachConsole(dwProcessId: u32) -> i32;
    fn MessageBoxW(hWnd: isize, lpText: *const u16, lpCaption: *const u16, uType: u32) -> i32;
}

const MB_OK: u32 = 0x0000_0000;
const MB_ICONERROR: u32 = 0x0000_0010;
const MB_ICONINFORMATION: u32 = 0x0000_0040;

/// Encode a string as a NUL-terminated UTF-16 buffer for Win32 parameters.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Attach to the console of the process that launched us (if any) and point
/// the std output handles at it.
///
/// Because the binary uses the `windows` subsystem there is no console of its
/// own, so output is invisible by default. Interactive commands call this
/// first thing so they can talk to the terminal they were started from.
///
/// Returns `true` when console output is possible afterwards.
pub fn attach_parent_console() -> bool {
    unsafe {
        // SAFETY: (DWORD)-1 asks for the parent process' console; a zero
        // result simply means there is none (Explorer, Task Scheduler, ...).
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return false;
        }
        // SAFETY: AttachConsole does not refresh the process' std handles, so
        // open the console screen buffer and rebind them ourselves.
        let name = wide("CONOUT$");
        let handle = CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            0,
        );
        if handle == INVALID_HANDLE_VALUE || handle == 0 {
            return false;
        }
        SetStdHandle(STD_OUTPUT_HANDLE, handle);
        SetStdHandle(STD_ERROR_HANDLE, handle);
        true
    }
}

/// Show an informational dialog. Used when there is no console to print to
/// (double-clicked in Explorer, launched by a shortcut, ...).
pub fn message_box_info(text: &str) {
    unsafe {
        // SAFETY: all string buffers are NUL-terminated UTF-16 and outlive the call.
        MessageBoxW(
            0,
            wide(text).as_ptr(),
            wide("norgb").as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// Show an error dialog.
pub fn message_box_error(text: &str) {
    unsafe {
        // SAFETY: as above.
        MessageBoxW(
            0,
            wide(text).as_ptr(),
            wide("norgb").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
