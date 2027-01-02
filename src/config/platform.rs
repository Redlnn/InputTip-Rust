use super::ipc::{APP_USER_MODEL_ID_W, ARG_AUTOSTART, DAEMON_EXE_NAME, SETTINGS_EXE_NAME};
use std::env;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::null_mut;
use std::sync::OnceLock;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW,
    RegSetValueExW,
};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::core::{PCWSTR, s, w};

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

#[repr(C)]
struct NtUnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

#[repr(C)]
struct SystemProcessIdInformation {
    process_id: *mut c_void,
    image_name: NtUnicodeString,
}

type NtQuerySystemInformationFn =
    unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32;

fn nt_query_system_information() -> Option<NtQuerySystemInformationFn> {
    static FN: OnceLock<Option<NtQuerySystemInformationFn>> = OnceLock::new();
    *FN.get_or_init(|| unsafe {
        let ntdll = GetModuleHandleW(w!("ntdll.dll")).ok()?;
        let proc = GetProcAddress(ntdll, s!("NtQuerySystemInformation"))?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            NtQuerySystemInformationFn,
        >(proc))
    })
}

/// Queries the lowercase executable basename (e.g. `"ime-cue-settings.exe"`) for `pid` using
/// `NtQuerySystemInformation(SystemProcessIdInformation = 0x58)` — zero `OpenProcess` handle
/// acquisition, never triggering kernel anti-cheat `ObRegisterCallbacks` and working on PPL hosts.
pub fn query_pid_exe_basename(pid: u32) -> Option<String> {
    const SYSTEM_PROCESS_ID_INFORMATION: u32 = 0x58;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    if pid == 0 {
        return None;
    }
    let query_fn = nt_query_system_information()?;

    let mut stack_buf = [0u16; 512];
    let mut heap_buf: Vec<u16>;
    let mut info = SystemProcessIdInformation {
        process_id: pid as usize as *mut c_void,
        image_name: NtUnicodeString {
            length: 0,
            maximum_length: (stack_buf.len() * size_of::<u16>()) as u16,
            buffer: stack_buf.as_mut_ptr(),
        },
    };

    let mut status = unsafe {
        query_fn(
            SYSTEM_PROCESS_ID_INFORMATION,
            &mut info as *mut _ as *mut c_void,
            size_of::<SystemProcessIdInformation>() as u32,
            null_mut(),
        )
    };

    let slice: &[u16] = if status == STATUS_INFO_LENGTH_MISMATCH && info.image_name.maximum_length > 0
    {
        // Cap at 32,767 UTF-16 code units (65,534 bytes <= u16::MAX) so `maximum_length as u16`
        // can never wrap 65,536 to 0.
        let u16_cap = (info.image_name.maximum_length as usize)
            .div_ceil(size_of::<u16>())
            .min(32_767);
        heap_buf = vec![0u16; u16_cap];
        info.image_name.length = 0;
        info.image_name.maximum_length = (heap_buf.len() * size_of::<u16>()) as u16;
        info.image_name.buffer = heap_buf.as_mut_ptr();
        status = unsafe {
            query_fn(
                SYSTEM_PROCESS_ID_INFORMATION,
                &mut info as *mut _ as *mut c_void,
                size_of::<SystemProcessIdInformation>() as u32,
                null_mut(),
            )
        };
        if status < 0 || info.image_name.length == 0 {
            return None;
        }
        let u16_len = (info.image_name.length as usize / size_of::<u16>()).min(heap_buf.len());
        &heap_buf[..u16_len]
    } else if status >= 0 && info.image_name.length > 0 {
        let u16_len = (info.image_name.length as usize / size_of::<u16>()).min(stack_buf.len());
        &stack_buf[..u16_len]
    } else {
        return None;
    };

    let full = String::from_utf16_lossy(slice);
    let base = full.rsplit(['\\', '/']).next().unwrap_or(&full);
    (!base.is_empty()).then(|| base.to_ascii_lowercase())
}

fn resolve_daemon_exe_from_current(cur: &Path) -> Option<PathBuf> {
    let sibling = cur.parent()?.join(DAEMON_EXE_NAME);
    if sibling.is_file() {
        return Some(sibling);
    }
    // Only fall back to `cur` when the running binary itself is `ime-cue.exe` (never fall back
    // to `ime-cue-settings.exe` when `ime-cue.exe` is missing, avoiding recursive self-spawns).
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

/// Resolves the sibling `ime-cue.exe` daemon binary path regardless of whether called from
/// `ime-cue.exe` or `ime-cue-settings.exe`.
pub fn daemon_exe_path() -> Option<PathBuf> {
    let cur = env::current_exe().ok()?;
    resolve_daemon_exe_from_current(&cur)
}

/// Resolves the sibling `ime-cue-settings.exe` GUI binary path.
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
        let value_name = w!("ImeCue");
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
            "ime_cue_exe_resolve_{}",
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

    #[test]
    fn query_pid_exe_basename_resolves_current_process_without_open_process() {
        assert_eq!(query_pid_exe_basename(0), None);
        let cur = query_pid_exe_basename(std::process::id())
            .expect("NtQuerySystemInformation(SystemProcessIdInformation) should resolve self");
        assert!(
            cur.ends_with(".exe"),
            "expected lowercase .exe basename, got {cur:?}"
        );
        assert_eq!(cur, cur.to_ascii_lowercase());
    }
}
