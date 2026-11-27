//! Console plumbing for a GUI-subsystem exe.

use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK, FILE_TYPE_PIPE};
use windows_sys::Win32::System::Console::{
    AllocConsole, AttachConsole, GetConsoleMode, GetStdHandle, SetConsoleCtrlHandler,
    SetConsoleMode, SetStdHandle, ATTACH_PARENT_PROCESS, ENABLE_ECHO_INPUT, STD_ERROR_HANDLE,
    STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};

fn handle_usable(handle: HANDLE) -> bool {
    !handle.is_null() && handle != INVALID_HANDLE_VALUE
}

/// True when a standard handle points at a pipe or file (redirected).
fn is_redirected(which: u32) -> bool {
    // SAFETY: querying a standard handle has no preconditions.
    unsafe {
        let handle = GetStdHandle(which);
        if !handle_usable(handle) {
            return false;
        }
        let kind = GetFileType(handle);
        kind == FILE_TYPE_PIPE || kind == FILE_TYPE_DISK
    }
}

/// Whether standard input comes from a pipe or file.
pub fn stdin_is_redirected() -> bool {
    is_redirected(STD_INPUT_HANDLE)
}

/// Points stdout/stderr at the console of this process unless they are
/// redirected. The CONOUT$ handles are leaked on purpose: they must stay
/// valid for the rest of the process.
fn bind_console_output() {
    for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        if is_redirected(which) {
            continue;
        }
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
            // SAFETY: the handle stays open because the File is leaked.
            unsafe {
                SetStdHandle(which, file.as_raw_handle() as HANDLE);
            }
            std::mem::forget(file);
        }
    }
}

/// Attaches to the console of the shell that started this process so CLI
/// output is visible. Does nothing useful when started from Explorer.
pub fn attach() {
    // SAFETY: AttachConsole has no pointer arguments.
    let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0;
    if attached {
        bind_console_output();
        // The shell already printed its next prompt; start on a fresh line.
        if !is_redirected(STD_OUTPUT_HANDLE) {
            println!();
        }
    }
}

/// Asks for a secret without echo. Uses the attached console, or opens a new
/// console window when there is none (e.g. started from Explorer).
pub fn prompt_secret(prompt: &str) -> Option<String> {
    let mut console_in = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("CONIN$")
    {
        Ok(file) => file,
        Err(_) => {
            // SAFETY: AllocConsole has no arguments.
            if unsafe { AllocConsole() } == 0 {
                return None;
            }
            bind_console_output();
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("CONIN$")
                .ok()?
        }
    };
    let mut console_out = std::fs::OpenOptions::new()
        .write(true)
        .open("CONOUT$")
        .ok()?;
    let handle = console_in.as_raw_handle() as HANDLE;
    let mut mode = 0u32;
    // SAFETY: valid console handle and out pointer.
    let has_mode = unsafe { GetConsoleMode(handle, &mut mode) } != 0;
    if has_mode {
        // SAFETY: same handle; only the echo flag is cleared.
        unsafe { SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT) };
    }
    let _ = write!(console_out, "{prompt}");
    let _ = console_out.flush();
    let mut bytes = Vec::new();
    let mut byte = [0u8; 1];
    while let Ok(1) = console_in.read(&mut byte) {
        if byte[0] == b'\n' {
            break;
        }
        bytes.push(byte[0]);
    }
    if has_mode {
        // SAFETY: restore the original mode.
        unsafe { SetConsoleMode(handle, mode) };
    }
    let _ = writeln!(console_out);
    let text = String::from_utf8_lossy(&bytes)
        .trim_end_matches(['\r', '\n'])
        .to_string();
    Some(text)
}

static CTRL_C: OnceLock<Mutex<Sender<()>>> = OnceLock::new();

unsafe extern "system" fn ctrl_handler(_kind: u32) -> i32 {
    if let Some(tx) = CTRL_C.get() {
        if let Ok(tx) = tx.lock() {
            let _ = tx.send(());
        }
    }
    // Handled: the main thread shuts down cleanly and releases SDK control.
    1
}

/// Sends `()` on `tx` when Ctrl+C / Ctrl+Break is pressed or the console
/// window is closed.
pub fn on_ctrl_c(tx: Sender<()>) {
    if CTRL_C.set(Mutex::new(tx)).is_ok() {
        // SAFETY: the handler is a valid `extern "system"` function that
        // lives for the whole process.
        unsafe {
            SetConsoleCtrlHandler(Some(ctrl_handler), 1);
        }
    }
}
