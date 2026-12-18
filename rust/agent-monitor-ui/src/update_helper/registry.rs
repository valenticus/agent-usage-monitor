//! Typed export and import of the registry values an Inno upgrade touches.
//!
//! Only `HKEY_CURRENT_USER` is used (the installer is per-user). A key is
//! exported **with the type of every value** (`REG_SZ`, `REG_EXPAND_SZ`,
//! `REG_DWORD`, `REG_QWORD`, `REG_BINARY`, `REG_MULTI_SZ`); any other type or a
//! key that has sub keys fails closed instead of being flattened to text.
//! Restoring writes every recorded value, removes the values that were not in
//! the snapshot and deletes the key itself when it did not exist before.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegError {
    /// A value type or key shape that the snapshot cannot reproduce exactly.
    Unsupported,
    Os(u32),
}

impl std::fmt::Display for RegError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RegError::Unsupported => f.write_str("registry value or key shape is not supported"),
            RegError::Os(code) => write!(f, "registry error {code}"),
        }
    }
}

impl std::error::Error for RegError {}

pub const REG_SZ: u32 = 1;
pub const REG_EXPAND_SZ: u32 = 2;
pub const REG_BINARY: u32 = 3;
pub const REG_DWORD: u32 = 4;
pub const REG_MULTI_SZ: u32 = 7;
pub const REG_QWORD: u32 = 11;

fn supported(kind: u32) -> bool {
    matches!(
        kind,
        REG_SZ | REG_EXPAND_SZ | REG_BINARY | REG_DWORD | REG_MULTI_SZ | REG_QWORD
    )
}

/// One value: its type and its raw bytes, exactly as the system stores them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegValue {
    pub kind: u32,
    pub data_hex: String,
}

impl RegValue {
    pub fn new(kind: u32, data: &[u8]) -> Self {
        RegValue {
            kind,
            data_hex: data.iter().map(|byte| format!("{byte:02x}")).collect(),
        }
    }

    pub fn data(&self) -> Option<Vec<u8>> {
        if self.data_hex.len() % 2 != 0 {
            return None;
        }
        (0..self.data_hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&self.data_hex[index..index + 2], 16).ok())
            .collect()
    }

    /// A string value as text (for diagnostics and the version check).
    pub fn as_text(&self) -> Option<String> {
        if self.kind != REG_SZ && self.kind != REG_EXPAND_SZ {
            return None;
        }
        let data = self.data()?;
        let wide: Vec<u16> = data
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        Some(
            String::from_utf16_lossy(&wide)
                .trim_end_matches('\0')
                .to_string(),
        )
    }
}

/// All values of one key (it has no sub keys).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeySnapshot {
    pub values: BTreeMap<String, RegValue>,
}

/// The registry as the transaction sees it (real or in memory for tests).
pub trait Registry {
    /// `Ok(None)` when the key does not exist.
    fn export_key(&self, key: &str) -> Result<Option<KeySnapshot>, RegError>;
    /// Makes the key equal to `snapshot`: `None` deletes it.
    fn restore_key(&mut self, key: &str, snapshot: Option<&KeySnapshot>) -> Result<(), RegError>;
    fn read_value(&self, key: &str, name: &str) -> Result<Option<RegValue>, RegError>;
    fn set_value(&mut self, key: &str, name: &str, value: &RegValue) -> Result<(), RegError>;
    fn delete_value(&mut self, key: &str, name: &str) -> Result<(), RegError>;
}

/// In-memory registry used by the tests (and as a model of the semantics).
#[cfg(test)]
#[derive(Debug, Default, Clone)]
pub struct MemoryRegistry {
    pub keys: BTreeMap<String, KeySnapshot>,
}

#[cfg(test)]
impl Registry for MemoryRegistry {
    fn export_key(&self, key: &str) -> Result<Option<KeySnapshot>, RegError> {
        Ok(self.keys.get(key).cloned())
    }

    fn restore_key(&mut self, key: &str, snapshot: Option<&KeySnapshot>) -> Result<(), RegError> {
        match snapshot {
            Some(snapshot) => {
                self.keys.insert(key.to_string(), snapshot.clone());
            }
            None => {
                self.keys.remove(key);
            }
        }
        Ok(())
    }

    fn read_value(&self, key: &str, name: &str) -> Result<Option<RegValue>, RegError> {
        Ok(self.keys.get(key).and_then(|k| k.values.get(name)).cloned())
    }

    fn set_value(&mut self, key: &str, name: &str, value: &RegValue) -> Result<(), RegError> {
        self.keys
            .entry(key.to_string())
            .or_default()
            .values
            .insert(name.to_string(), value.clone());
        Ok(())
    }

    fn delete_value(&mut self, key: &str, name: &str) -> Result<(), RegError> {
        if let Some(entry) = self.keys.get_mut(key) {
            entry.values.remove(name);
        }
        Ok(())
    }
}

/// The real `HKEY_CURRENT_USER` hive. Key paths are relative to it.
#[derive(Debug, Default, Clone, Copy)]
pub struct CurrentUserRegistry;

mod sys {
    pub use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, RegCloseKey, RegCreateKeyExW, RegDeleteKeyW,
        RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW,
        RegSetValueExW,
    };
}

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Open(sys::HKEY);

impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            sys::RegCloseKey(self.0);
        }
    }
}

fn open(key: &str, access: u32) -> Result<Option<Open>, RegError> {
    let mut handle: sys::HKEY = std::ptr::null_mut();
    let code = unsafe {
        sys::RegOpenKeyExW(
            sys::HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            0,
            access,
            &mut handle,
        )
    };
    match code {
        ERROR_SUCCESS => Ok(Some(Open(handle))),
        ERROR_FILE_NOT_FOUND => Ok(None),
        other => Err(RegError::Os(other)),
    }
}

fn create(key: &str) -> Result<Open, RegError> {
    let mut handle: sys::HKEY = std::ptr::null_mut();
    let code = unsafe {
        sys::RegCreateKeyExW(
            sys::HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            0,
            std::ptr::null(),
            0,
            sys::KEY_READ | sys::KEY_WRITE,
            std::ptr::null(),
            &mut handle,
            std::ptr::null_mut(),
        )
    };
    if code == ERROR_SUCCESS {
        Ok(Open(handle))
    } else {
        Err(RegError::Os(code))
    }
}

fn enumerate(key: &Open) -> Result<KeySnapshot, RegError> {
    let mut sub_keys = 0u32;
    let mut values = 0u32;
    let mut max_name = 0u32;
    let mut max_data = 0u32;
    let code = unsafe {
        sys::RegQueryInfoKeyW(
            key.0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            &mut sub_keys,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut values,
            &mut max_name,
            &mut max_data,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if code != ERROR_SUCCESS {
        return Err(RegError::Os(code));
    }
    if sub_keys != 0 {
        return Err(RegError::Unsupported);
    }
    let mut snapshot = KeySnapshot::default();
    for index in 0..values {
        let mut name = vec![0u16; max_name as usize + 2];
        let mut name_len = name.len() as u32;
        let mut data = vec![0u8; max_data as usize + 2];
        let mut data_len = data.len() as u32;
        let mut kind = 0u32;
        let code = unsafe {
            sys::RegEnumValueW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut name_len,
                std::ptr::null(),
                &mut kind,
                data.as_mut_ptr(),
                &mut data_len,
            )
        };
        if code != ERROR_SUCCESS {
            return Err(RegError::Os(code));
        }
        if !supported(kind) {
            return Err(RegError::Unsupported);
        }
        let name = String::from_utf16_lossy(&name[..name_len as usize]);
        snapshot
            .values
            .insert(name, RegValue::new(kind, &data[..data_len as usize]));
    }
    Ok(snapshot)
}

fn write_value(key: &Open, name: &str, value: &RegValue) -> Result<(), RegError> {
    let data = value.data().ok_or(RegError::Unsupported)?;
    if !supported(value.kind) {
        return Err(RegError::Unsupported);
    }
    let code = unsafe {
        sys::RegSetValueExW(
            key.0,
            wide(name).as_ptr(),
            0,
            value.kind,
            data.as_ptr(),
            data.len() as u32,
        )
    };
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(RegError::Os(code))
    }
}

fn delete_value_in(key: &Open, name: &str) -> Result<(), RegError> {
    let code = unsafe { sys::RegDeleteValueW(key.0, wide(name).as_ptr()) };
    match code {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        other => Err(RegError::Os(other)),
    }
}

impl Registry for CurrentUserRegistry {
    fn export_key(&self, key: &str) -> Result<Option<KeySnapshot>, RegError> {
        match open(key, sys::KEY_READ)? {
            Some(handle) => enumerate(&handle).map(Some),
            None => Ok(None),
        }
    }

    fn restore_key(&mut self, key: &str, snapshot: Option<&KeySnapshot>) -> Result<(), RegError> {
        match snapshot {
            None => {
                // Refuse to delete a key that gained sub keys: not ours.
                if let Some(existing) = open(key, sys::KEY_READ)? {
                    enumerate(&existing)?;
                    drop(existing);
                    let code =
                        unsafe { sys::RegDeleteKeyW(sys::HKEY_CURRENT_USER, wide(key).as_ptr()) };
                    if code != ERROR_SUCCESS && code != ERROR_FILE_NOT_FOUND {
                        return Err(RegError::Os(code));
                    }
                }
                Ok(())
            }
            Some(snapshot) => {
                let handle = create(key)?;
                let current = enumerate(&handle)?;
                for name in current.values.keys() {
                    if !snapshot.values.contains_key(name) {
                        delete_value_in(&handle, name)?;
                    }
                }
                for (name, value) in &snapshot.values {
                    if current.values.get(name) != Some(value) {
                        write_value(&handle, name, value)?;
                    }
                }
                Ok(())
            }
        }
    }

    fn read_value(&self, key: &str, name: &str) -> Result<Option<RegValue>, RegError> {
        let Some(handle) = open(key, sys::KEY_READ)? else {
            return Ok(None);
        };
        let mut kind = 0u32;
        let mut length = 0u32;
        let code = unsafe {
            sys::RegQueryValueExW(
                handle.0,
                wide(name).as_ptr(),
                std::ptr::null(),
                &mut kind,
                std::ptr::null_mut(),
                &mut length,
            )
        };
        match code {
            ERROR_SUCCESS => {}
            ERROR_FILE_NOT_FOUND => return Ok(None),
            other => return Err(RegError::Os(other)),
        }
        if !supported(kind) {
            return Err(RegError::Unsupported);
        }
        let mut data = vec![0u8; length as usize + 2];
        let mut length = data.len() as u32;
        let code = unsafe {
            sys::RegQueryValueExW(
                handle.0,
                wide(name).as_ptr(),
                std::ptr::null(),
                &mut kind,
                data.as_mut_ptr(),
                &mut length,
            )
        };
        if code != ERROR_SUCCESS {
            return Err(RegError::Os(code));
        }
        Ok(Some(RegValue::new(kind, &data[..length as usize])))
    }

    fn set_value(&mut self, key: &str, name: &str, value: &RegValue) -> Result<(), RegError> {
        let handle = create(key)?;
        write_value(&handle, name, value)
    }

    fn delete_value(&mut self, key: &str, name: &str) -> Result<(), RegError> {
        match open(key, sys::KEY_WRITE)? {
            Some(handle) => delete_value_in(&handle, name),
            None => Ok(()),
        }
    }
}

/// A `REG_SZ` value (UTF-16, NUL terminated) for tests and fixtures.
#[cfg(test)]
pub fn sz(text: &str) -> RegValue {
    let mut bytes = Vec::new();
    for unit in text.encode_utf16().chain(std::iter::once(0)) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    RegValue::new(REG_SZ, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key(name: &str) -> String {
        format!(
            "Software\\Valenticus\\AUMUpdateTest-{}-{name}",
            std::process::id()
        )
    }

    #[test]
    fn the_real_registry_round_trips_every_supported_type_and_deletes_extras() {
        let key = test_key("roundtrip");
        let mut registry = CurrentUserRegistry;
        registry.restore_key(&key, None).unwrap();
        assert_eq!(registry.export_key(&key).unwrap(), None);

        let mut original = KeySnapshot::default();
        original
            .values
            .insert("text".into(), sz("hello \u{43f}\u{440}\u{438}"));
        original.values.insert(
            "expand".into(),
            RegValue::new(REG_EXPAND_SZ, &[0x25, 0, 0x41, 0, 0x25, 0, 0, 0]),
        );
        original.values.insert(
            "dword".into(),
            RegValue::new(REG_DWORD, &7u32.to_le_bytes()),
        );
        original.values.insert(
            "qword".into(),
            RegValue::new(REG_QWORD, &9u64.to_le_bytes()),
        );
        original
            .values
            .insert("bin".into(), RegValue::new(REG_BINARY, &[0, 1, 2, 255]));
        original.values.insert(
            "multi".into(),
            RegValue::new(REG_MULTI_SZ, &[0x61, 0, 0, 0, 0x62, 0, 0, 0, 0, 0]),
        );
        original.values.insert(String::new(), sz("default"));
        registry.restore_key(&key, Some(&original)).unwrap();
        assert_eq!(registry.export_key(&key).unwrap().unwrap(), original);

        // Changes made afterwards (an upgrade) are undone exactly.
        registry.set_value(&key, "text", &sz("changed")).unwrap();
        registry.set_value(&key, "extra", &sz("new")).unwrap();
        registry.delete_value(&key, "dword").unwrap();
        registry.restore_key(&key, Some(&original)).unwrap();
        assert_eq!(registry.export_key(&key).unwrap().unwrap(), original);

        // A key that did not exist is deleted again.
        registry.restore_key(&key, None).unwrap();
        assert_eq!(registry.export_key(&key).unwrap(), None);
    }

    #[test]
    fn a_key_with_sub_keys_is_not_exported_or_deleted() {
        let key = test_key("subkeys");
        let mut registry = CurrentUserRegistry;
        let mut snapshot = KeySnapshot::default();
        snapshot.values.insert("v".into(), sz("x"));
        registry.restore_key(&key, Some(&snapshot)).unwrap();
        let child = format!("{key}\\child");
        registry
            .restore_key(&child, Some(&KeySnapshot::default()))
            .unwrap();
        assert_eq!(registry.export_key(&key), Err(RegError::Unsupported));
        assert_eq!(registry.restore_key(&key, None), Err(RegError::Unsupported));
        registry.restore_key(&child, None).unwrap();
        registry.restore_key(&key, None).unwrap();
    }

    #[test]
    fn values_are_read_with_their_type_and_text() {
        let key = test_key("read");
        let mut registry = CurrentUserRegistry;
        registry
            .set_value(&key, "DisplayVersion", &sz("0.5.1"))
            .unwrap();
        let value = registry
            .read_value(&key, "DisplayVersion")
            .unwrap()
            .unwrap();
        assert_eq!(value.kind, REG_SZ);
        assert_eq!(value.as_text().as_deref(), Some("0.5.1"));
        assert_eq!(registry.read_value(&key, "missing").unwrap(), None);
        registry.restore_key(&key, None).unwrap();
    }
}
