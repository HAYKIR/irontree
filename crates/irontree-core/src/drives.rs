use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DriveInfo {
    pub root: PathBuf,
    pub label: String,
    pub filesystem: String,
    pub drive_type: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
    pub supports_raw_mft: bool,
}

impl DriveInfo {
    pub fn used_fraction(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.used_bytes as f64 / self.total_bytes as f64) as f32
        }
    }

    pub fn display_name(&self) -> String {
        let root_str = self.root.to_string_lossy();
        if self.label.is_empty() {
            format!("{} [{}]", root_str, self.filesystem)
        } else {
            format!("{} {} [{}]", root_str, self.label, self.filesystem)
        }
    }
}

/// Checks whether the current process has Administrator / root privileges.
pub fn is_elevated() -> bool {
    #[cfg(windows)]
    {
        win_impl::is_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Attempts to relaunch the current executable with Administrator privileges (Windows UAC),
/// optionally passing a target path to auto-scan immediately upon elevation.
pub fn relaunch_as_admin() -> Result<(), String> {
    relaunch_as_admin_with_path(None)
}

pub fn relaunch_as_admin_with_path(target_path: Option<&Path>) -> Result<(), String> {
    #[cfg(windows)]
    {
        win_impl::relaunch_as_admin_with_path(target_path)
    }
    #[cfg(not(windows))]
    {
        let _ = target_path;
        Err("Privilege elevation relaunch is only supported on Windows.".to_string())
    }
}

/// Lists all mounted logical drives / mount points with capacity and filesystem info.
pub fn list_drives() -> Vec<DriveInfo> {
    #[cfg(windows)]
    {
        win_impl::list_drives()
    }
    #[cfg(not(windows))]
    {
        unix_impl::list_drives()
    }
}

/// Returns `(total_bytes, free_bytes)` for the volume containing `path`.
pub fn volume_space(path: &Path) -> (u64, u64) {
    #[cfg(windows)]
    {
        win_impl::volume_space(path)
    }
    #[cfg(not(windows))]
    {
        unix_impl::statvfs_space(path)
    }
}

/// Returns the cluster size (bytes per allocation unit) for the volume containing `path`.
pub fn volume_cluster_size(path: &Path) -> u64 {
    #[cfg(windows)]
    {
        win_impl::volume_cluster_size(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        4096
    }
}

/// Checks if `path` resides on a local NTFS volume, returning its uppercase drive letter.
pub fn ntfs_drive_letter_for_path(path: &Path) -> Option<char> {
    #[cfg(windows)]
    {
        win_impl::ntfs_drive_letter_for_path(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// Checks if `path` is the root of a local NTFS volume (e.g. `C:\`), returning the drive letter.
pub fn ntfs_drive_letter_if_root(path: &Path) -> Option<char> {
    #[cfg(windows)]
    {
        win_impl::ntfs_drive_letter_if_root(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

#[cfg(windows)]
mod win_impl {
    use super::DriveInfo;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDiskFreeSpaceW, GetDriveTypeW, GetLogicalDriveStringsW,
        GetVolumeInformationW,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn to_wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn from_wide_z(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    pub fn is_elevated() -> bool {
        // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle; `token` is closed before
        // returning whenever `OpenProcessToken` succeeds, and `elevation`/`ret_len` are valid out-pointers.
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut ret_len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                &mut elevation as *mut _ as *mut _,
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            );
            CloseHandle(token);
            ok != 0 && elevation.TokenIsElevated != 0
        }
    }

    pub fn relaunch_as_admin_with_path(target_path: Option<&Path>) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let verb = to_wide(OsStr::new("runas"));
        let file = to_wide(exe.as_os_str());
        let joined = if let Some(p) = target_path {
            let s = p.to_string_lossy();
            format!("\"{}\"", s.trim_end_matches('\\'))
        } else {
            let args_str: Vec<String> = std::env::args().skip(1).collect();
            args_str.join(" ")
        };
        let params = to_wide(OsStr::new(&joined));

        // SAFETY: `verb`, `file`, and `params` are valid NUL-terminated UTF-16 buffers that
        // outlive the synchronous `ShellExecuteW` call; null HWND/directory are allowed by Win32.
        let res = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                if joined.is_empty() {
                    std::ptr::null()
                } else {
                    params.as_ptr()
                },
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if (res as isize) > 32 {
            Ok(())
        } else {
            Err("UAC elevation was cancelled or failed.".to_string())
        }
    }

    pub fn volume_space(path: &Path) -> (u64, u64) {
        let wide = to_wide(path.as_os_str());
        let mut free_avail = 0u64;
        let mut total = 0u64;
        let mut total_free = 0u64;
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 path and all three out-pointers are valid `u64`s.
        let ok = unsafe {
            GetDiskFreeSpaceExW(wide.as_ptr(), &mut free_avail, &mut total, &mut total_free)
        };
        if ok != 0 { (total, total_free) } else { (0, 0) }
    }

    pub fn volume_cluster_size(path: &Path) -> u64 {
        // Use drive root if possible
        let root_buf: PathBuf = match path.components().next() {
            Some(std::path::Component::Prefix(p)) => {
                let mut s = p.as_os_str().to_string_lossy().into_owned();
                if !s.ends_with('\\') {
                    s.push('\\');
                }
                PathBuf::from(s)
            }
            _ => path.to_path_buf(),
        };
        let wide = to_wide(root_buf.as_os_str());
        let mut sectors_per_cluster = 0u32;
        let mut bytes_per_sector = 0u32;
        let mut free_clusters = 0u32;
        let mut total_clusters = 0u32;
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 root path and all four out-pointers are valid `u32`s.
        let ok = unsafe {
            GetDiskFreeSpaceW(
                wide.as_ptr(),
                &mut sectors_per_cluster,
                &mut bytes_per_sector,
                &mut free_clusters,
                &mut total_clusters,
            )
        };
        if ok != 0 && sectors_per_cluster > 0 && bytes_per_sector > 0 {
            (sectors_per_cluster as u64) * (bytes_per_sector as u64)
        } else {
            4096
        }
    }

    pub fn ntfs_drive_letter_for_path(path: &Path) -> Option<char> {
        let s = path.to_string_lossy();
        let trimmed = s.trim().trim_start_matches("\\\\?\\");
        let bytes = trimmed.as_bytes();
        if bytes.len() < 2 || bytes[1] != b':' {
            return None;
        }
        let letter = bytes[0] as char;
        if !letter.is_ascii_alphabetic() {
            return None;
        }
        let root = format!("{}:\\", letter.to_ascii_uppercase());
        let wide = to_wide(OsStr::new(&root));
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 drive root string (`X:\`).
        let dtype = unsafe { GetDriveTypeW(wide.as_ptr()) };
        if dtype == 4 {
            // Network share — no raw volume access
            return None;
        }
        let mut fs_buf = [0u16; 64];
        // SAFETY: `wide` is NUL-terminated UTF-16, `fs_buf` has capacity `fs_buf.len()` UTF-16 code units,
        // and optional out-pointers may be null per Win32 docs.
        let ok = unsafe {
            GetVolumeInformationW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs_buf.as_mut_ptr(),
                fs_buf.len() as u32,
            )
        };
        if ok != 0 {
            let fs = from_wide_z(&fs_buf);
            if fs.eq_ignore_ascii_case("NTFS") {
                return Some(letter.to_ascii_uppercase());
            }
        }
        None
    }

    pub fn ntfs_drive_letter_if_root(path: &Path) -> Option<char> {
        let s = path.to_string_lossy();
        let trimmed = s.trim();
        let bytes = trimmed.as_bytes();
        let is_root = (bytes.len() == 2 && bytes[1] == b':')
            || (bytes.len() == 3 && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/'));
        if !is_root {
            return None;
        }
        ntfs_drive_letter_for_path(path)
    }

    pub fn list_drives() -> Vec<DriveInfo> {
        let mut buf = [0u16; 512];
        // SAFETY: `buf` has writable capacity for `buf.len()` UTF-16 code units.
        let len = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
        if len == 0 || len > buf.len() {
            return Vec::new();
        }
        let mut drives = Vec::new();
        let mut start = 0usize;
        while start < len {
            let end = buf[start..len]
                .iter()
                .position(|&c| c == 0)
                .map(|p| start + p)
                .unwrap_or(len);
            if end == start {
                break;
            }
            let slice = &buf[start..=end];
            let root_str = from_wide_z(slice);
            start = end + 1;

            // SAFETY: `slice` ends at the NUL terminator inside `buf[start..=end]`.
            let dtype = unsafe { GetDriveTypeW(slice.as_ptr()) };
            let drive_type = match dtype {
                2 => "Removable",
                3 => "Fixed",
                4 => "Network",
                5 => "CD-ROM",
                6 => "RAM Disk",
                _ => "Unknown",
            }
            .to_string();

            let mut label_buf = [0u16; 128];
            let mut fs_buf = [0u16; 64];
            // SAFETY: `slice` is NUL-terminated UTF-16; `label_buf` and `fs_buf` capacities match
            // the lengths passed to `GetVolumeInformationW`.
            let vol_ok = unsafe {
                GetVolumeInformationW(
                    slice.as_ptr(),
                    label_buf.as_mut_ptr(),
                    label_buf.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    fs_buf.as_mut_ptr(),
                    fs_buf.len() as u32,
                )
            };
            if vol_ok == 0 {
                // Unready media (empty CD-ROM / disconnected card reader)
                continue;
            }

            let label = from_wide_z(&label_buf);
            let filesystem = from_wide_z(&fs_buf);
            let root = PathBuf::from(&root_str);
            let (total_bytes, free_bytes) = volume_space(&root);
            let used_bytes = total_bytes.saturating_sub(free_bytes);
            let supports_raw_mft = filesystem.eq_ignore_ascii_case("NTFS") && dtype != 4;

            drives.push(DriveInfo {
                root,
                label,
                filesystem,
                drive_type,
                total_bytes,
                free_bytes,
                used_bytes,
                supports_raw_mft,
            });
        }
        drives
    }
}

#[cfg(not(windows))]
mod unix_impl {
    use super::DriveInfo;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    #[allow(clippy::unnecessary_cast)]
    pub fn statvfs_space(path: &Path) -> (u64, u64) {
        let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) else {
            return (0, 0);
        };
        // SAFETY: `libc::statvfs` is a plain C POD struct; all-zero is a valid initial state.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `cpath` is a valid NUL-terminated C string and `&mut stat` is valid for writes.
        let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) };
        if rc == 0 {
            let frsize = if stat.f_frsize > 0 {
                stat.f_frsize as u64
            } else {
                stat.f_bsize as u64
            };
            let total = (stat.f_blocks as u64).saturating_mul(frsize);
            let free = (stat.f_bfree as u64).saturating_mul(frsize);
            (total, free)
        } else {
            (0, 0)
        }
    }

    pub fn list_drives() -> Vec<DriveInfo> {
        let mut drives = Vec::new();

        #[cfg(target_os = "linux")]
        if let Ok(contents) = std::fs::read_to_string("/proc/mounts") {
            let mut seen_mounts = Vec::new();
            const SKIP_FS: &[&str] = &[
                "proc",
                "sysfs",
                "devtmpfs",
                "devpts",
                "tmpfs",
                "cgroup",
                "cgroup2",
                "pstore",
                "securityfs",
                "debugfs",
                "tracefs",
                "configfs",
                "fusectl",
                "mqueue",
                "hugetlbfs",
                "autofs",
                "overlay",
                "squashfs",
                "nsfs",
                "ramfs",
                "efivarfs",
                "bpf",
            ];
            for line in contents.lines() {
                let mut parts = line.split_whitespace();
                let Some(dev) = parts.next() else { continue };
                let Some(mount_raw) = parts.next() else {
                    continue;
                };
                let Some(fs_type) = parts.next() else {
                    continue;
                };
                if SKIP_FS.contains(&fs_type) || !dev.starts_with('/') {
                    continue;
                }
                let mount = mount_raw.replace("\\040", " ");
                if seen_mounts.contains(&mount) {
                    continue;
                }
                let root = PathBuf::from(&mount);
                let (total, free) = statvfs_space(&root);
                if total == 0 {
                    continue;
                }
                seen_mounts.push(mount.clone());
                let label = root
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Root".to_string());
                drives.push(DriveInfo {
                    root,
                    label,
                    filesystem: fs_type.to_string(),
                    drive_type: "Fixed".to_string(),
                    total_bytes: total,
                    free_bytes: free,
                    used_bytes: total.saturating_sub(free),
                    supports_raw_mft: false,
                });
            }
        }

        #[cfg(target_os = "macos")]
        {
            let root = PathBuf::from("/");
            let (total, free) = statvfs_space(&root);
            drives.push(DriveInfo {
                root,
                label: "Macintosh HD".to_string(),
                filesystem: "APFS".to_string(),
                drive_type: "Fixed".to_string(),
                total_bytes: total,
                free_bytes: free,
                used_bytes: total.saturating_sub(free),
                supports_raw_mft: false,
            });
            if let Ok(entries) = std::fs::read_dir("/Volumes") {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_symlink() || !p.is_dir() {
                        continue;
                    }
                    let (total, free) = statvfs_space(&p);
                    if total == 0 {
                        continue;
                    }
                    let label = entry.file_name().to_string_lossy().into_owned();
                    drives.push(DriveInfo {
                        root: p,
                        label,
                        filesystem: "Volume".to_string(),
                        drive_type: "External".to_string(),
                        total_bytes: total,
                        free_bytes: free,
                        used_bytes: total.saturating_sub(free),
                        supports_raw_mft: false,
                    });
                }
            }
        }

        if drives.is_empty() {
            let root = PathBuf::from("/");
            let (total, free) = statvfs_space(&root);
            drives.push(DriveInfo {
                root,
                label: "Root".to_string(),
                filesystem: "Unix".to_string(),
                drive_type: "Fixed".to_string(),
                total_bytes: total,
                free_bytes: free,
                used_bytes: total.saturating_sub(free),
                supports_raw_mft: false,
            });
        }
        drives
    }
}
