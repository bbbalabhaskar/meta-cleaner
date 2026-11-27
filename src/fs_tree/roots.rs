use std::path::PathBuf;

/// A root filesystem entry shown at the top level of the tree explorer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootEntry {
    pub path: PathBuf,
    pub label: String,
}

/// Returns the platform-appropriate startup root entries:
/// - Windows: enumerates all logical drives (`C:\`, `D:\`, ...) with volume labels when available.
/// - Linux/macOS: starts rooted at `~` (`$HOME`), falling back to `/` if `$HOME` is unavailable.
pub fn default_startup_roots() -> Vec<RootEntry> {
    #[cfg(windows)]
    {
        let drives = enumerate_windows_drives();
        if !drives.is_empty() {
            return drives;
        }
        vec![RootEntry {
            path: PathBuf::from("C:\\"),
            label: "C:\\".to_string(),
        }]
    }

    #[cfg(not(windows))]
    {
        if let Some(home) = dirs::home_dir() {
            let label = format!("~ ({})", home.display());
            vec![RootEntry { path: home, label }]
        } else {
            vec![RootEntry {
                path: PathBuf::from("/"),
                label: "/".to_string(),
            }]
        }
    }
}

/// Returns the alternate system root (`/` on Unix, logical drives on Windows).
pub fn system_root_entries() -> Vec<RootEntry> {
    #[cfg(windows)]
    {
        default_startup_roots()
    }

    #[cfg(not(windows))]
    {
        vec![RootEntry {
            path: PathBuf::from("/"),
            label: "/".to_string(),
        }]
    }
}

/// Returns the user's home directory root entry if available.
pub fn home_root_entry() -> Option<RootEntry> {
    dirs::home_dir().map(|home| RootEntry {
        label: format!("~ ({})", home.display()),
        path: home,
    })
}

#[cfg(windows)]
fn enumerate_windows_drives() -> Vec<RootEntry> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetLogicalDriveStringsW, GetVolumeInformationW,
    };

    let mut drives = Vec::new();
    // First query required buffer length
    let needed = unsafe { GetLogicalDriveStringsW(0, std::ptr::null_mut()) };
    if needed == 0 {
        return drives;
    }

    let mut buf = vec![0u16; needed as usize + 1];
    let written = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) };
    if written == 0 {
        return drives;
    }

    for slice in buf[..written as usize].split(|&c| c == 0) {
        if slice.is_empty() {
            continue;
        }
        let drive_str = OsString::from_wide(slice).to_string_lossy().to_string();
        let path = PathBuf::from(&drive_str);

        let mut wide_root: Vec<u16> = slice.to_vec();
        wide_root.push(0);

        let mut vol_name = [0u16; 261];
        let ok = unsafe {
            GetVolumeInformationW(
                wide_root.as_ptr(),
                vol_name.as_mut_ptr(),
                vol_name.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };

        let label = if ok != 0 {
            let end = vol_name.iter().position(|&c| c == 0).unwrap_or(0);
            let vol = OsString::from_wide(&vol_name[..end])
                .to_string_lossy()
                .trim()
                .to_string();
            if vol.is_empty() {
                drive_str.clone()
            } else {
                format!("{drive_str} ({vol})")
            }
        } else {
            drive_str.clone()
        };

        drives.push(RootEntry { path, label });
    }

    drives
}
