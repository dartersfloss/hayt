//! Host platform helpers: window caption, Wine-safe file reading, and
//! Wine/Darwin/translator environment detection.

/// The game window's base caption: the version, and the Git revision passed in
/// `HAYT_REVISION`. Read at run time so commits do not force a full relink.
pub fn window_title() -> &'static str {
    static TITLE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TITLE.get_or_init(|| title_with(std::env::var("HAYT_REVISION").ok().as_deref()))
}

fn title_with(revision: Option<&str>) -> String {
    let name = concat!("Hayt v", env!("CARGO_PKG_VERSION"));
    match revision.map(str::trim) {
        Some(r)
            if !r.is_empty()
                && r.len() <= 64
                && r.chars().all(|c| c.is_ascii_graphic() || c == ' ') =>
        {
            format!("{name} | {r}")
        }
        _ => name.to_owned(),
    }
}

/// Reads a whole file without querying its size or metadata.
///
/// `std::fs::read` and `read_to_end` call `File::metadata()`, which Wine answers
/// with `NtQueryVolumeInformationFile` (an ioctl to its mount manager whose
/// completion runs as a system APC inside Wine's virtual memory lock). Reading
/// fixed chunks avoids taking that path on pipeline workers.
pub fn read_file(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut out = Vec::new();
    let mut chunk = vec![0u8; 1 << 16];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => return Ok(out),
            Ok(n) => out.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Whether this process is running under Mast Framework (`hayt_metal_mast.dll`
/// bridge or `HAYT_MAST=1`).
#[cfg(windows)]
pub fn under_mast() -> bool {
    static MAST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *MAST.get_or_init(|| {
        if std::env::var("HAYT_MAST").as_deref() == Ok("1") {
            return true;
        }
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleA;
        // SAFETY: `GetModuleHandleA` with a static NUL-terminated name only
        // inspects the loaded module list.
        unsafe { !GetModuleHandleA(c"hayt_metal_mast.dll".as_ptr().cast()).is_null() }
    })
}

/// `HAYT_WHOLE_SCREEN=1`: borderless takes all of a MacBook's display, the
/// strip beside its camera included (`bridge/metal/whole-screen.h`).
pub fn whole_screen() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("HAYT_WHOLE_SCREEN").is_ok_and(|v| v.trim() == "1"))
}

/// Whether this process is running under Wine (`ntdll.dll` exports `wine_get_version`)
/// or Mast Framework (so macOS Metal-layer code paths stay active).
/// Cached once so hot paths do not contend on Wine's loader lock.
#[cfg(windows)]
pub fn under_wine() -> bool {
    static WINE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WINE.get_or_init(|| {
        if under_mast() {
            return true;
        }
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        // SAFETY: ntdll is always loaded and both names end with a NUL.
        unsafe {
            GetProcAddress(
                GetModuleHandleA(c"ntdll.dll".as_ptr().cast()),
                c"wine_get_version".as_ptr().cast(),
            )
        }
        .is_some()
    })
}

/// Whether this process is running under Wine or Mast Framework on macOS
/// (native ARM64 Wine + CrossArch/FEX, Mast Framework, or legacy x86-64 Wine).
#[cfg(windows)]
pub fn wine_darwin() -> bool {
    static DARWIN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DARWIN.get_or_init(|| {
        if under_mast() {
            return true;
        }
        use std::ffi::{CStr, c_char};
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        type HostVersion = unsafe extern "C" fn(*mut *const c_char, *mut *const c_char);
        // SAFETY: ntdll is always loaded and both names end with a NUL. Wine's
        // `wine_get_host_version` (cdecl, two out pointers) sets them to static
        // strings: the host's `uname` system name and release.
        unsafe {
            let Some(f) = GetProcAddress(
                GetModuleHandleA(c"ntdll.dll".as_ptr().cast()),
                c"wine_get_host_version".as_ptr().cast(),
            ) else {
                return false;
            };
            let f: HostVersion = std::mem::transmute(f);
            let (mut sysname, mut release) = (std::ptr::null(), std::ptr::null());
            f(&mut sysname, &mut release);
            !sysname.is_null() && CStr::from_ptr(sysname) == c"Darwin"
        }
    })
}

/// Whether this process is running under native ARM64 Wine on macOS
/// (Wine 11.23+ / 12.0+ with ARM64EC/CrossArch/FEX).
#[cfg(windows)]
pub fn native_arm64_wine() -> bool {
    static ARM64: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ARM64.get_or_init(|| {
        if !wine_darwin() {
            return false;
        }
        match std::env::var("HAYT_WINE_ARM64").ok().as_deref() {
            Some("1") => return true,
            Some("0") => return false,
            _ => {}
        }
        if cfg!(target_arch = "arm64ec") {
            return true;
        }
        use std::ffi::c_void;
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        type IsWow64Process2Fn =
            unsafe extern "system" fn(*mut c_void, *mut u16, *mut u16) -> i32;
        const IMAGE_FILE_MACHINE_ARM64: u16 = 0xAA64;
        // SAFETY: kernel32 is always loaded; `IsWow64Process2` is queried dynamically
        // so older Wine builds without it return `false`.
        unsafe {
            let Some(f) = GetProcAddress(
                GetModuleHandleA(c"kernel32.dll".as_ptr().cast()),
                c"IsWow64Process2".as_ptr().cast(),
            ) else {
                return false;
            };
            let f: IsWow64Process2Fn = std::mem::transmute(f);
            let (mut proc_machine, mut native_machine) = (0u16, 0u16);
            f(-1isize as *mut c_void, &mut proc_machine, &mut native_machine) != 0
                && native_machine == IMAGE_FILE_MACHINE_ARM64
        }
    })
}

/// Hayt is ARM64-only (Rosetta 2 is retired); always `false` so legacy Rosetta
/// D3DMetal branches are constant-folded away while keeping cross-target tests compiling.
#[cfg(windows)]
pub const fn rosetta() -> bool {
    false
}

/// Whether this process is running under Apple's CrossArchitecture.framework
/// x86-64 translator (`libcrossarchitecture.dll`) inside native ARM64 Wine.
#[cfg(windows)]
pub fn crossarch() -> bool {
    static CROSSARCH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CROSSARCH.get_or_init(|| {
        if !native_arm64_wine() {
            return false;
        }
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleA;
        // SAFETY: `GetModuleHandleA` with a static NUL-terminated name only
        // inspects the loaded module list.
        unsafe { !GetModuleHandleA(c"libcrossarchitecture.dll".as_ptr().cast()).is_null() }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_is_appended_only_when_sensible() {
        let name = concat!("Hayt v", env!("CARGO_PKG_VERSION"));
        assert_eq!(
            title_with(Some("d37a664 (main)")),
            format!("{name} | d37a664 (main)")
        );
        assert_eq!(title_with(None), name);
        assert_eq!(title_with(Some("  ")), name);
        assert_eq!(title_with(Some("bad\nline")), name);
        assert_eq!(title_with(Some(&"x".repeat(65))), name);
    }

    #[test]
    fn whole_files_come_back_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        for len in [0usize, 1, 65_535, 65_536, 65_537, 300_000] {
            let path = dir.path().join(format!("f{len}"));
            let data: Vec<u8> = (0..len).map(|i| (i * 7) as u8).collect();
            std::fs::write(&path, &data).unwrap();
            assert_eq!(read_file(&path).unwrap(), data, "{len} bytes");
        }
        assert!(read_file(&dir.path().join("missing")).is_err());
    }
}
