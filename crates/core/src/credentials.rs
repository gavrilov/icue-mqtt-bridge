//! The broker password in Windows Credential Manager.
//!
//! Stored as a generic credential named
//! `icue-mqtt-bridge:mqtt:<username>@<host>` so it shows up under "Windows
//! Credentials" in the Control Panel. The Win32 API is called directly
//! (`CredWriteW` / `CredReadW` / `CredDeleteW`): three small calls do not
//! justify a keyring dependency tree.
//!
//! For development and CI the environment variable
//! `ICUE_MQTT_BRIDGE_PASSWORD` overrides the stored password; it is never
//! written anywhere.

use std::ptr;

use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND, FILETIME};
use windows_sys::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC,
};

/// Environment variable that overrides the stored password.
pub const PASSWORD_ENV: &str = "ICUE_MQTT_BRIDGE_PASSWORD";

/// Errors from Credential Manager.
#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("Windows Credential Manager error {0}")]
    Os(u32),
    #[error("the password is too long")]
    TooLong,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Credential name for a broker login.
pub fn target_name(username: &str, host: &str) -> String {
    format!("icue-mqtt-bridge:mqtt:{}@{}", username.trim(), host.trim())
}

/// Stores (or replaces) the password for `username` at `host`.
pub fn store_password(username: &str, host: &str, password: &str) -> Result<(), CredentialError> {
    let target = wide(&target_name(username, host));
    let user = wide(username);
    let comment = wide("MQTT broker password for icue-mqtt-bridge");
    // UTF-16 blob, the convention used by Windows' own tools.
    let mut blob: Vec<u8> = password
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    if blob.len() > 2560 {
        return Err(CredentialError::TooLong);
    }
    let credential = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_ptr() as *mut u16,
        Comment: comment.as_ptr() as *mut u16,
        LastWritten: FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        },
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: ptr::null_mut(),
        TargetAlias: ptr::null_mut(),
        UserName: user.as_ptr() as *mut u16,
    };
    // SAFETY: all pointers reference buffers that outlive the call.
    let ok = unsafe { CredWriteW(&credential, 0) };
    // Do not leave the secret in freed memory longer than needed.
    blob.fill(0);
    if ok == 0 {
        // SAFETY: plain thread-local error read.
        return Err(CredentialError::Os(unsafe { GetLastError() }));
    }
    Ok(())
}

/// Reads the stored password; `Ok(None)` when there is none.
pub fn stored_password(username: &str, host: &str) -> Result<Option<String>, CredentialError> {
    let target = wide(&target_name(username, host));
    let mut out: *mut CREDENTIALW = ptr::null_mut();
    // SAFETY: `out` receives a buffer that is released with CredFree below.
    let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut out) };
    if ok == 0 {
        // SAFETY: plain thread-local error read.
        let code = unsafe { GetLastError() };
        return if code == ERROR_NOT_FOUND {
            Ok(None)
        } else {
            Err(CredentialError::Os(code))
        };
    }
    // SAFETY: CredReadW succeeded, so `out` points at a valid CREDENTIALW
    // whose blob is `CredentialBlobSize` bytes long.
    let password = unsafe {
        let cred = &*out;
        let bytes = if cred.CredentialBlob.is_null() {
            &[][..]
        } else {
            std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
        };
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let text = String::from_utf16_lossy(&units);
        CredFree(out as *const _);
        text
    };
    Ok(Some(password))
}

/// Removes the stored password; succeeds when there was none.
pub fn delete_password(username: &str, host: &str) -> Result<(), CredentialError> {
    let target = wide(&target_name(username, host));
    // SAFETY: NUL terminated wide string.
    let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if ok == 0 {
        // SAFETY: plain thread-local error read.
        let code = unsafe { GetLastError() };
        if code != ERROR_NOT_FOUND {
            return Err(CredentialError::Os(code));
        }
    }
    Ok(())
}

/// The password to use for a broker login: the environment override if set,
/// otherwise the one in Credential Manager. Errors are logged, not returned,
/// so a locked credential store only leads to a failed login.
pub fn resolve_password(username: &str, host: &str) -> Option<String> {
    if let Ok(value) = std::env::var(PASSWORD_ENV) {
        if !value.is_empty() {
            return Some(value);
        }
    }
    if username.is_empty() {
        return None;
    }
    match stored_password(username, host) {
        Ok(password) => password,
        Err(err) => {
            tracing::warn!("could not read the broker password: {err}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_read_delete_round_trip() {
        let user = format!("icue-unit-test-{}", std::process::id());
        let host = "unit-test.invalid";
        assert_eq!(stored_password(&user, host).unwrap(), None);
        match store_password(&user, host, "p\u{e4}ss w\u{f6}rd \u{1f512}") {
            Ok(()) => {}
            // ERROR_NO_SUCH_LOGON_SESSION: the process runs without an
            // interactive logon session (some CI runners), where Credential
            // Manager is not available at all.
            Err(CredentialError::Os(1312)) => {
                eprintln!("skipped: no logon session for Credential Manager");
                return;
            }
            Err(err) => panic!("{err}"),
        }
        assert_eq!(
            stored_password(&user, host).unwrap().as_deref(),
            Some("p\u{e4}ss w\u{f6}rd \u{1f512}")
        );
        store_password(&user, host, "second").unwrap();
        assert_eq!(
            stored_password(&user, host).unwrap().as_deref(),
            Some("second")
        );
        delete_password(&user, host).unwrap();
        assert_eq!(stored_password(&user, host).unwrap(), None);
        delete_password(&user, host).unwrap();
    }

    #[test]
    fn target_names_are_readable() {
        assert_eq!(
            target_name(" bridge ", "192.168.1.2"),
            "icue-mqtt-bridge:mqtt:bridge@192.168.1.2"
        );
    }
}
