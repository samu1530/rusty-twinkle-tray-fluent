//! Where the settings file lives and how it is read and written

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Write};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use log::{info, warn};
use windows::core::imp::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_RoamingAppData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

use crate::config::Config;
use crate::Result;

fn path() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        unsafe { SHGetKnownFolderPath(&FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, None) }
            .map(|ptr| unsafe {
                let folder = OsString::from_wide(ptr.as_wide());
                CoTaskMemFree(ptr.as_ptr() as _);
                folder
            })
            .map(PathBuf::from)
            .unwrap_or_else(|err| {
                warn!("Failed to retrieve AppData location: {}", err);
                info!("Falling back to current directory...");
                PathBuf::from(".")
            })
            .join("rusty-twinkle-tray.ini")
    })
}

/// The log file, next to the settings
pub fn log_path() -> PathBuf {
    path().with_extension("log")
}

impl Config {
    pub fn restore() -> Result<Config> {
        let mut config = Self::default();
        if path().exists() {
            let problems = config.load_from(BufReader::new(File::open(path())?))?;
            if problems > 0 {
                // The next save drops what couldn't be read, so keep the original
                let backup = path().with_extension("ini.bak");
                fs::copy(path(), &backup)
                    .map(|_| warn!("{problems} unreadable lines, the old settings are in {}", backup.display()))
                    .unwrap_or_else(|err| warn!("Failed to back up the settings: {err}"));
            }
            config.dirty = problems > 0;
        }
        Ok(config)
    }

    pub fn save_if_dirty(&mut self) -> Result<()> {
        if self.dirty {
            // Writing to a second file first means a crash can't leave half a file behind
            let temporary = path().with_extension("ini.tmp");
            let mut file = BufWriter::new(File::create(&temporary)?);
            self.write_to(&mut file)?;
            file.flush()?;
            file.get_ref().sync_all()?;
            drop(file);
            fs::rename(&temporary, path())?;
            self.dirty = false;
        }
        Ok(())
    }
}
