//! Windows Credential Manager backend for persistent credential storage.

#![cfg(target_os = "windows")]

use std::ptr;
use uuid::Uuid;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Security::Credentials::{
    CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW, CREDENTIALW,
    CRED_ENUMERATE_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
};
use zeroize::Zeroize;

use crate::entry::PairingEntry;
use crate::error::KeychainError;
use crate::store::KeychainStore;

const TARGET_PREFIX: &str = "Renderd/Pairing/";

/// Owns a buffer that `CredReadW` or `CredEnumerateW` allocated and frees it
/// with `CredFree` when dropped, so every return path, early `?` included,
/// gives the memory back to Windows.
struct CredBuffer(*mut std::ffi::c_void);

impl Drop for CredBuffer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from CredReadW or CredEnumerateW, is
            // freed only here, and nothing borrowed from it outlives `self`.
            unsafe { CredFree(self.0) };
        }
    }
}

/// [`KeychainStore`] implementation backed by Windows Credential Manager.
#[derive(Debug, Default)]
pub struct WindowsCredentialManager;

impl WindowsCredentialManager {
    /// Creates a new [`WindowsCredentialManager`] instance.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

fn to_utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

impl KeychainStore for WindowsCredentialManager {
    fn save_pairing(&self, entry: &PairingEntry) -> Result<(), KeychainError> {
        let mut payload = serde_json::to_vec(entry).map_err(|e| {
            KeychainError::Serialization(format!("Failed to serialize pairing entry: {e}"))
        })?;

        let target_name_str = format!("{TARGET_PREFIX}{}", entry.viewer_id);
        let mut target_name_u16 = to_utf16(&target_name_str);

        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target_name_u16.as_mut_ptr()),
            CredentialBlobSize: u32::try_from(payload.len()).map_err(|_| {
                KeychainError::Serialization("Payload length exceeds u32".to_string())
            })?,
            CredentialBlob: payload.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };

        // SAFETY: CredWriteW takes a pointer to a valid CREDENTIALW structure.
        let result = unsafe {
            CredWriteW(&cred, 0).map_err(|e| {
                KeychainError::Platform(format!("CredWriteW failed for {target_name_str}: {e}"))
            })
        };
        // The JSON encoding of PairingEntry embeds the same secret pair_token
        // bytes as `cred.CredentialBlob` pointed into; wipe this heap copy too
        // once Windows has its own copy, rather than leaving it for the
        // allocator to hand out unzeroed. `cred` borrows `payload` and is not
        // used again after this point.
        payload.zeroize();
        result?;

        Ok(())
    }

    fn load_pairing(&self, peer_id: Uuid) -> Result<PairingEntry, KeychainError> {
        let target_name_str = format!("{TARGET_PREFIX}{peer_id}");
        let target_name_u16 = to_utf16(&target_name_str);
        let mut cred_ptr: *mut CREDENTIALW = ptr::null_mut();

        // SAFETY: CredReadW reads the credential for target_name into cred_ptr.
        unsafe {
            CredReadW(
                PCWSTR(target_name_u16.as_ptr()),
                CRED_TYPE_GENERIC,
                0,
                &mut cred_ptr,
            )
            .map_err(|e| KeychainError::NotFound(format!("{target_name_str} ({e})")))?;

            if cred_ptr.is_null() {
                return Err(KeychainError::NotFound(target_name_str));
            }
            let _guard = CredBuffer(cred_ptr.cast::<std::ffi::c_void>());

            let cred = &*cred_ptr;
            let slice =
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize);
            let entry: PairingEntry = serde_json::from_slice(slice)
                .map_err(|e| KeychainError::Serialization(format!("Deserialization error: {e}")))?;
            Ok(entry)
        }
    }

    fn delete_pairing(&self, peer_id: Uuid) -> Result<(), KeychainError> {
        let target_name_str = format!("{TARGET_PREFIX}{peer_id}");
        let target_name_u16 = to_utf16(&target_name_str);

        // SAFETY: CredDeleteW deletes the target credential.
        unsafe {
            CredDeleteW(PCWSTR(target_name_u16.as_ptr()), CRED_TYPE_GENERIC, 0)
                .map_err(|e| KeychainError::NotFound(format!("{target_name_str} ({e})")))?;
        }

        Ok(())
    }

    fn list_pairings(&self) -> Result<Vec<PairingEntry>, KeychainError> {
        let filter_str = format!("{TARGET_PREFIX}*");
        let filter_u16 = to_utf16(&filter_str);

        let mut count: u32 = 0;
        let mut creds_ptr: *mut *mut CREDENTIALW = ptr::null_mut();

        // SAFETY: CredEnumerateW enumerates all credentials matching filter_u16.
        unsafe {
            if CredEnumerateW(
                PCWSTR(filter_u16.as_ptr()),
                CRED_ENUMERATE_FLAGS(0),
                &mut count,
                &mut creds_ptr,
            )
            .is_err()
                || creds_ptr.is_null()
            {
                return Ok(vec![]);
            }
            let _guard = CredBuffer(creds_ptr.cast::<std::ffi::c_void>());

            let mut entries = Vec::new();
            let cred_ptrs = std::slice::from_raw_parts(creds_ptr, count as usize);
            for &c_ptr in cred_ptrs {
                if !c_ptr.is_null() {
                    let cred = &*c_ptr;
                    let slice = std::slice::from_raw_parts(
                        cred.CredentialBlob,
                        cred.CredentialBlobSize as usize,
                    );
                    if let Ok(entry) = serde_json::from_slice::<PairingEntry>(slice) {
                        entries.push(entry);
                    }
                }
            }

            Ok(entries)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes raw bytes under the pairing target for `peer_id`, the way a
    /// corrupt or older-format entry would sit in Credential Manager.
    fn write_raw(peer_id: Uuid, blob: &[u8]) {
        let mut target = to_utf16(&format!("{TARGET_PREFIX}{peer_id}"));
        let mut blob = blob.to_vec();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            CredentialBlobSize: u32::try_from(blob.len()).unwrap(),
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // SAFETY: `cred` and the buffers it points into live across the call.
        unsafe { CredWriteW(&cred, 0) }.expect("CredWriteW");
    }

    /// A corrupt entry is a serialization error, and reading it again and
    /// again does not leak the buffer `CredReadW` hands back (#143).
    #[test]
    fn test_corrupt_entry_is_an_error_on_every_read() {
        let store = WindowsCredentialManager::new();
        let peer_id = Uuid::new_v4();
        write_raw(peer_id, b"not json");

        for _ in 0..1_000 {
            let err = store.load_pairing(peer_id).unwrap_err();
            assert!(matches!(err, KeychainError::Serialization(_)), "{err:?}");
        }
        // The corrupt entry is skipped, not fatal, when listing.
        assert!(store
            .list_pairings()
            .unwrap()
            .iter()
            .all(|e| e.viewer_id != peer_id));

        store.delete_pairing(peer_id).unwrap();
    }
}
