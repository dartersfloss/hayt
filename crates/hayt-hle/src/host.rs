//! Pass-through to the host's own implementation of shared APIs.

use hayt_pe::ImportSymbol;

use crate::registry::matches_dll;

/// Which DLLs may be satisfied by the host's own implementation.
///
/// Console titles link mostly against Windows API sets that behave the same
/// on PC. Passing those through lets bring-up focus on what really differs.
/// Anything whose semantics differ on console (memory, files, threads) is
/// overridden in `modules`, which always wins over the host.
#[derive(Debug, Clone)]
pub struct HostPolicy {
    /// Lower-case patterns; a trailing `*` matches a prefix.
    pub allow: Vec<String>,
}

impl Default for HostPolicy {
    fn default() -> Self {
        let allow = [
            "api-ms-win-core-*",
            "api-ms-win-eventing-*",
            "api-ms-win-security-*",
            "api-ms-win-crt-*",
            "kernel32.dll",
            "kernelbase.dll",
            "ntdll.dll",
            "ucrtbase.dll",
            "vcruntime140*",
            "msvcp140*",
            // Off-machine traffic is refused in `modules::net`.
            "ws2_32.dll",
            "bcrypt.dll",
            "crypt32.dll",
            "ncrypt.dll",
            "winhttp.dll",
            "sspicli.dll",
            "cabinet.dll",
            "avrt.dll",
            // Window, message and shell APIs: the host's desktop window
            // stands in for the console's single core window.
            "ext-ms-win-rtcore-ntuser-*",
            "api-ms-win-shcore-*",
            "msvcp_win.dll",
            "ole32.dll",
            "advapi32.dll",
            "iphlpapi.dll",
            // The title's crash handler writes minidumps with it (loaded by name).
            "dbghelp.dll",
            // Same APIs as the console's (XAudio2 ordinal 1 is XAudio2Create
            // on both); Media Foundation reads local media files.
            "xaudio2_9.dll",
            "mfplat.dll",
            "mfreadwrite.dll",
        ];
        HostPolicy {
            allow: allow.iter().map(|s| s.to_string()).collect(),
        }
    }
}

impl HostPolicy {
    /// No pass-through at all: shows the full surface a title needs.
    pub fn none() -> Self {
        HostPolicy { allow: Vec::new() }
    }

    pub fn allows(&self, dll: &str) -> bool {
        matches_dll(&self.allow, dll)
    }

    pub(crate) fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Option<usize> {
        if !self.allows(dll) {
            return None;
        }
        let address = imp::resolve(dll, symbol)?;
        // macOS port: with `HAYT_HEAP_REPORTS` the title's memcpy and
        // memmove tell of the view records they copy into its view heap
        // (`hayt_gpu::heap_reports`); the host's own without it.
        #[cfg(windows)]
        if let ImportSymbol::Name { name, .. } = symbol {
            let wrapped = hayt_gpu::heap_reports::import(name, address);
            #[cfg(target_arch = "x86_64")]
            {
                let lower = dll.to_ascii_lowercase();
                if (lower.starts_with("vcruntime140")
                    || lower.starts_with("ucrtbase")
                    || lower.starts_with("api-ms-win-crt-"))
                    && hayt_metal_bridge::mast_native::crt_accel_enabled()
                {
                    hayt_metal_bridge::mast_native::init_fast_crt();
                    match name.as_str() {
                        "memset" => return Some(hayt_metal_bridge::mast_native::fast_memset_guest as *const () as usize),
                        "memcmp" => return Some(hayt_metal_bridge::mast_native::fast_memcmp as *const () as usize),
                        "memcpy" if wrapped == address => {
                            return Some(hayt_metal_bridge::mast_native::fast_memcpy_guest as *const () as usize);
                        }
                        "memmove" if wrapped == address => {
                            return Some(hayt_metal_bridge::mast_native::fast_memmove_guest as *const () as usize);
                        }
                        "fmodf" => {
                            let _ = imp::REAL_TITLE_FMODF.compare_exchange(
                                0,
                                address,
                                std::sync::atomic::Ordering::Release,
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            return Some(imp::mast_title_fmodf as *const () as usize);
                        }
                        "exp2f" => {
                            let _ = imp::REAL_TITLE_EXP2F.compare_exchange(
                                0,
                                address,
                                std::sync::atomic::Ordering::Release,
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            return Some(imp::mast_title_exp2f as *const () as usize);
                        }
                        "floorf" => return Some(imp::mast_title_floorf as *const () as usize),
                        "ceilf" => return Some(imp::mast_title_ceilf as *const () as usize),
                        "sin" => {
                            let _ = imp::REAL_TITLE_SIN.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_sin as *const () as usize);
                        }
                        "cos" => {
                            let _ = imp::REAL_TITLE_COS.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_cos as *const () as usize);
                        }
                        "sinf" => {
                            let _ = imp::REAL_TITLE_SINF.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_sinf as *const () as usize);
                        }
                        "cosf" => {
                            let _ = imp::REAL_TITLE_COSF.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_cosf as *const () as usize);
                        }
                        "tanf" => {
                            let _ = imp::REAL_TITLE_TANF.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_tanf as *const () as usize);
                        }
                        "expf" => {
                            let _ = imp::REAL_TITLE_EXPF.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_expf as *const () as usize);
                        }
                        "logf" => {
                            let _ = imp::REAL_TITLE_LOGF.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_logf as *const () as usize);
                        }
                        "log2f" => {
                            let _ = imp::REAL_TITLE_LOG2F.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_log2f as *const () as usize);
                        }
                        "atanf" => {
                            let _ = imp::REAL_TITLE_ATANF.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_atanf as *const () as usize);
                        }
                        "atan2f" => {
                            let _ = imp::REAL_TITLE_ATAN2F.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_atan2f as *const () as usize);
                        }
                        "asinf" => {
                            let _ = imp::REAL_TITLE_ASINF.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_asinf as *const () as usize);
                        }
                        "acosf" => {
                            let _ = imp::REAL_TITLE_ACOSF.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_acosf as *const () as usize);
                        }
                        "lroundf" => {
                            let _ = imp::REAL_TITLE_LROUNDF.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_lroundf as *const () as usize);
                        }
                        "fmod" => {
                            let _ = imp::REAL_TITLE_FMOD.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_fmod as *const () as usize);
                        }
                        "powf" => {
                            let _ = imp::REAL_TITLE_POWF.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_powf as *const () as usize);
                        }
                        "log10f" => {
                            let _ = imp::REAL_TITLE_LOG10F.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_log10f as *const () as usize);
                        }
                        "tan" => {
                            let _ = imp::REAL_TITLE_TAN.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_tan as *const () as usize);
                        }
                        "modff" => {
                            let _ = imp::REAL_TITLE_MODFF.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_modff as *const () as usize);
                        }
                        "modf" => {
                            let _ = imp::REAL_TITLE_MODF.compare_exchange(0, address, std::sync::atomic::Ordering::Release, std::sync::atomic::Ordering::Relaxed);
                            return Some(imp::mast_title_modf as *const () as usize);
                        }
                        "qsort" => return Some(hayt_metal_bridge::mast_native::fast_qsort as *const () as usize),
                        "bsearch" => return Some(hayt_metal_bridge::mast_native::fast_bsearch as *const () as usize),
                        "strlen" => return Some(hayt_metal_bridge::mast_native::fast_strlen as *const () as usize),
                        "strcmp" => return Some(hayt_metal_bridge::mast_native::fast_strcmp as *const () as usize),
                        "strncmp" => return Some(hayt_metal_bridge::mast_native::fast_strncmp as *const () as usize),
                        "_stricmp" => return Some(hayt_metal_bridge::mast_native::fast_stricmp as *const () as usize),
                        "_strnicmp" => return Some(hayt_metal_bridge::mast_native::fast_strnicmp as *const () as usize),
                        "strchr" => return Some(hayt_metal_bridge::mast_native::fast_strchr as *const () as usize),
                        "strrchr" => return Some(hayt_metal_bridge::mast_native::fast_strrchr as *const () as usize),
                        "memchr" => return Some(hayt_metal_bridge::mast_native::fast_memchr as *const () as usize),
                        "strstr" => return Some(hayt_metal_bridge::mast_native::fast_strstr as *const () as usize),
                        "strcpy" => return Some(hayt_metal_bridge::mast_native::fast_strcpy as *const () as usize),
                        "strncpy" => return Some(hayt_metal_bridge::mast_native::fast_strncpy as *const () as usize),
                        "wcslen" => return Some(hayt_metal_bridge::mast_native::fast_wcslen as *const () as usize),
                        "wcscmp" => return Some(hayt_metal_bridge::mast_native::fast_wcscmp as *const () as usize),
                        "wcsrchr" => return Some(hayt_metal_bridge::mast_native::fast_wcsrchr as *const () as usize),
                        "tolower" => return Some(hayt_metal_bridge::mast_native::fast_tolower as *const () as usize),
                        "toupper" => return Some(hayt_metal_bridge::mast_native::fast_toupper as *const () as usize),
                        "isdigit" => return Some(hayt_metal_bridge::mast_native::fast_isdigit as *const () as usize),
                        "isspace" => return Some(hayt_metal_bridge::mast_native::fast_isspace as *const () as usize),
                        "isalpha" => return Some(hayt_metal_bridge::mast_native::fast_isalpha as *const () as usize),
                        "isalnum" => return Some(hayt_metal_bridge::mast_native::fast_isalnum as *const () as usize),
                        "islower" => return Some(hayt_metal_bridge::mast_native::fast_islower as *const () as usize),
                        "isxdigit" => return Some(hayt_metal_bridge::mast_native::fast_isxdigit as *const () as usize),
                        _ => {}
                    }
                }
            }
            return Some(wrapped);
        }
        Some(address)
    }
}

/// The host's own `name` from the System32 DLL `dll`: what a title import
/// of it is bound to when we do not override it.
pub(crate) fn function(dll: &str, name: &str) -> Option<usize> {
    let name = ImportSymbol::Name {
        hint: 0,
        name: name.into(),
    };
    imp::resolve(dll, &name)
}

/// Registers the title directory as a last-resort fallback for MSVC C++
/// runtime DLLs (`msvcp140*`, `vcruntime140*`) only when absent from System32.
///
/// Hosts such as Wine and Windows with the VC++ Redistributable resolve those
/// DLLs from System32 first, so normal resolution and `no_dll_planting` stay
/// unchanged. Hosts that omit them from System32 and enforce
/// `LOAD_LIBRARY_SEARCH_SYSTEM32` strictly fall back to the title's own copy.
pub fn set_crt_fallback_dir(dir: &std::path::Path) {
    imp::set_crt_fallback_dir(dir);
}

fn is_msvc_crt_redist(lower_dll: &str) -> bool {
    lower_dll.starts_with("msvcp140") || lower_dll.starts_with("vcruntime140")
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::ffi::CString;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{LazyLock, Mutex};

    static CRT_FALLBACK_DIR: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(Default::default);

    pub(super) fn set_crt_fallback_dir(dir: &Path) {
        *CRT_FALLBACK_DIR.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir.to_path_buf());
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_FMODF: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_EXP2F: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_SIN: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_COS: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_SINF: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_COSF: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_TANF: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_EXPF: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_LOGF: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_LOG2F: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_ATANF: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_ATAN2F: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_ASINF: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_ACOSF: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_LROUNDF: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_FMOD: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_POWF: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_LOG10F: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_TAN: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_MODFF: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_arch = "x86_64")]
    pub(super) static REAL_TITLE_MODF: AtomicUsize = AtomicUsize::new(0);

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_fmodf(x: f32, y: f32) -> f32 {
        if let Some(r) = hayt_metal_bridge::mast_native::fast_fmodf_core(x, y) {
            return r;
        }
        let raw = REAL_TITLE_FMODF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32, f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x, y) };
        }
        x % y
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_exp2f(x: f32) -> f32 {
        if let Some(r) = hayt_metal_bridge::mast_native::fast_exp2f_core(x) {
            return r;
        }
        let raw = REAL_TITLE_EXP2F.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.exp2()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_floorf(x: f32) -> f32 {
        hayt_metal_bridge::mast_native::fast_floorf_core(x)
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_ceilf(x: f32) -> f32 {
        hayt_metal_bridge::mast_native::fast_ceilf_core(x)
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_sin(x: f64) -> f64 {
        if let Some(y) = hayt_metal_bridge::mast_native::fast_sin_core(x) {
            return y;
        }
        let raw = REAL_TITLE_SIN.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f64) -> f64 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.sin()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_cos(x: f64) -> f64 {
        if let Some(y) = hayt_metal_bridge::mast_native::fast_cos_core(x) {
            return y;
        }
        let raw = REAL_TITLE_COS.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f64) -> f64 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.cos()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_sinf(x: f32) -> f32 {
        if let Some(y) = hayt_metal_bridge::mast_native::fast_sinf_core(x) {
            return y;
        }
        let raw = REAL_TITLE_SINF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.sin()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_cosf(x: f32) -> f32 {
        if let Some(y) = hayt_metal_bridge::mast_native::fast_cosf_core(x) {
            return y;
        }
        let raw = REAL_TITLE_COSF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.cos()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_tanf(x: f32) -> f32 {
        if let Some(y) = hayt_metal_bridge::mast_native::fast_tanf_core(x) {
            return y;
        }
        let raw = REAL_TITLE_TANF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.tan()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_expf(x: f32) -> f32 {
        if let Some(y) = hayt_metal_bridge::mast_native::fast_expf_core(x) {
            return y;
        }
        let raw = REAL_TITLE_EXPF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.exp()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_logf(x: f32) -> f32 {
        if let Some(y) = hayt_metal_bridge::mast_native::fast_logf_core(x) {
            return y;
        }
        let raw = REAL_TITLE_LOGF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.ln()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_log2f(x: f32) -> f32 {
        if let Some(y) = hayt_metal_bridge::mast_native::fast_log2f_core(x) {
            return y;
        }
        let raw = REAL_TITLE_LOG2F.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.log2()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_atanf(x: f32) -> f32 {
        if let Some(y) = hayt_metal_bridge::mast_native::fast_atanf_core(x) {
            return y;
        }
        let raw = REAL_TITLE_ATANF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.atan()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_atan2f(y: f32, x: f32) -> f32 {
        if let Some(r) = hayt_metal_bridge::mast_native::fast_atan2f_core(y, x) {
            return r;
        }
        let raw = REAL_TITLE_ATAN2F.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32, f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(y, x) };
        }
        y.atan2(x)
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_asinf(x: f32) -> f32 {
        if let Some(y) = hayt_metal_bridge::mast_native::fast_asinf_core(x) {
            return y;
        }
        let raw = REAL_TITLE_ASINF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.asin()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_acosf(x: f32) -> f32 {
        if let Some(y) = hayt_metal_bridge::mast_native::fast_acosf_core(x) {
            return y;
        }
        let raw = REAL_TITLE_ACOSF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.acos()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_lroundf(x: f32) -> i32 {
        if let Some(r) = hayt_metal_bridge::mast_native::fast_lroundf_core(x) {
            return r;
        }
        let raw = REAL_TITLE_LROUNDF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32) -> i32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        let d = f64::from(x);
        (if d >= 0.0 { d + 0.5 } else { d - 0.5 }) as i32
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_fmod(x: f64, y: f64) -> f64 {
        if let Some(r) = hayt_metal_bridge::mast_native::fast_fmod_core(x, y) {
            return r;
        }
        let raw = REAL_TITLE_FMOD.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f64, f64) -> f64 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x, y) };
        }
        x % y
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_powf(x: f32, y: f32) -> f32 {
        if let Some(r) = hayt_metal_bridge::mast_native::fast_powf_core(x, y) {
            return r;
        }
        let raw = REAL_TITLE_POWF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32, f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x, y) };
        }
        x.powf(y)
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_log10f(x: f32) -> f32 {
        if let Some(r) = hayt_metal_bridge::mast_native::fast_log10f_core(x) {
            return r;
        }
        let raw = REAL_TITLE_LOG10F.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.log10()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_tan(x: f64) -> f64 {
        if let Some(r) = hayt_metal_bridge::mast_native::fast_tan_core(x) {
            return r;
        }
        let raw = REAL_TITLE_TAN.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f64) -> f64 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x) };
        }
        x.tan()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_modff(x: f32, iptr: *mut f32) -> f32 {
        if let Some((frac, int)) = hayt_metal_bridge::mast_native::fast_modff_core(x) {
            unsafe { *iptr = int };
            return frac;
        }
        let raw = REAL_TITLE_MODFF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f32, *mut f32) -> f32 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x, iptr) };
        }
        let int = x.trunc();
        unsafe { *iptr = int };
        if x.is_nan() { x } else if x.is_infinite() { 0.0f32.copysign(x) } else { x - int }
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) unsafe extern "C" fn mast_title_modf(x: f64, iptr: *mut f64) -> f64 {
        if let Some((frac, int)) = hayt_metal_bridge::mast_native::fast_modf_core(x) {
            unsafe { *iptr = int };
            return frac;
        }
        let raw = REAL_TITLE_MODF.load(Ordering::Relaxed);
        if raw != 0 {
            let real: unsafe extern "C" fn(f64, *mut f64) -> f64 = unsafe { std::mem::transmute(raw) };
            return unsafe { real(x, iptr) };
        }
        let int = x.trunc();
        unsafe { *iptr = int };
        if x.is_nan() { x } else if x.is_infinite() { 0.0f64.copysign(x) } else { x - int }
    }

    use hayt_pe::ImportSymbol;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_WITH_ALTERED_SEARCH_PATH,
        LoadLibraryExA, LoadLibraryExW,
    };

    /// Module handles by lower-case DLL name (stored as usize: Send + Sync).
    static MODULES: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Default::default);

    pub(super) fn resolve(dll: &str, symbol: &ImportSymbol) -> Option<usize> {
        let module = module(dll)?;
        let proc = match symbol {
            ImportSymbol::Name { name, .. } => {
                let name = CString::new(name.as_str()).ok()?;
                // SAFETY: valid module handle, NUL-terminated name.
                unsafe { GetProcAddress(module as _, name.as_ptr().cast()) }
            }
            // SAFETY: MAKEINTRESOURCE-style ordinal lookup on a valid module.
            ImportSymbol::Ordinal(o) => unsafe { GetProcAddress(module as _, *o as usize as _) },
        };
        proc.map(|f| f as *const () as usize)
    }

    fn module(dll: &str) -> Option<usize> {
        let key = dll.to_ascii_lowercase();
        let cache = || MODULES.lock().unwrap_or_else(|e| e.into_inner());
        let cached = cache().get(&key).copied();
        if cached.is_some() {
            return cached;
        }
        let name = CString::new(key.as_str()).ok()?;
        // Not under the cache's lock: loading takes the OS loader lock, and
        // title code that runs under that one (a DLL's thread attach, a TLS
        // callback) may look a function up here.
        // System32 only: never pick up a same-named DLL from the current folder or PATH.
        // SAFETY: NUL-terminated DLL name; only allow-listed system DLLs get here.
        let mut handle = unsafe {
            LoadLibraryExA(
                name.as_ptr().cast(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        } as usize;
        if handle == 0 && super::is_msvc_crt_redist(&key) {
            let fallback_dir = CRT_FALLBACK_DIR
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(dir) = fallback_dir {
                let candidate = dir.join(&key);
                if candidate.is_file() {
                    let wide: Vec<u16> = candidate
                        .as_os_str()
                        .encode_wide()
                        .chain(Some(0))
                        .collect();
                    // SAFETY: `wide` is a NUL-terminated absolute path to an MSVC CRT
                    // redistributable DLL inside the configured title directory.
                    handle = unsafe {
                        LoadLibraryExW(
                            wide.as_ptr(),
                            std::ptr::null_mut(),
                            LOAD_WITH_ALTERED_SEARCH_PATH,
                        )
                    } as usize;
                    if handle != 0 {
                        tracing::info!(
                            dll = %key,
                            path = %candidate.display(),
                            "host CRT fallback loaded from title directory"
                        );
                    }
                }
            }
        }
        // A thread that loaded it meanwhile got the same module, which stays loaded.
        (handle != 0).then(|| *cache().entry(key).or_insert(handle))
    }

    #[cfg(test)]
    mod tests {
        use std::ffi::c_void;
        use std::ptr::{null, null_mut};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        use windows_sys::Win32::System::Threading::{
            CreateThread, INFINITE, Sleep, WaitForSingleObject,
        };

        const CHILD: &str = "HAYT_HOST_LOCK_CHILD";
        static ARMED: AtomicBool = AtomicBool::new(false);
        static IN_ATTACH: AtomicBool = AtomicBool::new(false);
        static STARTED: AtomicBool = AtomicBool::new(false);

        /// Runs as title TLS callbacks do: under the loader lock, as a new
        /// thread starts.
        #[used]
        #[unsafe(link_section = ".CRT$XLY")]
        static ON_THREAD: unsafe extern "system" fn(*mut c_void, u32, *mut c_void) = attach;

        unsafe extern "system" fn attach(_: *mut c_void, reason: u32, _: *mut c_void) {
            const DLL_THREAD_ATTACH: u32 = 2;
            if reason == DLL_THREAD_ATTACH && ARMED.swap(false, Ordering::SeqCst) {
                IN_ATTACH.store(true, Ordering::SeqCst);
                // SAFETY: a plain sleep, for the other thread to start a load.
                unsafe { Sleep(500) };
                let found = super::super::function("kernel32.dll", "GetTickCount");
                assert!(found.is_some());
            }
        }

        unsafe extern "system" fn idle(_: *mut c_void) -> u32 {
            0
        }

        /// One thread loads a DLL nothing has loaded yet, which needs the
        /// loader lock, while another thread's attach holds that lock and
        /// looks a function up. Run in a child process: a deadlock inside the
        /// loader keeps a process from exiting, so the parent kills it.
        #[test]
        fn loading_a_host_dll_does_not_block_thread_attach() {
            if std::env::var_os(CHILD).is_none() {
                let name = "host::imp::tests::loading_a_host_dll_does_not_block_thread_attach";
                let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", name])
                    .env(CHILD, "1")
                    .spawn()
                    .unwrap();
                let start = Instant::now();
                loop {
                    if let Some(status) = child.try_wait().unwrap() {
                        assert!(status.success());
                        return;
                    }
                    if start.elapsed() > Duration::from_secs(30) {
                        child.kill().unwrap();
                        panic!("deadlock: a host DLL loads under the module cache's lock");
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            // The attach below only needs the cache, no load of its own.
            assert!(super::super::function("kernel32.dll", "GetTickCount").is_some());
            let loader = std::thread::spawn(|| {
                STARTED.store(true, Ordering::SeqCst);
                while !IN_ATTACH.load(Ordering::SeqCst) {
                    std::hint::spin_loop();
                }
                super::super::function("cabinet.dll", "FDICreate")
            });
            // Its own attach is over: the next is the thread below.
            while !STARTED.load(Ordering::SeqCst) {
                std::hint::spin_loop();
            }
            ARMED.store(true, Ordering::SeqCst);
            let (security, start) = (std::ptr::null(), Some(idle as _));
            // SAFETY: a thread that returns at once.
            let thread = unsafe { CreateThread(security, 0, start, null(), 0, null_mut()) };
            assert!(!thread.is_null());
            assert!(loader.join().unwrap().is_some());
            // SAFETY: our own thread's handle.
            unsafe { WaitForSingleObject(thread, INFINITE) };
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub(super) fn set_crt_fallback_dir(_dir: &std::path::Path) {}

    pub(super) fn resolve(_dll: &str, _symbol: &hayt_pe::ImportSymbol) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod crt_fallback_tests {
    use super::is_msvc_crt_redist;

    #[test]
    fn msvc_crt_redist_matches_only_vc_runtime_family() {
        for dll in [
            "msvcp140.dll",
            "msvcp140_1.dll",
            "msvcp140_atomic_wait.dll",
            "vcruntime140.dll",
            "vcruntime140_1.dll",
        ] {
            assert!(is_msvc_crt_redist(dll), "expected match for {dll}");
        }
        for dll in ["kernel32.dll", "version.dll", "ws2_32.dll", "d3d12.dll"] {
            assert!(!is_msvc_crt_redist(dll), "expected rejection for {dll}");
        }
    }
}
