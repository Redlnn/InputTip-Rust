use super::ipc::{APP_USER_MODEL_ID_W, ARG_AUTOSTART, DAEMON_EXE_NAME, SETTINGS_EXE_NAME};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW,
    RegSetValueExW,
};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::core::{PCWSTR, PWSTR, w};

pub fn init_process_app_user_model_id() {
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(APP_USER_MODEL_ID_W);
    }
}

pub struct SingleInstanceGuard(HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub enum SingleInstanceLock {
    Acquired(SingleInstanceGuard),
    AlreadyRunning,
    Unavailable,
}

/// Acquires a per-session named Win32 mutex for single-instance enforcement.
/// Treats both `ERROR_ALREADY_EXISTS` and `ERROR_ACCESS_DENIED` (e.g. an elevated instance
/// already owns the mutex in the same session) as `AlreadyRunning`.
pub fn acquire_single_instance_mutex(name: PCWSTR) -> SingleInstanceLock {
    unsafe {
        match CreateMutexW(None, false, name) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    SingleInstanceLock::AlreadyRunning
                } else {
                    SingleInstanceLock::Acquired(SingleInstanceGuard(handle))
                }
            }
            Err(err) => {
                if err.code() == ERROR_ACCESS_DENIED.to_hresult()
                    || GetLastError() == ERROR_ACCESS_DENIED
                {
                    SingleInstanceLock::AlreadyRunning
                } else {
                    SingleInstanceLock::Unavailable
                }
            }
        }
    }
}

/// Returns `true` if another process currently holds the named single-instance mutex
/// (including an elevated/UIAccess instance that returns `ERROR_ACCESS_DENIED`).
pub fn is_single_instance_running(name: PCWSTR) -> bool {
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, name) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                true
            }
            Err(err) => {
                err.code() == ERROR_ACCESS_DENIED.to_hresult()
                    || GetLastError() == ERROR_ACCESS_DENIED
            }
        }
    }
}

/// Queries the lowercase executable basename (e.g. `"input-tip-settings.exe"`) for `pid`.
pub fn query_pid_exe_basename(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let base = full.rsplit(['\\', '/']).next().unwrap_or(&full);
        Some(base.to_ascii_lowercase())
    }
}

fn resolve_daemon_exe_from_current(cur: &Path) -> Option<PathBuf> {
    let sibling = cur.parent()?.join(DAEMON_EXE_NAME);
    if sibling.is_file() {
        return Some(sibling);
    }
    // Only fall back to `cur` when the running binary itself is `input-tip.exe` (never fall back
    // to `input-tip-settings.exe` when `input-tip.exe` is missing, avoiding recursive self-spawns).
    if cur
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(DAEMON_EXE_NAME))
    {
        Some(cur.to_path_buf())
    } else {
        None
    }
}

/// Resolves the sibling `input-tip.exe` daemon binary path regardless of whether called from
/// `input-tip.exe` or `input-tip-settings.exe`.
pub fn daemon_exe_path() -> Option<PathBuf> {
    let cur = env::current_exe().ok()?;
    resolve_daemon_exe_from_current(&cur)
}

/// Resolves the sibling `input-tip-settings.exe` GUI binary path.
pub fn settings_exe_path() -> Option<PathBuf> {
    let cur = env::current_exe().ok()?;
    let sibling = cur.parent()?.join(SETTINGS_EXE_NAME);
    if sibling.is_file() {
        Some(sibling)
    } else {
        None
    }
}

pub fn spawn_daemon_subprocess() {
    if let Some(exe) = daemon_exe_path() {
        let _ = Command::new(exe).spawn();
    }
}

/// Native Windows 11 system backdrop capability inferred from the OS build number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemBackdropSupport {
    /// Windows 11 22H2+ (Build >= 22621): supports Mica Alt (`DWMSBT_TABBEDWINDOW = 4`),
    /// with runtime fallback to standard Mica (`DWMSBT_MAINWINDOW = 2`).
    MicaAlt,
    /// Windows 11 21H2 (Build 22000..22621): supports standard Mica only.
    MicaOnly,
    /// Windows 10 or earlier (Build < 22000): system material is unavailable.
    Unsupported,
}

impl SystemBackdropSupport {
    pub fn is_supported(self) -> bool {
        !matches!(self, Self::Unsupported)
    }
}

fn parse_windows_build_number(raw: &str) -> Option<u32> {
    raw.trim().parse::<u32>().ok()
}

pub fn classify_system_backdrop_support(build: Option<u32>) -> SystemBackdropSupport {
    match build {
        Some(b) if b >= 22621 => SystemBackdropSupport::MicaAlt,
        Some(b) if b >= 22000 => SystemBackdropSupport::MicaOnly,
        _ => SystemBackdropSupport::Unsupported,
    }
}

/// Returns the true Windows OS build number from the registry (unaffected by manifest shims).
pub fn windows_build_number() -> Option<u32> {
    static BUILD: OnceLock<Option<u32>> = OnceLock::new();
    *BUILD.get_or_init(|| unsafe {
        let mut buf = [0u16; 32];
        let mut size = (buf.len() * std::mem::size_of::<u16>()) as u32;
        let ok = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
            Some(&mut size),
        )
        .is_ok();
        if !ok || size < 2 {
            return None;
        }
        let u16_len = (size as usize / 2).min(buf.len());
        let nul_pos = buf[..u16_len].iter().position(|&c| c == 0).unwrap_or(u16_len);
        let text = String::from_utf16_lossy(&buf[..nul_pos]);
        parse_windows_build_number(&text)
    })
}

pub fn system_backdrop_support() -> SystemBackdropSupport {
    classify_system_backdrop_support(windows_build_number())
}

pub fn detect_system_dark_mode() -> bool {
    unsafe {
        let mut val: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut val as *mut _ as *mut _),
            Some(&mut size),
        );
        status.is_ok() && val == 0
    }
}

pub fn sync_autostart(enable: bool) {
    unsafe {
        let subkey = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let value_name = w!("InputTipRs");
        let mut hkey = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey,
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
        .is_ok()
        {
            if enable {
                if let Some(exe) = daemon_exe_path() {
                    let quoted = format!("\"{}\" {}", exe.display(), ARG_AUTOSTART);
                    let mut wide: Vec<u16> = quoted.encode_utf16().collect();
                    wide.push(0);
                    let bytes =
                        std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                    let _ = RegSetValueExW(hkey, value_name, None, REG_SZ, Some(bytes));
                }
            } else {
                let _ = RegDeleteValueW(hkey, value_name);
            }
            let _ = RegCloseKey(hkey);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_exe_path_never_falls_back_to_settings_binary_when_daemon_missing() {
        let base = std::env::temp_dir().join(format!(
            "input_tip_exe_resolve_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let fake_settings = base.join(SETTINGS_EXE_NAME);
        std::fs::write(&fake_settings, b"").unwrap();

        assert!(resolve_daemon_exe_from_current(&fake_settings).is_none());

        let fake_daemon = base.join(DAEMON_EXE_NAME);
        std::fs::write(&fake_daemon, b"").unwrap();
        assert_eq!(
            resolve_daemon_exe_from_current(&fake_settings),
            Some(fake_daemon.clone())
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn system_backdrop_support_tiers_match_windows_builds() {
        assert_eq!(
            classify_system_backdrop_support(None),
            SystemBackdropSupport::Unsupported
        );
        assert_eq!(
            classify_system_backdrop_support(Some(19045)),
            SystemBackdropSupport::Unsupported
        );
        assert!(!SystemBackdropSupport::Unsupported.is_supported());

        assert_eq!(
            classify_system_backdrop_support(Some(22000)),
            SystemBackdropSupport::MicaOnly
        );
        assert_eq!(
            classify_system_backdrop_support(Some(22620)),
            SystemBackdropSupport::MicaOnly
        );
        assert!(SystemBackdropSupport::MicaOnly.is_supported());

        assert_eq!(
            classify_system_backdrop_support(Some(22621)),
            SystemBackdropSupport::MicaAlt
        );
        assert_eq!(
            classify_system_backdrop_support(Some(26100)),
            SystemBackdropSupport::MicaAlt
        );
        assert!(SystemBackdropSupport::MicaAlt.is_supported());

        assert_eq!(parse_windows_build_number(" 26100\0"), None);
        assert_eq!(parse_windows_build_number(" 26100 "), Some(26100));
        assert!(windows_build_number().is_some_and(|b| b >= 17763));
    }
}
