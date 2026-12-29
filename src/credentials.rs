// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The API keys of model servers, in Windows Credential Manager. A key is saved for one server
//! address, so changing the address never sends it to another server.
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
    CredDeleteW, CredFree, CredReadW, CredWriteW,
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn target(server: &str) -> Vec<u16> {
    wide(&format!("SIECode model server {server}"))
}

fn failed(what: &str, code: u32) -> String {
    let error = std::io::Error::from_raw_os_error(code as i32);
    format!("Could not {what} the API key in Windows Credential Manager: {error}")
}

/// The key saved for the server, if there is one.
pub fn read(server: &str) -> Result<Option<String>, String> {
    let target = target(server);
    let mut found: *mut CREDENTIALW = null_mut();
    // SAFETY: the name ends in a null, and `found` receives a buffer that CredFree releases.
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) } == 0 {
        // SAFETY: reads the calling thread's last error.
        return match unsafe { GetLastError() } {
            ERROR_NOT_FOUND => Ok(None),
            code => Err(failed("read", code)),
        };
    }
    // SAFETY: the call succeeded, so `found` points to a credential whose blob has the given
    // size. An empty blob may have no pointer. The bytes are copied before the buffer is freed.
    let bytes = unsafe {
        let credential = &*found;
        let bytes = if credential.CredentialBlob.is_null() {
            Vec::new()
        } else {
            let size = credential.CredentialBlobSize as usize;
            std::slice::from_raw_parts(credential.CredentialBlob, size).to_vec()
        };
        CredFree(found.cast());
        bytes
    };
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "The saved API key is not readable. Enter it again in Settings.".into())
}

pub fn write(server: &str, key: &str) -> Result<(), String> {
    if key.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
        return Err("The API key is too long".into());
    }
    let mut target = target(server);
    let mut user = wide("API key");
    let mut blob = key.as_bytes().to_vec();
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        // Kept across restarts for this user on this computer only.
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        Attributes: null_mut(),
        UserName: user.as_mut_ptr(),
        ..Default::default()
    };
    // SAFETY: every pointer is to a buffer that outlives the call, and Windows copies them.
    if unsafe { CredWriteW(&credential, 0) } == 0 {
        // SAFETY: reads the calling thread's last error.
        return Err(failed("save", unsafe { GetLastError() }));
    }
    Ok(())
}

/// Remove the server's key. One that was never saved is no error.
pub fn delete(server: &str) -> Result<(), String> {
    let target = target(server);
    // SAFETY: the name ends in a null and outlives the call.
    if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
        // SAFETY: reads the calling thread's last error.
        return match unsafe { GetLastError() } {
            ERROR_NOT_FOUND => Ok(()),
            code => Err(failed("remove", code)),
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_belongs_to_one_server_until_it_is_removed() {
        let server = format!("http://test-{}.invalid/v1", std::process::id());
        let other = format!("{server}/other");
        assert_eq!(read(&server).unwrap(), None);
        write(&server, "first").unwrap();
        write(&server, "sécond").unwrap();
        let saved = read(&server);
        let elsewhere = read(&other);
        // Removed before the checks, so a failure leaves nothing behind.
        delete(&server).unwrap();
        assert_eq!(saved.unwrap().as_deref(), Some("sécond"));
        assert_eq!(elsewhere.unwrap(), None);
        assert_eq!(read(&server).unwrap(), None);
        delete(&server).unwrap();
    }
}
