//! The per-user (`HKCU`) registry calls shared by autostart, notifications, the
//! installer migration, channel detection and the update helper. Callers choose
//! their access rights, messages and treatment of odd values.

#[cfg(windows)]
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

#[cfg(windows)]
const ERROR_FILE_NOT_FOUND: u32 = 2;

#[cfg(windows)]
pub(crate) fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16LE registry data up to its first NUL.
#[cfg(windows)]
pub(crate) fn text(data: &[u8]) -> String {
    let units: Vec<u16> = data
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// An open `HKCU` key, closed on drop. Errors are the raw Win32 status.
#[cfg(windows)]
pub(crate) struct Key(pub(crate) HKEY);

#[cfg(windows)]
impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

#[cfg(windows)]
impl Key {
    /// `Ok(None)` when the key does not exist.
    pub(crate) fn open(path: &str, access: u32) -> Result<Option<Key>, u32> {
        let mut key: HKEY = std::ptr::null_mut();
        match unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(path).as_ptr(), 0, access, &mut key) }
        {
            0 => Ok(Some(Key(key))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            status => Err(status),
        }
    }

    /// Opens a non-volatile key, creating it when absent.
    pub(crate) fn create(path: &str, access: u32) -> Result<Key, u32> {
        let mut key: HKEY = std::ptr::null_mut();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(path).as_ptr(),
                0,
                std::ptr::null(),
                0, // REG_OPTION_NON_VOLATILE
                access,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            )
        };
        if status == 0 {
            Ok(Key(key))
        } else {
            Err(status)
        }
    }

    /// Type and byte size of a value; `Ok(None)` when it does not exist.
    pub(crate) fn probe(&self, name: &str) -> Result<Option<(u32, u32)>, u32> {
        let (mut kind, mut size) = (0, 0);
        match unsafe {
            RegQueryValueExW(
                self.0,
                wide(name).as_ptr(),
                std::ptr::null(),
                &mut kind,
                std::ptr::null_mut(),
                &mut size,
            )
        } {
            0 => Ok(Some((kind, size))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            status => Err(status),
        }
    }

    /// Exact type and bytes, at most `size` as reported by [`Key::probe`].
    pub(crate) fn read(&self, name: &str, mut size: u32) -> Result<(u32, Vec<u8>), u32> {
        let mut kind = 0;
        let mut data = vec![0u8; size as usize];
        let status = unsafe {
            RegQueryValueExW(
                self.0,
                wide(name).as_ptr(),
                std::ptr::null(),
                &mut kind,
                data.as_mut_ptr(),
                &mut size,
            )
        };
        if status != 0 {
            return Err(status);
        }
        data.truncate(size as usize);
        Ok((kind, data))
    }

    pub(crate) fn set(&self, name: &str, kind: u32, data: &[u8]) -> Result<(), u32> {
        let status = unsafe {
            RegSetValueExW(
                self.0,
                wide(name).as_ptr(),
                0,
                kind,
                data.as_ptr(),
                data.len() as u32,
            )
        };
        if status == 0 { Ok(()) } else { Err(status) }
    }

    /// Deleting an absent value is already the requested state.
    pub(crate) fn delete_value(&self, name: &str) -> Result<(), u32> {
        match unsafe { RegDeleteValueW(self.0, wide(name).as_ptr()) } {
            0 | ERROR_FILE_NOT_FOUND => Ok(()),
            status => Err(status),
        }
    }
}

#[cfg(windows)]
pub(crate) fn set_string(key: &str, name: &str, value: &str) -> Result<(), String> {
    let handle = Key::create(key, KEY_SET_VALUE)
        .map_err(|status| format!("RegCreateKeyExW({key}) failed: {status}"))?;
    let data: Vec<u8> = wide(value)
        .iter()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    handle
        .set(name, REG_SZ, &data)
        .map_err(|status| format!("RegSetValueExW({name}) failed: {status}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RegistryProbe {
    Missing,
    Read,
}

pub(crate) fn classify_registry_probe(
    name: &str,
    result: u32,
    kind: u32,
    bytes: u32,
    reg_sz: u32,
    treat_malformed_as_missing: bool,
) -> Result<RegistryProbe, String> {
    if result == 2 {
        return Ok(RegistryProbe::Missing);
    }
    if result != 0 {
        return Err(format!("could not read registry value {name} ({result})"));
    }
    if kind != reg_sz || bytes < 2 || bytes % 2 != 0 {
        return if treat_malformed_as_missing {
            Ok(RegistryProbe::Missing)
        } else {
            Err(format!("invalid registry value {name} ({result})"))
        };
    }
    Ok(RegistryProbe::Read)
}

#[cfg(windows)]
pub(crate) fn query_string(
    key: &Key,
    name: &str,
    treat_malformed_as_missing: bool,
) -> Result<Option<String>, String> {
    let unreadable = |status: u32| format!("could not read registry value {name} ({status})");
    let (status, kind, bytes) = match key.probe(name) {
        Ok(Some((kind, bytes))) => (0, kind, bytes),
        Ok(None) => (ERROR_FILE_NOT_FOUND, 0, 0),
        Err(status) => (status, 0, 0),
    };
    let probe = classify_registry_probe(
        name,
        status,
        kind,
        bytes,
        REG_SZ,
        treat_malformed_as_missing,
    )?;
    if probe == RegistryProbe::Missing {
        return Ok(None);
    }
    match key.read(name, bytes).map_err(unreadable)? {
        (REG_SZ, data) => Ok(Some(text(&data))),
        _ => Err(unreadable(0)),
    }
}

/// Uses only a per-process key under `Software\Valenticus`, removed afterwards.
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Registry::{KEY_QUERY_VALUE, REG_DWORD, RegDeleteKeyW};

    #[test]
    fn missing_malformed_and_string_values_stay_distinct() {
        let path = format!(r"Software\Valenticus\AUMTest-Reg-{}", std::process::id());
        assert!(matches!(Key::open(&path, KEY_QUERY_VALUE), Ok(None)));

        set_string(&path, "text", "Ліміт").unwrap();
        let key = Key::create(&path, KEY_QUERY_VALUE | KEY_SET_VALUE).unwrap();
        assert_eq!(key.probe("text"), Ok(Some((REG_SZ, 12))));
        assert_eq!(query_string(&key, "text", false), Ok(Some("Ліміт".into())));
        assert_eq!(query_string(&key, "absent", false), Ok(None));

        key.set("number", REG_DWORD, &7u32.to_le_bytes()).unwrap();
        assert_eq!(query_string(&key, "number", true), Ok(None));
        assert!(query_string(&key, "number", false).is_err());

        // A handle without the right reports a failure, never "missing".
        let read_only = Key::open(&path, KEY_QUERY_VALUE).unwrap().unwrap();
        assert_eq!(read_only.delete_value("text"), Err(5));

        assert_eq!(key.delete_value("text"), Ok(()));
        assert_eq!(key.delete_value("text"), Ok(()));
        assert_eq!(key.probe("text"), Ok(None));

        drop((key, read_only));
        unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, wide(&path).as_ptr()) };
    }
}
