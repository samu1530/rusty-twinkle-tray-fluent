//! Starting the app together with Windows

use std::path::PathBuf;
use std::sync::LazyLock;

use log::warn;
use registry::AutoStartRegKey;
use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{KEY_READ, KEY_SET_VALUE};

static EXE_PATH: LazyLock<PathBuf> = LazyLock::new(|| {
    std::env::current_exe()
        .and_then(dunce::canonicalize)
        .expect("Failed to get exe path")
});

// Programs seems to start in alphabetical order. So we prefix the name with an underscore.
const PROGRAM_KEY: PCWSTR = w!("_RustyTwinkleTray");

pub fn is_enabled(user: bool) -> bool {
    AutoStartRegKey::new(user, KEY_READ)
        .and_then(|reg| reg.read_path(PROGRAM_KEY))
        .map_err(|e| warn!("Failed to read registry: {e}"))
        .ok()
        .flatten()
        .map(|path| EXE_PATH.eq(&path))
        .unwrap_or(false)
}

pub fn set_enabled(user: bool, enabled: bool) -> crate::Result<()> {
    let reg = AutoStartRegKey::new(user, KEY_READ | KEY_SET_VALUE)?;
    match enabled {
        true => reg.write_path(PROGRAM_KEY, &EXE_PATH)?,
        false => reg.delete(PROGRAM_KEY)?
    }
    Ok(())
}

mod registry {
    use std::ffi::OsString;
    use std::mem::zeroed;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::slice;

    use log::warn;
    use windows::core::{w, HRESULT, PCWSTR};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
        REG_EXPAND_SZ, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE
    };

    use crate::Result;

    pub struct AutoStartRegKey {
        handle: HKEY
    }

    impl AutoStartRegKey {
        pub fn new(user: bool, permissions: REG_SAM_FLAGS) -> Result<Self> {
            let handle = unsafe {
                let mut handle = zeroed();
                RegOpenKeyExW(
                    match user {
                        true => HKEY_CURRENT_USER,
                        false => HKEY_LOCAL_MACHINE
                    },
                    w!(r#"Software\Microsoft\Windows\CurrentVersion\Run"#),
                    0,
                    permissions,
                    &mut handle
                )?;
                handle
            };
            Ok(Self { handle })
        }

        pub fn read_path(&self, key: PCWSTR) -> Result<Option<PathBuf>> {
            let mut buffer = vec![0u16; 256];
            loop {
                let mut size = buffer.len() as u32 * 2;
                let mut ty = REG_VALUE_TYPE::default();
                match unsafe { RegQueryValueExW(self.handle, key, None, Some(&mut ty), Some(buffer.as_mut_ptr() as _), Some(&mut size)) } {
                    Ok(()) => {
                        if !matches!(ty, REG_SZ | REG_EXPAND_SZ) {
                            return Err("Invalid registry item type".into());
                        }
                        let end = buffer.iter().take_while(|i| **i != 0).count();
                        let mut value = &buffer[..end];
                        // Written with quotes since paths with spaces need them
                        let quote = u16::from(b'"');
                        if value.len() >= 2 && value.first() == Some(&quote) && value.last() == Some(&quote) {
                            value = &value[1..value.len() - 1];
                        }
                        return Ok(Some(PathBuf::from(OsString::from_wide(value))));
                    }
                    Err(e) if e.code() == HRESULT::from_win32(ERROR_MORE_DATA.0) => buffer.resize(size as usize / 2, 0),
                    Err(e) if e.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => return Ok(None),
                    Err(e) => return Err(e.into())
                }
            }
        }

        pub fn delete(&self, key: PCWSTR) -> Result<()> {
            unsafe { RegDeleteValueW(self.handle, key)? };
            Ok(())
        }

        pub fn write_path(&self, key: PCWSTR, path: &Path) -> Result<()> {
            // Unquoted, Windows may take a path with spaces for another program
            let quote = u16::from(b'"');
            let path = Some(quote)
                .into_iter()
                .chain(path.as_os_str().encode_wide())
                .chain([quote, 0])
                .collect::<Vec<_>>();
            let path = unsafe { slice::from_raw_parts(path.as_ptr() as _, path.len() * 2) };
            unsafe { RegSetValueExW(self.handle, key, 0, REG_SZ, Some(path))? };
            Ok(())
        }
    }

    impl Drop for AutoStartRegKey {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.handle).unwrap_or_else(|e| warn!("Failed to close registry key: {e}"));
            }
        }
    }
}
