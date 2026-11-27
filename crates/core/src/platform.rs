//! Windows integration: single instance, signals between instances,
//! start at logon (Task Scheduler) and console attachment.

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::ptr;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForMultipleObjects, EVENT_MODIFY_STATE,
    INFINITE,
};

const MUTEX_NAME: &str = "Local\\icue-mqtt-bridge-instance";
const SHOW_EVENT: &str = "Local\\icue-mqtt-bridge-show";
const QUIT_EVENT: &str = "Local\\icue-mqtt-bridge-quit";
/// Name of the Task Scheduler entry.
pub const TASK_NAME: &str = "icue-mqtt-bridge";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Environment variable that names a separate instance (development: run a
/// test build next to the installed bridge). It only changes the names of
/// the instance lock and signals.
pub const INSTANCE_ENV: &str = "ICUE_MQTT_BRIDGE_INSTANCE";

fn object_name(base: &str) -> Vec<u16> {
    let suffix: String = std::env::var(INSTANCE_ENV)
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(32)
        .collect();
    if suffix.is_empty() {
        wide(base)
    } else {
        wide(&format!("{base}-{suffix}"))
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Holds the named mutex that marks the running bridge.
pub struct SingleInstance(HANDLE);

// SAFETY: a mutex handle may be closed from any thread.
unsafe impl Send for SingleInstance {}

impl SingleInstance {
    /// Returns `None` when another instance already runs in this session.
    pub fn acquire() -> Option<Self> {
        let name = object_name(MUTEX_NAME);
        // SAFETY: valid NUL terminated name, default security.
        let handle = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: plain thread-local error read right after the call.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: handle came from CreateMutexW.
            unsafe { CloseHandle(handle) };
            return None;
        }
        Some(Self(handle))
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: handle came from CreateMutexW.
        unsafe { CloseHandle(self.0) };
    }
}

/// Requests one instance can send to the running one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// Open the window.
    Show,
    /// Release SDK control and exit.
    Quit,
}

/// Sends a signal to the running instance; false when none is running.
pub fn signal_running_instance(signal: Signal) -> bool {
    let name = object_name(match signal {
        Signal::Show => SHOW_EVENT,
        Signal::Quit => QUIT_EVENT,
    });
    // SAFETY: valid name; the handle is closed below.
    unsafe {
        let handle = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
        if handle.is_null() {
            return false;
        }
        let ok = SetEvent(handle) != 0;
        CloseHandle(handle);
        ok
    }
}

/// Listens for [`Signal`]s from other instances on a background thread for
/// the rest of the process lifetime.
pub fn listen_for_signals<F>(on_signal: F)
where
    F: Fn(Signal) + Send + 'static,
{
    let show = object_name(SHOW_EVENT);
    let quit = object_name(QUIT_EVENT);
    // SAFETY: auto-reset, initially unsignalled events with valid names.
    let handles = unsafe {
        [
            CreateEventW(ptr::null(), 0, 0, show.as_ptr()),
            CreateEventW(ptr::null(), 0, 0, quit.as_ptr()),
        ]
    };
    if handles.iter().any(|h| h.is_null()) {
        tracing::warn!("could not create the instance signal events");
        return;
    }
    // Raw handles are not Send; pass them as integers.
    let raw = [handles[0] as usize, handles[1] as usize];
    let spawned = std::thread::Builder::new()
        .name("instance-signals".into())
        .spawn(move || {
            let handles = [raw[0] as HANDLE, raw[1] as HANDLE];
            loop {
                // SAFETY: both handles stay valid for the process lifetime.
                let result = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                match result.wrapping_sub(WAIT_OBJECT_0) {
                    0 => on_signal(Signal::Show),
                    1 => {
                        on_signal(Signal::Quit);
                        break;
                    }
                    _ => break,
                }
            }
        });
    if spawned.is_err() {
        tracing::warn!("could not start the instance signal thread");
    }
}

/// Attaches a GUI-subsystem process to the console of the shell that
/// started it, so CLI output is visible. Does nothing when output is
/// redirected or there is no parent console.
pub fn attach_parent_console() {
    // SAFETY: no arguments that could be invalid.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The Task Scheduler definition: start at logon of this user, in the
/// user's interactive session, without elevation (iCUE and SDK clients must
/// run with the same rights).
pub fn task_xml(exe: &Path, user: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Starts icue-mqtt-bridge (Corsair iCUE lighting over MQTT) at logon.</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
      <Delay>PT5S</Delay>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Enabled>true</Enabled>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>run --minimized</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        user = xml_escape(user),
        exe = xml_escape(&exe.display().to_string()),
    )
}

fn current_user() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    match std::env::var("USERDOMAIN") {
        Ok(domain) if !domain.is_empty() => format!("{domain}\\{user}"),
        _ => user,
    }
}

fn schtasks(args: &[&str]) -> Result<String, String> {
    let output = Command::new("schtasks.exe")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("could not run schtasks.exe: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
    .trim()
    .to_string();
    if output.status.success() {
        Ok(text)
    } else {
        Err(text)
    }
}

/// Creates (or replaces) the "start at logon" task for `exe`.
pub fn install_autostart(exe: &Path) -> Result<(), String> {
    let xml = task_xml(exe, &current_user());
    let file =
        std::env::temp_dir().join(format!("icue-mqtt-bridge-task-{}.xml", std::process::id()));
    // schtasks expects UTF-16 with a byte order mark.
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(xml.encode_utf16().flat_map(|u| u.to_le_bytes()));
    std::fs::write(&file, bytes).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    let result = schtasks(&[
        "/Create",
        "/TN",
        TASK_NAME,
        "/XML",
        &file.display().to_string(),
        "/F",
    ]);
    let _ = std::fs::remove_file(&file);
    result.map(|_| ())
}

/// Removes the task; succeeds when it did not exist.
pub fn uninstall_autostart() -> Result<(), String> {
    if !autostart_installed() {
        return Ok(());
    }
    schtasks(&["/Delete", "/TN", TASK_NAME, "/F"]).map(|_| ())
}

/// Whether the task exists.
pub fn autostart_installed() -> bool {
    schtasks(&["/Query", "/TN", TASK_NAME]).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_definition_runs_minimized_at_logon_without_elevation() {
        let xml = task_xml(
            Path::new(r"C:\Program Files\A&B\icue-mqtt-bridge.exe"),
            r"PC\alice",
        );
        assert!(xml.contains("<LogonTrigger>"));
        assert!(xml.contains(r"<UserId>PC\alice</UserId>"));
        assert!(xml.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(xml.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(xml.contains(r"<Command>C:\Program Files\A&amp;B\icue-mqtt-bridge.exe</Command>"));
        assert!(xml.contains("<Arguments>run --minimized</Arguments>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
    }

    #[test]
    fn signalling_without_a_running_instance_reports_false() {
        // The unit test process never creates the events.
        assert!(!signal_running_instance(Signal::Show) || SingleInstance::acquire().is_none());
    }
}
