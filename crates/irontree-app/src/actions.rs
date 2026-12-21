use std::path::Path;
use std::process::Command;

/// Opens the native OS file manager and highlights/selects `path`.
pub fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let arg = format!("/select,{}", path.display());
        Command::new("explorer")
            .arg(arg)
            .spawn()
            .map_err(|e| format!("Failed to open Explorer: {}", e))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Failed to open Finder: {}", e))?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|e| format!("Failed to open file manager: {}", e))?;
        Ok(())
    }
}

/// Opens a file with the OS default application or opens a folder directly.
pub fn open_item(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let verb: Vec<u16> = OsStr::new("open")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let file: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `verb` and `file` are valid NUL-terminated UTF-16 buffers that outlive `ShellExecuteW`.
        let res = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if (res as isize) > 32 {
            Ok(())
        } else {
            Err(format!("Failed to open: {}", path.display()))
        }
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Failed to open: {}", e))?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Failed to open: {}", e))?;
        Ok(())
    }
}

/// Opens an interactive terminal window in `path` (or its parent directory if `path` is a file).
pub fn open_terminal_at(path: &Path) -> Result<(), String> {
    let dir = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };

    #[cfg(windows)]
    {
        // Prefer Windows Terminal (`wt.exe`) if installed; fall back to PowerShell
        if Command::new("wt").arg("-d").arg(dir).spawn().is_ok() {
            return Ok(());
        }
        Command::new("powershell")
            .arg("-NoExit")
            .arg("-Command")
            .arg(format!(
                "Set-Location -LiteralPath '{}'",
                dir.display().to_string().replace('\'', "''")
            ))
            .spawn()
            .map_err(|e| format!("Failed to open terminal: {}", e))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-a")
            .arg("Terminal")
            .arg(dir)
            .spawn()
            .map_err(|e| format!("Failed to open Terminal: {}", e))?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for term in ["x-terminal-emulator", "gnome-terminal", "konsole", "xterm"] {
            if Command::new(term).current_dir(dir).spawn().is_ok() {
                return Ok(());
            }
        }
        Err("No supported terminal emulator found in PATH.".to_string())
    }
}

/// Opens the native OS Properties dialog for `path` (Windows Shell Properties).
pub fn show_properties(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::{
            SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOW;

        let verb: Vec<u16> = OsStr::new("properties")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let file: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: `SHELLEXECUTEINFOW` is a plain Win32 C struct; all-zero is valid before setting `cbSize`.
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_INVOKEIDLIST;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.nShow = SW_SHOW;

        // SAFETY: `info.cbSize` is initialized and `verb`/`file` remain alive for the entire call.
        let ok = unsafe { ShellExecuteExW(&mut info) };
        if ok != 0 {
            Ok(())
        } else {
            Err(format!("Failed to open Properties for {}", path.display()))
        }
    }
    #[cfg(not(windows))]
    {
        reveal_in_file_manager(path)
    }
}

/// Safely moves a file or folder to the OS Recycle Bin / Trash.
pub fn move_to_trash(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| format!("Failed to move to Recycle Bin: {}", e))
}

/// Checks whether the per-user Windows Explorer `"Scan with IronTree"` context menu is installed.
pub fn is_explorer_menu_installed() -> bool {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW,
        };
        let subkey: Vec<u16> = OsStr::new("Software\\Classes\\Directory\\shell\\IronTree")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut hkey: HKEY = std::ptr::null_mut();
        // SAFETY: `subkey` is NUL-terminated UTF-16 and `&mut hkey` is a valid out-pointer.
        let res =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
        if res == 0 {
            // SAFETY: `RegOpenKeyExW` returned `ERROR_SUCCESS (0)`, so `hkey` is a valid open handle.
            unsafe { RegCloseKey(hkey) };
            true
        } else {
            false
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Installs per-user Windows Explorer right-click menu entries (`Directory`, `Directory\Background`,
/// and `Drive`) under `HKCU\Software\Classes` — requires ZERO Administrator privileges!
#[cfg_attr(not(windows), allow(dead_code))]
pub fn install_explorer_menu(label: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let exe =
            std::env::current_exe().map_err(|e| format!("Failed to locate irontree.exe: {}", e))?;
        let exe_str = exe.to_string_lossy();
        let icon_val = format!("\"{}\",0", exe_str);

        let targets = [
            (
                "Software\\Classes\\Directory\\shell\\IronTree",
                format!("\"{}\" \"%1\"", exe_str),
            ),
            (
                "Software\\Classes\\Directory\\Background\\shell\\IronTree",
                format!("\"{}\" \"%V\"", exe_str),
            ),
            (
                "Software\\Classes\\Drive\\shell\\IronTree",
                format!("\"{}\" \"%1\"", exe_str),
            ),
        ];

        for (base_key, cmd_str) in targets {
            reg_set_sz(base_key, "", label)?;
            reg_set_sz(base_key, "Icon", &icon_val)?;
            let cmd_key = format!("{}\\command", base_key);
            reg_set_sz(&cmd_key, "", &cmd_str)?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = label;
        Err("Windows Explorer integration is only available on Windows.".to_string())
    }
}

/// Cleanly removes all per-user `"Scan with IronTree"` Explorer right-click menu entries.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn uninstall_explorer_menu() -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};

        let keys = [
            "Software\\Classes\\Directory\\shell\\IronTree",
            "Software\\Classes\\Directory\\Background\\shell\\IronTree",
            "Software\\Classes\\Drive\\shell\\IronTree",
        ];
        for key in keys {
            let wide: Vec<u16> = OsStr::new(key)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            // Ignore ERROR_FILE_NOT_FOUND (2) so partial cleanup still succeeds
            // SAFETY: `wide` is a valid NUL-terminated UTF-16 subkey path under `HKEY_CURRENT_USER`.
            let rc = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide.as_ptr()) };
            if rc != 0 && rc != 2 {
                return Err(format!(
                    "Failed to remove registry key {} (code {})",
                    key, rc
                ));
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

#[cfg(windows)]
fn reg_set_sz(subkey: &str, value_name: &str, data: &str) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };

    let sub_w: Vec<u16> = OsStr::new(subkey)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let val_w: Vec<u16> = OsStr::new(value_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let data_w: Vec<u16> = OsStr::new(data)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: `sub_w` is NUL-terminated UTF-16 and `&mut hkey` is a valid out-pointer.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub_w.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        )
    };
    if rc != 0 {
        return Err(format!(
            "Registry create failed for {} (code {})",
            subkey, rc
        ));
    }

    let name_ptr = if value_name.is_empty() {
        std::ptr::null()
    } else {
        val_w.as_ptr()
    };
    let byte_len = (data_w.len() * std::mem::size_of::<u16>()) as u32;
    // SAFETY: `hkey` is a valid writable registry key, `name_ptr` is null or NUL-terminated UTF-16,
    // and `data_w` is NUL-terminated UTF-16 with exact byte length `byte_len`.
    let rc2 = unsafe {
        RegSetValueExW(
            hkey,
            name_ptr,
            0,
            REG_SZ,
            data_w.as_ptr() as *const u8,
            byte_len,
        )
    };
    // SAFETY: `hkey` was opened by `RegCreateKeyExW` above and is closed exactly once here.
    unsafe { RegCloseKey(hkey) };
    if rc2 != 0 {
        return Err(format!(
            "Registry write failed for {} (code {})",
            subkey, rc2
        ));
    }
    Ok(())
}
