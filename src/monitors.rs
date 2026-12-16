use std::fmt::{Debug, Formatter};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{BOOL, HANDLE};
use windows::Win32::Graphics::Gdi::HMONITOR;

use crate::monitors::gdi::find_all_gdi_monitors;
use crate::monitors::paths::{find_all_paths, get_gdi_name, get_name_and_path};
use crate::utils::error::{Result, WinOptionExt};
use crate::utils::string::WStr;
use crate::win_assert;

#[derive(Clone, Eq, PartialEq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct MonitorPath(Arc<Path>);

impl MonitorPath {
    pub fn as_str(&self) -> &str {
        self.0.to_str().expect("MonitorPath is not valid UTF-8")
    }
}

impl Debug for MonitorPath {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        Debug::fmt(&self.0, f)
    }
}

impl<const N: usize> From<WStr<N>> for MonitorPath {
    fn from(value: WStr<N>) -> Self {
        Self(Arc::from(PathBuf::from(value)))
    }
}

impl From<&str> for MonitorPath {
    fn from(value: &str) -> Self {
        Self(Arc::from(PathBuf::from(value)))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    name: String,
    path: MonitorPath,
    hmonitor: HMONITOR,
    /// Which of the displays behind `hmonitor` this is. Mirrored displays share one.
    index: usize
}

impl Monitor {
    pub fn find_all() -> Result<Vec<Monitor>> {
        let screens = find_all_gdi_monitors()?;
        let mut found: Vec<Monitor> = Vec::new();

        for display in find_all_paths()? {
            let monitor = get_name_and_path(&display).and_then(|(name, path)| {
                let gdi = get_gdi_name(&display)?;
                let hmonitor = screens.iter().find(|(n, _)| n == &gdi).some()?.1;
                let index = found.iter().filter(|m| m.hmonitor == hmonitor).count();
                Ok(Monitor { name, path, hmonitor, index })
            });
            match monitor {
                Ok(monitor) if !monitor.path.0.as_os_str().is_empty() => found.push(monitor),
                Ok(_) => {}
                Err(err) => log::debug!("Skipping a display: {err}")
            }
        }

        Ok(found)
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn path(&self) -> &MonitorPath {
        &self.path
    }

    pub fn open(&self) -> Result<MonitorConnection> {
        MonitorConnection::open(self.hmonitor, self.index)
    }
}

pub struct MonitorConnection {
    handle: HANDLE
}

impl MonitorConnection {
    fn open(monitor: HMONITOR, index: usize) -> Result<Self> {
        let mut count = 0;
        unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count)? };
        win_assert!(count > 0);
        let mut physical = vec![PHYSICAL_MONITOR::default(); count as usize];
        unsafe { GetPhysicalMonitorsFromHMONITOR(monitor, &mut physical)? };

        let chosen = Self {
            handle: physical.swap_remove(index.min(physical.len() - 1)).hPhysicalMonitor
        };
        // Dropping closes the ones that aren't needed
        for other in physical {
            drop(Self { handle: other.hPhysicalMonitor });
        }
        Ok(chosen)
    }

    pub fn get_brightness(&self) -> Result<(u32, RangeInclusive<u32>)> {
        let mut min = 0;
        let mut cur = 0;
        let mut max = 0;
        unsafe { BOOL(GetMonitorBrightness(self.handle, &mut min, &mut cur, &mut max)).ok()? };
        Ok((cur, min..=max))
    }

    pub fn set_brightness(&self, new: u32) -> Result<()> {
        unsafe { BOOL(SetMonitorBrightness(self.handle, new)).ok()? };
        Ok(())
    }

    /// Reads a DDC/CI (VCP) feature and returns `(current, maximum)`.
    pub fn get_vcp(&self, code: u8) -> Result<(u32, u32)> {
        let mut current = 0;
        let mut max = 0;
        unsafe { BOOL(GetVCPFeatureAndVCPFeatureReply(self.handle, code, None, &mut current, Some(&mut max))).ok()? };
        Ok((current, max))
    }

    pub fn set_vcp(&self, code: u8, value: u32) -> Result<()> {
        unsafe { BOOL(SetVCPFeature(self.handle, code, value)).ok()? };
        Ok(())
    }

    pub fn save_settings(&self) -> Result<()> {
        unsafe { BOOL(SaveCurrentMonitorSettings(self.handle)).ok()? };
        Ok(())
    }
}

impl Drop for MonitorConnection {
    fn drop(&mut self) {
        unsafe { DestroyPhysicalMonitor(self.handle).unwrap_or_else(|err| log::warn!("Failed to release physical monitor: {err}")) }
    }
}

type GdiName = WStr<32>;
mod paths {
    use std::mem::size_of;

    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS
    };
    use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, WIN32_ERROR};

    use super::{GdiName, MonitorPath, WStr};
    use crate::utils::error::Result;

    pub fn find_all_paths() -> Result<Vec<DISPLAYCONFIG_PATH_INFO>> {
        // The displays can change between asking for the size and reading
        for _ in 0..3 {
            let mut path_count = 0;
            let mut mode_count = 0;
            unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)? };

            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];

            let result = unsafe {
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut path_count,
                    paths.as_mut_ptr(),
                    &mut mode_count,
                    modes.as_mut_ptr(),
                    None
                )
            };
            match result {
                Ok(()) => {
                    paths.truncate(path_count as usize);
                    return Ok(paths);
                }
                Err(err) if err.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() => continue,
                Err(err) => return Err(err.into())
            }
        }
        Err("The display configuration keeps changing".into())
    }

    pub(super) fn get_gdi_name(path: &DISPLAYCONFIG_PATH_INFO) -> Result<GdiName> {
        let mut source_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id
            },
            ..Default::default()
        };

        unsafe { WIN32_ERROR(DisplayConfigGetDeviceInfo(&mut source_name.header) as u32).ok()? };

        Ok(source_name.viewGdiDeviceName.into())
    }

    pub(super) fn get_name_and_path(path: &DISPLAYCONFIG_PATH_INFO) -> Result<(String, MonitorPath)> {
        let mut target_name = DISPLAYCONFIG_TARGET_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id
            },
            ..Default::default()
        };

        unsafe { WIN32_ERROR(DisplayConfigGetDeviceInfo(&mut target_name.header) as u32).ok()? };

        let path = WStr::from(target_name.monitorDevicePath).into();
        let name = WStr::from(target_name.monitorFriendlyDeviceName).to_string_lossy();
        Ok((name, path))
    }
}

mod gdi {
    use std::mem::size_of;

    use windows::Win32::Foundation::{BOOL, LPARAM, RECT, TRUE};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW};

    use super::GdiName;
    use crate::utils::error::Result;

    fn find_all_hmonitors() -> Result<Vec<HMONITOR>> {
        unsafe extern "system" fn enum_func(hm: HMONITOR, _: HDC, _: *mut RECT, result: LPARAM) -> BOOL {
            let result = &mut *(result.0 as *mut Vec<HMONITOR>);
            result.push(hm);
            TRUE
        }

        let mut result: Vec<HMONITOR> = Vec::new();
        unsafe { EnumDisplayMonitors(None, None, Some(enum_func), LPARAM(&mut result as *mut Vec<HMONITOR> as _)).ok()? };
        Ok(result)
    }

    fn get_gdi_name(hm: HMONITOR) -> Result<GdiName> {
        let mut mi = MONITORINFOEXW {
            monitorInfo: MONITORINFO {
                cbSize: size_of::<MONITORINFOEXW>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe { GetMonitorInfoW(hm, &mut mi as *mut _ as _).ok()? };
        Ok(mi.szDevice.into())
    }

    pub(super) fn find_all_gdi_monitors() -> Result<Vec<(GdiName, HMONITOR)>> {
        find_all_hmonitors()?
            .into_iter()
            .map(|hm| get_gdi_name(hm).map(|name| (name, hm)))
            .collect()
    }
}
