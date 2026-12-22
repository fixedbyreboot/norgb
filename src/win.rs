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

const HKEY_CURRENT_USER: isize = 0x8000_0001isize;
const KEY_QUERY_VALUE: u32 = 0x0000_0001;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;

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
    fn GetStdHandle(nStdHandle: u32) -> isize;
    fn SetStdHandle(nStdHandle: u32, hHandle: isize) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn AttachConsole(dwProcessId: u32) -> i32;
    fn MessageBoxW(hWnd: isize, lpText: *const u16, lpCaption: *const u16, uType: u32) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        hKey: isize,
        lpSubKey: *const u16,
        ulOptions: u32,
        samDesired: u32,
        phkResult: *mut isize,
    ) -> i32;
    fn RegQueryValueExW(
        hKey: isize,
        lpValueName: *const u16,
        lpReserved: *const u32,
        lpType: *mut u32,
        lpData: *mut u8,
        lpcbData: *mut u32,
    ) -> i32;
    fn RegCloseKey(hKey: isize) -> i32;
}

const MB_OK: u32 = 0x0000_0000;
const MB_ICONERROR: u32 = 0x0000_0010;
const MB_ICONINFORMATION: u32 = 0x0000_0040;

/// Encode a string as a NUL-terminated UTF-16 buffer for Win32 parameters.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Make sure console-style output is possible and return whether `println!`
/// will reach something useful (a console or a redirected pipe/file).
///
/// Because the binary uses the `windows` subsystem there is no console of its
/// own, so output is invisible by default. When stdout is already valid — for
/// example `norgb --list > devices.txt` or a pipe — the handles are left
/// untouched so the redirection keeps working. Only when there is no usable
/// stdout at all do we attach to the parent process' console.
pub fn attach_parent_console() -> bool {
    unsafe {
        // SAFETY: plain handle query; NULL/-1 simply mean "no stdout handle",
        // which is the normal state for a windows-subsystem process.
        let existing = GetStdHandle(STD_OUTPUT_HANDLE);
        if existing != 0 && existing != INVALID_HANDLE_VALUE {
            // A console, pipe, or file is already wired up — do not touch it.
            return true;
        }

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

/// Read a string value (REG_SZ / REG_EXPAND_SZ) from HKCU. Returns `None`
/// when the key or value does not exist or cannot be read.
///
/// This avoids parsing reg.exe output, which is both localized and encoded in
/// legacy OEM codepages on non-UTF-8 systems.
pub fn query_hkcu_string(subkey: &str, value_name: &str) -> Option<String> {
    unsafe {
        // SAFETY: all wide-string buffers are NUL-terminated and outlive the
        // calls; the key handle is closed on every path below.
        let subkey_buf = wide(subkey);
        let mut hkey: isize = 0;
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_buf.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != 0
        {
            return None;
        }

        let value_buf = wide(value_name);
        let mut value_type: u32 = 0;
        let mut byte_len: u32 = 0;
        if RegQueryValueExW(
            hkey,
            value_buf.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            std::ptr::null_mut(),
            &mut byte_len,
        ) != 0
            || (value_type != REG_SZ && value_type != REG_EXPAND_SZ)
            || byte_len == 0
        {
            RegCloseKey(hkey);
            return None;
        }

        let mut buf = vec![0u8; byte_len as usize];
        let status = RegQueryValueExW(
            hkey,
            value_buf.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            buf.as_mut_ptr(),
            &mut byte_len,
        );
        RegCloseKey(hkey);
        if status != 0 {
            return None;
        }

        buf.truncate(byte_len as usize);
        let units: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        Some(
            String::from_utf16_lossy(&units)
                .trim_end_matches('\0')
                .to_string(),
        )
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
