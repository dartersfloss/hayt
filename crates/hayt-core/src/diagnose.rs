//! Shared diagnostics, soaking-defaults metadata, persistent local workarounds,
//! last-known-good regression diffs, and clean-room issue drafting.
//!
//! Used directly by `hayt` CLI (`apps/hayt-cli`) and via `--json` by the
//! SwiftUI Launcher (`apps/launcher`), keeping a single source of truth.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::policy::ensure_outside_repo;
use crate::run_config::{
    HostCaps, ResolvedConfig, SafeMode, ValueSource, WineRuntime, json_str, registry_spec,
};

const WORKAROUNDS_SCHEMA_VERSION: u32 = 1;
const GITHUB_NEW_ISSUE_BASE: &str = "https://github.com/dartersfloss/hayt/issues/new";
const CACHE_BYPASS_CONFIRMATION: &str = "Testing without the shader/pipeline cache will recompile shaders on launch and take longer to start. Are you sure you want to do this?";
const SAFE_FULL_CONFIRMATION: &str = "Full Safe Mode changes shader-compiler settings and will recompile shaders on launch. Are you sure you want to do this?";

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Shared persistent workarounds & last-known-good state (`workarounds.toml`)
// ---------------------------------------------------------------------------

/// One persistent user workaround saved after confirming a troubleshooting fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkaroundEntry {
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub added_version: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub saved_at_unix: u64,
}

/// Snapshot of the last clean gameplay session (`exit=0`, `gpu_errors=0`, >= 60s).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastKnownGood {
    pub version: String,
    #[serde(default)]
    pub git_sha: String,
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub effective_hash: String,
    #[serde(default)]
    pub intent_hash: String,
    #[serde(default)]
    pub saved_at_unix: u64,
    #[serde(default)]
    pub soak_snapshot: BTreeMap<String, String>,
}

/// Shared TOML file storing confirmed local workarounds and last-known-good state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkaroundsFile {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub last_known_good: Option<LastKnownGood>,
    #[serde(default)]
    pub workarounds: Vec<WorkaroundEntry>,
}

fn default_schema_version() -> u32 {
    WORKAROUNDS_SCHEMA_VERSION
}

impl Default for WorkaroundsFile {
    fn default() -> Self {
        Self {
            schema_version: WORKAROUNDS_SCHEMA_VERSION,
            last_known_good: None,
            workarounds: Vec::new(),
        }
    }
}

impl WorkaroundsFile {
    /// Map suitable for `ResolveInput::workarounds` (`key -> (value, added_version)`).
    pub fn to_override_map(&self) -> BTreeMap<String, (String, String)> {
        let mut out = BTreeMap::new();
        for entry in &self.workarounds {
            if !entry.key.trim().is_empty() {
                out.insert(
                    entry.key.clone(),
                    (entry.value.clone(), entry.added_version.clone()),
                );
            }
        }
        out
    }

    /// Insert or update a saved workaround entry.
    pub fn upsert_workaround(
        &mut self,
        key: String,
        value: String,
        added_version: String,
        reason: String,
    ) {
        let ts = now_unix();
        if let Some(existing) = self.workarounds.iter_mut().find(|w| w.key == key) {
            existing.value = value;
            existing.added_version = added_version;
            if !reason.is_empty() {
                existing.reason = reason;
            }
            existing.saved_at_unix = ts;
        } else {
            self.workarounds.push(WorkaroundEntry {
                key,
                value,
                added_version,
                reason,
                saved_at_unix: ts,
            });
            self.workarounds.sort_by(|a, b| a.key.cmp(&b.key));
        }
    }

    /// Remove a saved workaround by key. Returns `true` if one was removed.
    pub fn remove_workaround(&mut self, key: &str) -> bool {
        let before = self.workarounds.len();
        self.workarounds.retain(|w| w.key != key);
        self.workarounds.len() < before
    }

    /// Remove all saved workarounds. Returns the number removed.
    pub fn clear_workarounds(&mut self) -> usize {
        let count = self.workarounds.len();
        self.workarounds.clear();
        count
    }

    /// Record a clean gameplay session as the new `last_known_good` baseline.
    pub fn record_last_known_good(
        &mut self,
        version: &str,
        git_sha: &str,
        resolved: &ResolvedConfig,
    ) {
        self.last_known_good = Some(LastKnownGood {
            version: version.to_owned(),
            git_sha: git_sha.to_owned(),
            profile: resolved.profile_name.clone(),
            effective_hash: resolved.effective_hash.clone(),
            intent_hash: resolved.intent_hash.clone(),
            saved_at_unix: now_unix(),
            soak_snapshot: soak_snapshot_from(resolved),
        });
    }

    /// Return workarounds added on an older Hayt version than `current_version`.
    pub fn stale_workarounds(&self, current_version: &str) -> Vec<&WorkaroundEntry> {
        self.workarounds
            .iter()
            .filter(|w| !w.added_version.is_empty() && w.added_version != current_version)
            .collect()
    }

    /// Serialize to stable JSON for CLI `--json` and Launcher consumption.
    pub fn format_json(&self, current_version: &str, file_path: Option<&Path>) -> String {
        let mut out = String::from("{\n");
        out.push_str(&format!("  \"schema_version\": {},\n", self.schema_version));
        out.push_str(&format!(
            "  \"current_version\": {},\n",
            json_str(current_version)
        ));
        match file_path {
            Some(p) => out.push_str(&format!(
                "  \"path\": {},\n",
                json_str(&p.display().to_string())
            )),
            None => out.push_str("  \"path\": null,\n"),
        }
        match &self.last_known_good {
            Some(lkg) => {
                out.push_str("  \"last_known_good\": {\n");
                out.push_str(&format!("    \"version\": {},\n", json_str(&lkg.version)));
                out.push_str(&format!("    \"git_sha\": {},\n", json_str(&lkg.git_sha)));
                out.push_str(&format!("    \"profile\": {},\n", json_str(&lkg.profile)));
                out.push_str(&format!(
                    "    \"effective_hash\": {},\n",
                    json_str(&lkg.effective_hash)
                ));
                out.push_str(&format!(
                    "    \"intent_hash\": {},\n",
                    json_str(&lkg.intent_hash)
                ));
                out.push_str(&format!("    \"saved_at_unix\": {},\n", lkg.saved_at_unix));
                out.push_str("    \"soak_snapshot\": {");
                for (idx, (k, v)) in lkg.soak_snapshot.iter().enumerate() {
                    if idx > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&format!("{}: {}", json_str(k), json_str(v)));
                }
                out.push_str("}\n  },\n");
            }
            None => out.push_str("  \"last_known_good\": null,\n"),
        }
        out.push_str("  \"workarounds\": [");
        if !self.workarounds.is_empty() {
            out.push('\n');
        }
        for (idx, w) in self.workarounds.iter().enumerate() {
            let stale = !w.added_version.is_empty() && w.added_version != current_version;
            let comma = if idx + 1 < self.workarounds.len() {
                ","
            } else {
                ""
            };
            out.push_str(&format!(
                "    {{\"key\": {}, \"value\": {}, \"added_version\": {}, \"reason\": {}, \"saved_at_unix\": {}, \"stale\": {}}}{}\n",
                json_str(&w.key),
                json_str(&w.value),
                json_str(&w.added_version),
                json_str(&w.reason),
                w.saved_at_unix,
                stale,
                comma
            ));
        }
        if !self.workarounds.is_empty() {
            out.push_str("  ");
        }
        out.push_str("]\n}\n");
        out
    }
}

/// Resolve the shared `workarounds.toml` path from an environment lookup function.
pub fn workarounds_path_from<F>(get_env: F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<OsString>,
{
    if let Some(explicit) = get_env("HAYT_WORKAROUNDS_FILE").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(explicit));
    }
    if let Some(xdg) = get_env("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("hayt").join("workarounds.toml"));
    }
    let home = get_env("HOME").filter(|v| !v.is_empty())?;
    #[cfg(target_os = "macos")]
    {
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Hayt")
                .join("workarounds.toml"),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some(
            PathBuf::from(home)
                .join(".config")
                .join("hayt")
                .join("workarounds.toml"),
        )
    }
}

/// Default shared `workarounds.toml` location on the current host.
pub fn default_workarounds_path() -> Option<PathBuf> {
    workarounds_path_from(|k| std::env::var_os(k))
}

/// Load `workarounds.toml`, returning an empty default if it does not exist yet.
pub fn load_workarounds(path: &Path) -> Result<WorkaroundsFile> {
    if !path.is_file() {
        return Ok(WorkaroundsFile::default());
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading workarounds file {}", path.display()))?;
    let parsed: WorkaroundsFile = toml::from_str(&text)
        .with_context(|| format!("parsing workarounds file {}", path.display()))?;
    Ok(parsed)
}

/// Atomically persist `workarounds.toml` outside the repository tree.
pub fn save_workarounds(path: &Path, file: &WorkaroundsFile) -> Result<()> {
    ensure_outside_repo(path)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating directory {}", parent.display()))?;
    }
    let rendered = toml::to_string_pretty(file).context("serializing workarounds.toml")?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, rendered)
        .with_context(|| format!("writing temporary workarounds file {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| {
        let _ = std::fs::remove_file(&tmp);
        format!("moving {} -> {}", tmp.display(), path.display())
    })?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Soaking Defaults Registry (tiny curated list, never 200 raw flags)
// ---------------------------------------------------------------------------

/// High-level symptom buckets for guided visual and stability troubleshooting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SymptomCategory {
    WaterOrGeometry,
    FlickerOrShimmer,
    FrameGenOrHud,
    StutterOrPacing,
    CrashOrGpuHang,
    MemoryOrOom,
}

impl SymptomCategory {
    pub const ALL: &'static [Self] = &[
        Self::WaterOrGeometry,
        Self::FlickerOrShimmer,
        Self::FrameGenOrHud,
        Self::StutterOrPacing,
        Self::CrashOrGpuHang,
        Self::MemoryOrOom,
    ];

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "water" | "geometry" | "water-or-geometry" | "textures" | "squares" => {
                Ok(Self::WaterOrGeometry)
            }
            "flicker" | "shimmer" | "flicker-or-shimmer" | "blink" => Ok(Self::FlickerOrShimmer),
            "fg" | "hud" | "frame-gen" | "frame-gen-or-hud" | "redstone" | "ghosting" => {
                Ok(Self::FrameGenOrHud)
            }
            "stutter" | "pacing" | "stutter-or-pacing" | "jitter" | "hitch" => {
                Ok(Self::StutterOrPacing)
            }
            "crash" | "hang" | "crash-or-gpu-hang" | "freeze" | "gpu" => Ok(Self::CrashOrGpuHang),
            "memory" | "oom" | "memory-or-oom" | "ram" | "swap" => Ok(Self::MemoryOrOom),
            other => bail!(
                "unknown symptom '{other}' (expected water, flicker, fg, stutter, crash, or memory)"
            ),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WaterOrGeometry => "water-or-geometry",
            Self::FlickerOrShimmer => "flicker-or-shimmer",
            Self::FrameGenOrHud => "frame-gen-or-hud",
            Self::StutterOrPacing => "stutter-or-pacing",
            Self::CrashOrGpuHang => "crash-or-gpu-hang",
            Self::MemoryOrOom => "memory-or-oom",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::WaterOrGeometry => "Water / geometry artifacts",
            Self::FlickerOrShimmer => "Flicker / shimmer",
            Self::FrameGenOrHud => "Frame generation / HUD artifacts",
            Self::StutterOrPacing => "Stutter / frame pacing",
            Self::CrashOrGpuHang => "Crash / GPU hang",
            Self::MemoryOrOom => "Memory pressure / OOM",
        }
    }
}

/// Predicate determining whether a soaking default is currently active in a config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoakActiveMatch {
    /// Active when non-empty and not `"0"` / `"off"` / `"false"`.
    NonZero,
    /// Active when value matches an exact case-insensitive string (e.g. `"redstone"`).
    Exact(&'static str),
    /// Active when frame generation is enabled (`"1"`, `"redstone"`, `"metalfx"`, `"on"`, `"true"`).
    AnyActiveFg,
}

/// Metadata for one currently-soaking default surfaced by the Troubleshooter.
#[derive(Debug, Clone, Copy)]
pub struct SoakDefault {
    pub id: &'static str,
    pub key: &'static str,
    pub title: &'static str,
    pub symptom_hint: &'static str,
    pub rollback_value: &'static str,
    pub since_version: &'static str,
    pub symptoms: &'static [SymptomCategory],
    pub rebuilds_shaders: bool,
    pub min_gpu_family: Option<u32>,
    pub max_gpu_family: Option<u32>,
    pub active_match: SoakActiveMatch,
}

impl SoakDefault {
    pub fn is_active(&self, resolved: &ResolvedConfig) -> bool {
        let val = resolved.get(self.key).trim();
        match self.active_match {
            SoakActiveMatch::NonZero => {
                !val.is_empty()
                    && val != "0"
                    && !val.eq_ignore_ascii_case("off")
                    && !val.eq_ignore_ascii_case("false")
            }
            SoakActiveMatch::Exact(expected) => val.eq_ignore_ascii_case(expected),
            SoakActiveMatch::AnyActiveFg => {
                !val.is_empty()
                    && val != "0"
                    && !val.eq_ignore_ascii_case("off")
                    && !val.eq_ignore_ascii_case("false")
            }
        }
    }

    pub fn applies_to(&self, host: &HostCaps, resolved: &ResolvedConfig) -> bool {
        if let Some(min_f) = self.min_gpu_family
            && host.gpu_family < min_f
        {
            return false;
        }
        if let Some(max_f) = self.max_gpu_family
            && host.gpu_family > max_f
        {
            return false;
        }
        self.is_active(resolved)
    }
}

/// Curated list of active soaking defaults (kept intentionally tiny: <= 6 entries).
pub const SOAKING_DEFAULTS: &[SoakDefault] = &[
    SoakDefault {
        id: "canonical-spans",
        key: "HAYT_METAL_CANONICAL_SPANS",
        title: "One GPU address per buffer",
        symptom_hint: "Disable if you see 1-frame black squares on water, missing decals, or flickering geometry (especially on M1/M2).",
        rollback_value: "0",
        since_version: "0.2.1",
        symptoms: &[
            SymptomCategory::WaterOrGeometry,
            SymptomCategory::FlickerOrShimmer,
            SymptomCategory::CrashOrGpuHang,
        ],
        rebuilds_shaders: false,
        min_gpu_family: None,
        max_gpu_family: None,
        active_match: SoakActiveMatch::NonZero,
    },
    SoakDefault {
        id: "redstone-fg",
        key: "HAYT_METALFX_FG",
        title: "AMD Redstone frame generation",
        symptom_hint: "Switch from AMD Redstone back to Apple MetalFX frame generation if you see ghosting, HUD warping, or FG hitches.",
        rollback_value: "1",
        since_version: "0.2.1",
        symptoms: &[
            SymptomCategory::FrameGenOrHud,
            SymptomCategory::FlickerOrShimmer,
            SymptomCategory::StutterOrPacing,
            SymptomCategory::CrashOrGpuHang,
        ],
        rebuilds_shaders: false,
        min_gpu_family: Some(9),
        max_gpu_family: None,
        active_match: SoakActiveMatch::Exact("redstone"),
    },
    SoakDefault {
        id: "fg-spacing",
        key: "HAYT_METALFX_FG_SPACING",
        title: "Frame generation present pacing",
        symptom_hint: "Disable FG present spacing if motion feels uneven or jittery on your display.",
        rollback_value: "0",
        since_version: "0.2.1",
        symptoms: &[
            SymptomCategory::StutterOrPacing,
            SymptomCategory::FrameGenOrHud,
        ],
        rebuilds_shaders: false,
        min_gpu_family: None,
        max_gpu_family: None,
        active_match: SoakActiveMatch::NonZero,
    },
    SoakDefault {
        id: "lazy-residency",
        key: "HAYT_METAL_LAZY_RESIDENCY",
        title: "Lazy Metal residency commits",
        symptom_hint: "Disable lazy residency if textures briefly turn black or Metal reports GPU page faults.",
        rollback_value: "0",
        since_version: "0.2.0",
        symptoms: &[
            SymptomCategory::WaterOrGeometry,
            SymptomCategory::CrashOrGpuHang,
            SymptomCategory::MemoryOrOom,
        ],
        rebuilds_shaders: false,
        min_gpu_family: None,
        max_gpu_family: None,
        active_match: SoakActiveMatch::NonZero,
    },
    SoakDefault {
        id: "mtl4-cmd",
        key: "HAYT_METAL4_CMD",
        title: "Metal 4 command queues",
        symptom_hint: "Fall back to Metal 3 command queues if you hit Metal 4 timeouts, hangs, or driver faults.",
        rollback_value: "0",
        since_version: "0.2.0",
        symptoms: &[
            SymptomCategory::CrashOrGpuHang,
            SymptomCategory::FlickerOrShimmer,
            SymptomCategory::StutterOrPacing,
        ],
        rebuilds_shaders: false,
        min_gpu_family: None,
        max_gpu_family: None,
        active_match: SoakActiveMatch::NonZero,
    },
    SoakDefault {
        id: "fg-off",
        key: "HAYT_METALFX_FG",
        title: "Disable frame generation",
        symptom_hint: "Turn Frame Generation off to test whether visual artifacts or pacing issues come from FG vs base rendering.",
        rollback_value: "0",
        since_version: "0.2.0",
        symptoms: &[
            SymptomCategory::FrameGenOrHud,
            SymptomCategory::StutterOrPacing,
        ],
        rebuilds_shaders: false,
        min_gpu_family: None,
        max_gpu_family: None,
        active_match: SoakActiveMatch::AnyActiveFg,
    },
];

/// Capture current resolved values of every soaking key for `last_known_good` diffing.
pub fn soak_snapshot_from(resolved: &ResolvedConfig) -> BTreeMap<String, String> {
    let mut snap = BTreeMap::new();
    for soak in SOAKING_DEFAULTS {
        snap.insert(soak.key.to_owned(), resolved.get(soak.key).to_owned());
    }
    snap
}

// ---------------------------------------------------------------------------
// Session log parsing & host health
// ---------------------------------------------------------------------------

/// Folded host-health observations (from `hayt doctor`) included in triage.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostHealthSnapshot {
    pub hayt_version: String,
    pub git_short_sha: Option<String>,
    pub low_power_mode: Option<bool>,
    pub chromium_gpu_helpers: Vec<String>,
    pub mast_version: Option<String>,
    pub mast_needs_upgrade: bool,
    pub recommended_mast_version: Option<String>,
}

/// Synchronized visual snap marker parsed from session output (`hayt-snap: ...`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapMarker {
    pub id: String,
    pub frame: Option<u64>,
    pub frames: Option<u32>,
    pub fps: Option<f64>,
    pub gpu_errors: Option<u32>,
}

/// Summary of local visual snap bursts captured during a session.
/// `snap_dir_local` stays strictly local and is never emitted to GitHub issues.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SnapSessionSummary {
    pub snap_dir_local: String,
    pub snap_count: usize,
    pub burst_count: usize,
    pub worst_blink_tile: Option<f64>,
    pub min_ssim: Option<f64>,
}

/// Structured summary extracted from a Hayt session log (and optional guest crash log).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionLogSummary {
    pub has_log: bool,
    pub manifest_line: Option<String>,
    pub profile: Option<String>,
    pub intent_hash: Option<String>,
    pub effective_hash: Option<String>,
    pub host_summary: Option<String>,
    pub exit_code: Option<i32>,
    pub gpu_errors_max: u32,
    pub mtl4_halted: bool,
    pub mtl4_semaphore_timeout: bool,
    pub mtl4_queue_recovery_limit: bool,
    pub access_revoked: bool,
    pub oom_detected: bool,
    pub shader_cache_error: bool,
    pub redstone_error: bool,
    pub fsr4_fallback: bool,
    pub mast_sigbus: bool,
    pub guest_crash_exception: Option<String>,
    pub ir_misses_total: Option<u32>,
    pub gameplay_windows: u32,
    pub active_gameplay_windows: u32,
    pub hitches_total: u32,
    pub worst_frame_ms: Option<u32>,
    pub worst_gameplay_frame_ms: Option<u32>,
    pub stutter_windows: u32,
    pub pipeline_skips_total: u32,
    pub pipeline_skip_windows: u32,
    pub gameplay_fps_median: Option<f64>,
    pub gameplay_gpu_ms_median: Option<f64>,
    pub redstone_ane_active: bool,
    pub redstone_ane_untested: bool,
    pub redstone_ane_fallbacks: u32,
    pub redstone_ane_busy_total: u32,
    pub snap_markers: Vec<SnapMarker>,
}

/// Strip ANSI SGR escape sequences (`ESC [ <digits/;/:> m`) emitted by colored `tracing` logs.
pub fn strip_ansi_sgr(input: &str) -> String {
    if !input.contains('\x1b') {
        return input.to_owned();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            let mut j = i + 2;
            while j < bytes.len()
                && (bytes[j].is_ascii_digit() || matches!(bytes[j], b';' | b':'))
            {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'm' {
                i = j + 1;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse key-value tokens from `hayt-run: ...` and runtime log lines.
pub fn parse_session_log(
    log_text: &str,
    crash_log_text: Option<&str>,
    exit_code: Option<i32>,
) -> SessionLogSummary {
    let clean_log = strip_ansi_sgr(log_text);
    let mut s = SessionLogSummary {
        has_log: !clean_log.trim().is_empty(),
        exit_code,
        ..Default::default()
    };
    let mut fps_samples: Vec<f64> = Vec::new();
    let mut gpu_ms_samples: Vec<f64> = Vec::new();

    for raw_line in clean_log.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();

        if s.manifest_line.is_none()
            && let Some(idx) = line.find("hayt-run:")
        {
            let manifest = line[idx..].trim().to_owned();
            for tok in manifest.split_whitespace() {
                if let Some((k, v)) = tok.split_once('=') {
                    match k {
                        "profile" => s.profile = Some(v.to_owned()),
                        "intent" => s.intent_hash = Some(v.to_owned()),
                        "effective" => s.effective_hash = Some(v.to_owned()),
                        "host" => s.host_summary = Some(v.to_owned()),
                        _ => {}
                    }
                }
            }
            s.manifest_line = Some(manifest);
        }

        if let Some(n) = extract_u32_kv(line, "gpu_errors=")
            && n > s.gpu_errors_max
        {
            s.gpu_errors_max = n;
        }

        if let Some(n) = extract_u32_kv(line, "ir_misses=") {
            s.ir_misses_total = Some(s.ir_misses_total.map_or(n, |cur| cur.max(n)));
        } else if lower.contains("ir")
            && lower.contains("cache")
            && let Some(n) = extract_u32_kv(line, "misses=")
        {
            s.ir_misses_total = Some(s.ir_misses_total.map_or(n, |cur| cur.max(n)));
        }

        // 5-second gameplay telemetry windows (matches BenchmarkReport.swift)
        if lower.contains("fps=")
            && (lower.contains("gpu=") || lower.contains("gpu_ms=") || lower.contains("frame="))
        {
            s.gameplay_windows = s.gameplay_windows.saturating_add(1);
            if let Some(h) = extract_u32_kv(line, "hitches=") {
                s.hitches_total = s.hitches_total.saturating_add(h);
            }
            let gpu_ms = extract_f64_kv(line, "gpu_ms=").or_else(|| extract_f64_kv(line, "gpu="));
            if gpu_ms.is_some_and(|g| g >= 5.0) {
                s.active_gameplay_windows = s.active_gameplay_windows.saturating_add(1);
                if let Some(fps) = extract_f64_kv(line, "fps=")
                    && fps > 0.0
                {
                    fps_samples.push(fps);
                }
                if let Some(gms) = gpu_ms {
                    gpu_ms_samples.push(gms);
                }
            }
            if let Some(w) = extract_u32_kv(line, "worst_ms=") {
                s.worst_frame_ms = Some(s.worst_frame_ms.map_or(w, |cur| cur.max(w)));
                if gpu_ms.is_some_and(|g| g >= 5.0) {
                    s.worst_gameplay_frame_ms =
                        Some(s.worst_gameplay_frame_ms.map_or(w, |cur| cur.max(w)));
                    if w >= 150 {
                        s.stutter_windows = s.stutter_windows.saturating_add(1);
                    }
                }
            }
            if let Some(sk) = extract_u32_kv(line, "skipped=") {
                s.pipeline_skips_total = s.pipeline_skips_total.saturating_add(sk);
                if sk >= 20 {
                    s.pipeline_skip_windows = s.pipeline_skip_windows.saturating_add(1);
                }
            }
        }

        if lower.contains("halting submissions")
            || lower.contains("fatal gpu fault")
            || lower.contains("repeated gpu timeouts")
        {
            s.mtl4_halted = true;
        }
        if lower.contains("mtl4 semaphore timeout") {
            s.mtl4_semaphore_timeout = true;
            s.mtl4_halted = true;
        }
        if lower.contains("queue recovery limit") {
            s.mtl4_queue_recovery_limit = true;
            s.mtl4_halted = true;
        }
        if lower.contains("macos revoked gpu access")
            || lower.contains("access-revoked")
            || lower.contains("0xc00002b6")
        {
            s.access_revoked = true;
        }
        if lower.contains("host heap is out of memory")
            || lower.contains("tlab_oom")
            || lower.contains("out of memory")
            || lower.contains("jetsam")
        {
            s.oom_detected = true;
        }
        if (lower.contains("binary archive")
            || lower.contains("pipeline archive")
            || lower.contains("mtlbinaryarchive")
            || lower.contains("shader cache"))
            && (lower.contains("corrupt")
                || lower.contains("failed")
                || lower.contains("error")
                || lower.contains("deserialize")
                || lower.contains("invalid"))
        {
            s.shader_cache_error = true;
        }
        if lower.contains("are on the neural engine") {
            s.redstone_ane_active = true;
        }
        if lower.contains("stay on the graphics chip")
            && (lower.contains("not tested")
                || lower.contains("another chip")
                || lower.contains("not there"))
        {
            s.redstone_ane_untested = true;
        }
        if lower.contains("computes on the graphics chip again") {
            s.redstone_ane_fallbacks = s.redstone_ane_fallbacks.saturating_add(1);
        }
        if lower.contains("redstone paced fg")
            && lower.contains("sk=[")
            && let Some(busy) = extract_u32_kv(line, "busy=")
        {
            s.redstone_ane_busy_total = s.redstone_ane_busy_total.saturating_add(busy);
        }
        if lower.contains("redstone")
            && !lower.contains("falling back to gpu redstone")
            && !lower.contains("stay on the graphics chip")
            && !lower.contains("computes on the graphics chip again")
            && !lower.contains("previously failed verification")
            && (lower.contains("failed")
                || lower.contains("error")
                || lower.contains("timeout")
                || lower.contains("unsupported")
                || lower.contains("fell back"))
        {
            s.redstone_error = true;
        }
        if (lower.contains("fsr4") || lower.contains("fsr 4"))
            && (lower.contains("fell back") || lower.contains("fallback") || lower.contains("failed"))
        {
            s.fsr4_fallback = true;
        }
        if lower.contains("sigbus") || lower.contains("exc_bad_access") || lower.contains("bus error")
        {
            s.mast_sigbus = true;
        }
        if s.guest_crash_exception.is_none()
            && let Some(exc) = extract_exception_code(line)
        {
            s.guest_crash_exception = Some(exc);
        }
        if let Some(idx) = line.find("hayt-snap:") {
            let body = line[idx + "hayt-snap:".len()..].trim();
            if let Some(marker) = parse_snap_marker(body) {
                s.snap_markers.push(marker);
            }
        }
    }

    if let Some(crash) = crash_log_text {
        let clean_crash = strip_ansi_sgr(crash);
        for raw_line in clean_crash.lines() {
            let line = raw_line.trim();
            let lower = line.to_ascii_lowercase();
            if lower.contains("out of memory") || lower.contains("host heap") {
                s.oom_detected = true;
            }
            if lower.contains("sigbus") || lower.contains("exc_bad_access") {
                s.mast_sigbus = true;
            }
            if s.guest_crash_exception.is_none()
                && let Some(exc) = extract_exception_code(line)
            {
                s.guest_crash_exception = Some(exc);
            }
        }
    }

    s.gameplay_fps_median = median_f64(&mut fps_samples);
    s.gameplay_gpu_ms_median = median_f64(&mut gpu_ms_samples);
    s
}

fn median_f64(vals: &mut [f64]) -> Option<f64> {
    if vals.is_empty() {
        return None;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let mid = vals.len() / 2;
    if vals.len() % 2 == 1 {
        Some(vals[mid])
    } else {
        Some((vals[mid - 1] + vals[mid]) * 0.5)
    }
}

fn extract_u32_kv(line: &str, prefix: &str) -> Option<u32> {
    let idx = line.find(prefix)?;
    let rest = &line[idx + prefix.len()..];
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<u32>().ok()
    }
}

fn extract_f64_kv(line: &str, prefix: &str) -> Option<f64> {
    let idx = line.find(prefix)?;
    let rest = &line[idx + prefix.len()..];
    let num: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if num.is_empty() {
        None
    } else {
        num.parse::<f64>().ok()
    }
}

fn output_width_px(raw: &str) -> Option<u32> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if s == "4k" || s == "2160p" {
        return Some(3840);
    }
    if s == "1440p" {
        return Some(2560);
    }
    if s == "1080p" {
        return Some(1920);
    }
    if let Some((w, _)) = s.split_once('x') {
        return w.trim().parse::<u32>().ok();
    }
    None
}

fn heavy_settings_active(resolved: &ResolvedConfig) -> Vec<&'static str> {
    let mut active = Vec::new();
    if resolved.get("HAYT_CONSOLE").trim().eq_ignore_ascii_case("series-x") {
        active.push("Series X");
    }
    let rays = resolved.get("HAYT_RAYS").trim();
    if !rays.is_empty() && rays != "0" && !rays.eq_ignore_ascii_case("off") {
        active.push("Ray tracing");
    }
    if resolved.get("HAYT_PRO").trim() == "1" {
        active.push("Pro graphics");
    }
    if resolved.get("HAYT_FULL_REFLECTIONS").trim() == "1" {
        active.push("Full reflections");
    }
    if output_width_px(resolved.get("HAYT_OUTPUT")).is_some_and(|w| w >= 2560) {
        active.push("1440p+ output");
    }
    active
}

fn extract_exception_code(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    if !lower.contains("exception") && !lower.contains("crash") && !lower.contains("fault") {
        return None;
    }
    for tok in line.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | ':')) {
        let t = tok.trim();
        if t.len() == 10
            && (t.starts_with("0xc0") || t.starts_with("0xC0") || t.starts_with("0x80"))
            && t[2..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(t.to_ascii_lowercase());
        }
    }
    None
}

fn parse_snap_marker(body: &str) -> Option<SnapMarker> {
    let mut id = None;
    let mut frame = None;
    let mut frames = None;
    let mut fps = None;
    let mut gpu_errors = None;
    for tok in body.split_whitespace() {
        if let Some((k, v)) = tok.split_once('=') {
            match k {
                "id" => id = Some(v.to_owned()),
                "frame" => frame = v.parse::<u64>().ok(),
                "frames" => frames = v.parse::<u32>().ok(),
                "fps" => fps = v.parse::<f64>().ok(),
                "gpu_errors" => gpu_errors = v.parse::<u32>().ok(),
                _ => {}
            }
        }
    }
    Some(SnapMarker {
        id: id?,
        frame,
        frames,
        fps,
        gpu_errors,
    })
}

// ---------------------------------------------------------------------------
// Diagnosis report & surgical triage engine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FindingSeverity {
    Critical,
    Warning,
    Tip,
}

impl FindingSeverity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::Warning => "warning",
            Self::Tip => "tip",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TriageConfidence {
    Clean,
    Pinpointed,
    Suspected,
    Unclear,
}

impl TriageConfidence {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Pinpointed => "pinpointed",
            Self::Suspected => "suspected",
            Self::Unclear => "unclear",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosisFinding {
    pub id: String,
    pub severity: FindingSeverity,
    pub title: String,
    pub detail: String,
    pub rule: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NonDefaultOverride {
    pub key: String,
    pub value: String,
    pub default_value: String,
    pub source: String,
    pub stale_workaround_version: Option<String>,
    pub risk_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedSinceGood {
    pub key: String,
    pub previous_value: String,
    pub current_value: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TroubleshootCandidate {
    pub id: String,
    pub title: String,
    pub reason: String,
    pub env_overrides: BTreeMap<String, String>,
    pub cli_flags: Vec<String>,
    pub safe_mode: SafeMode,
    pub cache_bypass: bool,
    pub rebuilds_shaders: bool,
    pub requires_confirmation: bool,
    pub confirmation_prompt: Option<String>,
    pub changed_since_last_good: bool,
    pub pinpointed: bool,
}

impl TroubleshootCandidate {
    /// Human-readable CLI retry hint (never includes local paths).
    pub fn cli_retry_hint(&self) -> String {
        if !self.cli_flags.is_empty() && self.env_overrides.is_empty() {
            if self.cli_flags.first().is_some_and(|f| f.starts_with("hayt ")) {
                return self.cli_flags.join(" ");
            }
            return format!("hayt run {} <game.exe>", self.cli_flags.join(" "));
        }
        let mut parts = vec!["hayt".to_owned(), "run".to_owned()];
        parts.extend(self.cli_flags.iter().cloned());
        for (k, v) in &self.env_overrides {
            parts.push("--set".to_owned());
            parts.push(format!("{k}={v}"));
        }
        parts.push("<game.exe>".to_owned());
        parts.join(" ")
    }
}

/// Full triage result shared by CLI text output, CLI `--json`, and Launcher UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosisReport {
    pub confidence: TriageConfidence,
    pub headline: String,
    pub hayt_version: String,
    pub git_short_sha: Option<String>,
    pub host_summary: String,
    pub profile: String,
    pub manifest_line: String,
    pub symptom: Option<SymptomCategory>,
    pub log_summary: SessionLogSummary,
    pub findings: Vec<DiagnosisFinding>,
    pub non_default_overrides: Vec<NonDefaultOverride>,
    pub changed_since_last_good: Vec<ChangedSinceGood>,
    pub candidates: Vec<TroubleshootCandidate>,
    pub snap_summary: Option<SnapSessionSummary>,
}

/// Run the shared diagnostic & troubleshooting engine.
#[allow(clippy::too_many_arguments)]
pub fn analyze_session(
    log_text: &str,
    crash_log_text: Option<&str>,
    exit_code: Option<i32>,
    resolved: &ResolvedConfig,
    host_health: &HostHealthSnapshot,
    workarounds_state: &WorkaroundsFile,
    symptom: Option<SymptomCategory>,
    snap_summary: Option<SnapSessionSummary>,
) -> DiagnosisReport {
    let log_summary = parse_session_log(log_text, crash_log_text, exit_code);
    let mut findings: Vec<DiagnosisFinding> = Vec::new();
    let mut pinpointed_candidates: Vec<TroubleshootCandidate> = Vec::new();
    let mut seen_candidate_ids: BTreeSet<String> = BTreeSet::new();

    let mut push_pinpointed = |cand: TroubleshootCandidate| {
        if seen_candidate_ids.insert(cand.id.clone()) {
            pinpointed_candidates.push(cand);
        }
    };

    // Rule 1: Outdated Mast Framework
    if resolved.host.runtime == WineRuntime::Arm64Mast && host_health.mast_needs_upgrade {
        let cur = host_health.mast_version.as_deref().unwrap_or("unknown");
        let rec = host_health
            .recommended_mast_version
            .as_deref()
            .unwrap_or("latest");
        findings.push(DiagnosisFinding {
            id: "mast-outdated".to_owned(),
            severity: FindingSeverity::Critical,
            title: format!("Mast Framework is outdated (v{cur})"),
            detail: format!(
                "Hayt requires Mast v{rec} or newer for current compatibility and performance fixes."
            ),
            rule: "host:mast-version".to_owned(),
        });
        push_pinpointed(TroubleshootCandidate {
            id: "upgrade-mast".to_owned(),
            title: format!("Upgrade Mast Framework to v{rec}+"),
            reason: "Outdated Mast Framework detected on this Mac.".to_owned(),
            env_overrides: BTreeMap::new(),
            cli_flags: vec!["hayt install mast".to_owned()],
            safe_mode: SafeMode::Off,
            cache_bypass: false,
            rebuilds_shaders: false,
            requires_confirmation: false,
            confirmation_prompt: None,
            changed_since_last_good: false,
            pinpointed: true,
        });
    }

    // Rule 2: GPU access revoked or OOM / Jetsam
    if log_summary.oom_detected || log_summary.access_revoked {
        let title = if log_summary.oom_detected {
            "Out-of-memory or host heap exhaustion detected".to_owned()
        } else {
            "macOS revoked GPU access during the session".to_owned()
        };
        let detail = if resolved.host.ram_gb <= 18 {
            format!(
                "This Mac has {} GB unified memory. Lowering the profile to 16gb-safe or disabling ray tracing prevents GPU/host memory exhaustion.",
                resolved.host.ram_gb
            )
        } else {
            "GPU memory pressure or a device reset interrupted presentation. Close heavy browser/GPU apps or reduce lighting/resolution.".to_owned()
        };
        findings.push(DiagnosisFinding {
            id: "memory-or-gpu-revoked".to_owned(),
            severity: FindingSeverity::Critical,
            title,
            detail,
            rule: "log:oom-or-revoked".to_owned(),
        });

        let rays_active = !matches!(resolved.get("HAYT_RAYS").trim(), "" | "0" | "off");
        if resolved.host.ram_gb <= 18 && resolved.profile_name != "16gb-safe" {
            push_pinpointed(TroubleshootCandidate {
                id: "profile-16gb-safe".to_owned(),
                title: "Switch to 16gb-safe profile".to_owned(),
                reason: "Lowest unified-memory footprint for 16-18 GB Macs.".to_owned(),
                env_overrides: BTreeMap::new(),
                cli_flags: vec!["--profile".to_owned(), "16gb-safe".to_owned()],
                safe_mode: SafeMode::Off,
                cache_bypass: false,
                rebuilds_shaders: false,
                requires_confirmation: false,
                confirmation_prompt: None,
                changed_since_last_good: false,
                pinpointed: true,
            });
        } else if rays_active {
            let mut ov = BTreeMap::new();
            ov.insert("HAYT_RAYS".to_owned(), "0".to_owned());
            push_pinpointed(TroubleshootCandidate {
                id: "disable-rays".to_owned(),
                title: "Disable ray tracing (HAYT_RAYS=0)".to_owned(),
                reason: "Reduces GPU memory pressure and acceleration-structure allocations."
                    .to_owned(),
                env_overrides: ov,
                cli_flags: vec!["--rays".to_owned(), "off".to_owned()],
                safe_mode: SafeMode::Off,
                cache_bypass: false,
                rebuilds_shaders: true,
                requires_confirmation: false,
                confirmation_prompt: None,
                changed_since_last_good: false,
                pinpointed: true,
            });
        }
        if resolved.get("HAYT_PIN_TABLES").trim() != "0" {
            let mut ov = BTreeMap::new();
            ov.insert("HAYT_PIN_TABLES".to_owned(), "0".to_owned());
            push_pinpointed(TroubleshootCandidate {
                id: "unpin-descriptor-tables".to_owned(),
                title: "Unpin descriptor tables (HAYT_PIN_TABLES=0)".to_owned(),
                reason: "Frees ~32 MB of wired RAM when macOS or background apps are competing for unified memory.".to_owned(),
                env_overrides: ov,
                cli_flags: Vec::new(),
                safe_mode: SafeMode::Off,
                cache_bypass: false,
                rebuilds_shaders: false,
                requires_confirmation: false,
                confirmation_prompt: None,
                changed_since_last_good: false,
                pinpointed: true,
            });
        }
    }

    // Rule 3: AMD Redstone FG init/runtime failure
    let mut tip_candidates: Vec<TroubleshootCandidate> = Vec::new();
    let fg_is_redstone = resolved
        .get("HAYT_METALFX_FG")
        .trim()
        .eq_ignore_ascii_case("redstone");
    let ane_enabled = !matches!(resolved.get("HAYT_REDSTONE_NEURAL").trim(), "" | "0" | "off");

    if log_summary.redstone_error {
        findings.push(DiagnosisFinding {
            id: "redstone-error".to_owned(),
            severity: FindingSeverity::Warning,
            title: "AMD Redstone frame generation reported an error or fallback".to_owned(),
            detail: "Switch frame generation to Apple MetalFX (HAYT_METALFX_FG=1) without changing other defaults.".to_owned(),
            rule: "log:redstone-error".to_owned(),
        });
        let mut ov = BTreeMap::new();
        ov.insert("HAYT_METALFX_FG".to_owned(), "1".to_owned());
        push_pinpointed(TroubleshootCandidate {
            id: "redstone-to-metalfx".to_owned(),
            title: "Switch FG to Apple MetalFX (HAYT_METALFX_FG=1)".to_owned(),
            reason: "Surgical single-flag fallback from AMD Redstone to MetalFX frame generation."
                .to_owned(),
            env_overrides: ov,
            cli_flags: Vec::new(),
            safe_mode: SafeMode::Off,
            cache_bypass: false,
            rebuilds_shaders: false,
            requires_confirmation: false,
            confirmation_prompt: None,
            changed_since_last_good: false,
            pinpointed: true,
        });
    }

    // Rule 3a: ANE models missing / untested for active resolution or macOS build
    if ane_enabled && log_summary.redstone_ane_untested && !log_summary.redstone_ane_active {
        findings.push(DiagnosisFinding {
            id: "redstone-ane-untested".to_owned(),
            severity: FindingSeverity::Tip,
            title: "AMD Redstone Neural Engine models were not verified for this resolution/macOS build".to_owned(),
            detail: "Redstone stayed on GPU because neural/<WxH>/redstone.json lacked a passing test for this chip and macOS build. Launch via `hayt run` (which auto-prepares models) or run `sh bridge/redstone/neural.sh <redstone-dir> --size <WxH> --seconds 3 --fps 30 --record`.".to_owned(),
            rule: "log:redstone-ane-untested".to_owned(),
        });
    }

    // Rule 3b: ANE repeated late fallbacks or busy cascades -> surgical rollback to GPU Redstone
    if log_summary.redstone_ane_fallbacks >= 2
        || (ane_enabled && log_summary.redstone_ane_busy_total >= 10)
    {
        findings.push(DiagnosisFinding {
            id: "redstone-ane-fallback".to_owned(),
            severity: FindingSeverity::Warning,
            title: format!(
                "AMD Redstone Neural Engine fell back to GPU ({} fallback(s), busy={})",
                log_summary.redstone_ane_fallbacks, log_summary.redstone_ane_busy_total
            ),
            detail: "Disable ANE offload (HAYT_REDSTONE_NEURAL=0 / --fg-ane off) to run Redstone optical flow directly on the GPU while keeping AMD Redstone FG active.".to_owned(),
            rule: "log:redstone-ane-fallback".to_owned(),
        });
        let mut ov = BTreeMap::new();
        ov.insert("HAYT_REDSTONE_NEURAL".to_owned(), "0".to_owned());
        push_pinpointed(TroubleshootCandidate {
            id: "redstone-ane-to-gpu".to_owned(),
            title: "Keep AMD Redstone on GPU (--fg-ane off / HAYT_REDSTONE_NEURAL=0)".to_owned(),
            reason: "Avoids repeated ANE late/busy fallbacks without disabling AMD Redstone FG."
                .to_owned(),
            env_overrides: ov,
            cli_flags: Vec::new(),
            safe_mode: SafeMode::Off,
            cache_bypass: false,
            rebuilds_shaders: false,
            requires_confirmation: false,
            confirmation_prompt: None,
            changed_since_last_good: false,
            pinpointed: true,
        });
    }

    // Rule 3c: GPU-bound Apple 9+ Redstone session -> recommend ANE worker offload (non-pinpointed tip)
    // Only consider active gameplay windows (gpu_ms >= 5.0, matching #147's loading-screen filter).
    if fg_is_redstone
        && !ane_enabled
        && resolved.host.gpu_family >= 9
        && log_summary.active_gameplay_windows >= 3
        && let Some(fps) = log_summary.gameplay_fps_median
        && let Some(gpu_ms) = log_summary.gameplay_gpu_ms_median
        && gpu_ms >= 25.0
        && fps <= 38.0
    {
        findings.push(DiagnosisFinding {
            id: "suggest-redstone-ane".to_owned(),
            severity: FindingSeverity::Tip,
            title: format!(
                "GPU-bound with AMD Redstone (~{fps:.1} fps, {gpu_ms:.1} ms GPU): try Neural Engine offload"
            ),
            detail: "Pass `--fg-ane worker` (or select ANE Worker in the Launcher) to offload Redstone optical-flow and blend networks to the Apple Neural Engine (~23 MB isolated worker, lower host GPU memory on Apple 9/10 Macs, automatic GPU fallback in high-FPS scenes).".to_owned(),
            rule: "perf:suggest-redstone-ane".to_owned(),
        });
        let mut ov = BTreeMap::new();
        ov.insert("HAYT_REDSTONE_NEURAL".to_owned(), "worker".to_owned());
        tip_candidates.push(TroubleshootCandidate {
            id: "enable-redstone-ane-worker".to_owned(),
            title: "Enable AMD Redstone Neural Engine worker (--fg-ane worker)".to_owned(),
            reason: "Frees GPU time and host GPU fallback memory on GPU-bound Apple 9/10 sessions without rebuilding shaders.".to_owned(),
            env_overrides: ov,
            cli_flags: Vec::new(),
            safe_mode: SafeMode::Off,
            cache_bypass: false,
            rebuilds_shaders: false,
            requires_confirmation: false,
            confirmation_prompt: None,
            changed_since_last_good: false,
            pinpointed: false,
        });
    }

    // Rule 3d: High-FPS session with ANE fallbacks -> note GPU Redstone is faster
    if ane_enabled
        && log_summary.redstone_ane_fallbacks > 0
        && let Some(fps) = log_summary.gameplay_fps_median
        && fps >= 52.0
    {
        findings.push(DiagnosisFinding {
            id: "redstone-ane-high-fps".to_owned(),
            severity: FindingSeverity::Tip,
            title: format!(
                "High native frame rate (~{fps:.1} fps): GPU Redstone finishes faster than ANE"
            ),
            detail: "At 52+ native fps, GPU Redstone has lower latency than Core ML/ANE; consider `--fg-ane off` to avoid worker startup overhead.".to_owned(),
            rule: "config:redstone-ane-high-fps".to_owned(),
        });
    }

    // Rule 4: Metal 4 semaphore timeout / queue recovery halt / fatal GPU fault
    if log_summary.mtl4_halted
        || log_summary.mtl4_semaphore_timeout
        || log_summary.mtl4_queue_recovery_limit
    {
        findings.push(DiagnosisFinding {
            id: "mtl4-halt".to_owned(),
            severity: FindingSeverity::Critical,
            title: "Metal 4 command queue halted after GPU fault or timeout".to_owned(),
            detail: if resolved.host.gpu_family <= 8 && resolved.get("HAYT_METAL_BOUNDS") == "0" {
                "Apple family 7/8 (M1/M2) ran with HAYT_METAL_BOUNDS=0; re-enable bounds checks first."
                    .to_owned()
            } else {
                "Test falling back to Metal 3 command queues (HAYT_METAL4_CMD=0) while keeping other defaults.".to_owned()
            },
            rule: "log:mtl4-halt".to_owned(),
        });
        if resolved.host.gpu_family <= 8 && resolved.get("HAYT_METAL_BOUNDS") == "0" {
            let mut ov = BTreeMap::new();
            ov.insert("HAYT_METAL_BOUNDS".to_owned(), "1".to_owned());
            push_pinpointed(TroubleshootCandidate {
                id: "enable-metal-bounds".to_owned(),
                title: "Re-enable converter bounds checks (HAYT_METAL_BOUNDS=1)".to_owned(),
                reason: "Prevents out-of-bounds GPU faults on Apple GPU families 7-8 (M1/M2)."
                    .to_owned(),
                env_overrides: ov,
                cli_flags: Vec::new(),
                safe_mode: SafeMode::Off,
                cache_bypass: false,
                rebuilds_shaders: true,
                requires_confirmation: false,
                confirmation_prompt: None,
                changed_since_last_good: false,
                pinpointed: true,
            });
        } else {
            let mut ov = BTreeMap::new();
            ov.insert("HAYT_METAL4_CMD".to_owned(), "0".to_owned());
            push_pinpointed(TroubleshootCandidate {
                id: "fallback-metal3".to_owned(),
                title: "Fall back to Metal 3 command queues (HAYT_METAL4_CMD=0)".to_owned(),
                reason: "Bypasses Metal 4 command queue timeouts/faults without rebuilding shaders."
                    .to_owned(),
                env_overrides: ov,
                cli_flags: Vec::new(),
                safe_mode: SafeMode::Off,
                cache_bypass: false,
                rebuilds_shaders: false,
                requires_confirmation: false,
                confirmation_prompt: None,
                changed_since_last_good: false,
                pinpointed: true,
            });
        }
    }

    // Rule 5: Pipeline / binary archive cache corruption (always requires confirmation)
    if log_summary.shader_cache_error {
        findings.push(DiagnosisFinding {
            id: "shader-cache-error".to_owned(),
            severity: FindingSeverity::Warning,
            title: "Metal shader or pipeline archive reported a load error".to_owned(),
            detail: "A stale or damaged local pipeline archive can cause glitches or startup faults. Test without the cache (requires confirmation) before resetting it.".to_owned(),
            rule: "log:shader-cache-error".to_owned(),
        });
        let mut ov = BTreeMap::new();
        ov.insert("HAYT_METAL_NO_CACHE".to_owned(), "1".to_owned());
        push_pinpointed(TroubleshootCandidate {
            id: "bypass-cache".to_owned(),
            title: "Test without shader/pipeline cache (--reset-cache)".to_owned(),
            reason: "Isolates stale or corrupted binary archives without deleting your existing cache."
                .to_owned(),
            env_overrides: ov,
            cli_flags: vec!["--reset-cache".to_owned()],
            safe_mode: SafeMode::Off,
            cache_bypass: true,
            rebuilds_shaders: true,
            requires_confirmation: true,
            confirmation_prompt: Some(CACHE_BYPASS_CONFIRMATION.to_owned()),
            changed_since_last_good: false,
            pinpointed: true,
        });
    }

    // Rule 6: Mast guest SIGBUS or unhandled guest exception
    if resolved.host.runtime == WineRuntime::Arm64Mast
        && (log_summary.mast_sigbus || log_summary.guest_crash_exception.is_some())
    {
        let code_note = log_summary
            .guest_crash_exception
            .as_deref()
            .unwrap_or("SIGBUS");
        findings.push(DiagnosisFinding {
            id: "mast-guest-crash".to_owned(),
            severity: FindingSeverity::Critical,
            title: format!("Guest process faulted under Mast ({code_note})"),
            detail: "Retry once with ARM64 Wine CrossArch (--runtime crossarch) to confirm whether this fault is Mast-specific.".to_owned(),
            rule: "log:mast-guest-crash".to_owned(),
        });
        push_pinpointed(TroubleshootCandidate {
            id: "runtime-crossarch".to_owned(),
            title: "Test with ARM64 CrossArch runtime (--runtime crossarch)".to_owned(),
            reason: "Isolates whether the guest crash is specific to the Mast translator."
                .to_owned(),
            env_overrides: BTreeMap::new(),
            cli_flags: vec!["--runtime".to_owned(), "crossarch".to_owned()],
            safe_mode: SafeMode::Off,
            cache_bypass: false,
            rebuilds_shaders: false,
            requires_confirmation: false,
            confirmation_prompt: None,
            changed_since_last_good: false,
            pinpointed: true,
        });
    }

    // Rule 7: Unclassified GPU errors or non-zero exit
    let abnormal_exit = log_summary.exit_code.is_some_and(|c| c != 0);
    if (log_summary.gpu_errors_max > 0 || abnormal_exit) && pinpointed_candidates.is_empty() {
        let detail = if log_summary.gpu_errors_max > 0 {
            format!(
                "Session reported gpu_errors={} without a single pinpointed signature. Try Fast Safe Mode (--safe) next.",
                log_summary.gpu_errors_max
            )
        } else {
            format!(
                "Session exited with code {} without a specific matched signature. Try Fast Safe Mode (--safe) next.",
                log_summary.exit_code.unwrap_or(1)
            )
        };
        findings.push(DiagnosisFinding {
            id: "unclassified-failure".to_owned(),
            severity: FindingSeverity::Warning,
            title: "Session ended abnormally with no single pinpointed cause".to_owned(),
            detail,
            rule: "log:unclassified".to_owned(),
        });
    }

    // Rule 8: Folded host health checks (Bottles / Whisky style)
    if host_health.low_power_mode == Some(true) {
        findings.push(DiagnosisFinding {
            id: "low-power-mode".to_owned(),
            severity: FindingSeverity::Warning,
            title: "macOS Low Power Mode is ON".to_owned(),
            detail: "Low Power Mode throttles Apple Silicon clocks and causes frame pacing stutter. Disable it in System Settings -> Battery.".to_owned(),
            rule: "host:low-power-mode".to_owned(),
        });
    }
    if !host_health.chromium_gpu_helpers.is_empty() {
        let sev = if resolved.host.ram_gb <= 24 {
            FindingSeverity::Warning
        } else {
            FindingSeverity::Tip
        };
        findings.push(DiagnosisFinding {
            id: "chromium-gpu-helpers".to_owned(),
            severity: sev,
            title: format!(
                "{} Chromium GPU helper(s) running",
                host_health.chromium_gpu_helpers.len()
            ),
            detail: format!(
                "Active browser/Electron GPU helpers ({}) compete for unified Metal memory and bandwidth.",
                host_health.chromium_gpu_helpers.join(", ")
            ),
            rule: "host:chromium-gpu".to_owned(),
        });
    }
    if let Some(misses) = log_summary.ir_misses_total
        && misses > 20
    {
        findings.push(DiagnosisFinding {
            id: "cold-shader-cache".to_owned(),
            severity: FindingSeverity::Tip,
            title: format!("Cold shader cache during play ({misses} IR misses)"),
            detail: "Run `hayt prewarm <game.exe>` before playing to eliminate shader-translation stutter.".to_owned(),
            rule: "log:cold-cache".to_owned(),
        });
    }

    // Rule 8b: Sustained in-game pipeline compilation skips
    let auto_pipeline_stalls =
        log_summary.pipeline_skips_total >= 150 || log_summary.pipeline_skip_windows >= 3;
    if auto_pipeline_stalls {
        findings.push(DiagnosisFinding {
            id: "pipeline-compile-skips".to_owned(),
            severity: FindingSeverity::Warning,
            title: format!(
                "In-game pipeline compilation stalls ({} skipped draw(s) across {} window(s))",
                log_summary.pipeline_skips_total, log_summary.pipeline_skip_windows
            ),
            detail: "New Metal pipelines compiled during play. Run Graphics -> Prepare all pipelines (or `hayt prewarm --mode pipelines <game.exe>`) before your next launch to eliminate pipeline hitches.".to_owned(),
            rule: "log:pipeline-skips".to_owned(),
        });
    }

    // Rule 8c: Gameplay frame hitches / stutter
    let auto_stutter = log_summary.hitches_total >= 3 || log_summary.stutter_windows >= 3;
    if auto_stutter {
        let worst_note = log_summary
            .worst_gameplay_frame_ms
            .or(log_summary.worst_frame_ms)
            .map(|ms| format!(", worst {ms} ms"))
            .unwrap_or_default();
        let summary_counts = if log_summary.hitches_total >= 3 && log_summary.stutter_windows > 0 {
            format!(
                "{} hitch(es), {} stutter window(s){worst_note}",
                log_summary.hitches_total, log_summary.stutter_windows
            )
        } else if log_summary.hitches_total >= 3 {
            format!("{} hitch(es){worst_note}", log_summary.hitches_total)
        } else {
            format!("{} stutter window(s){worst_note}", log_summary.stutter_windows)
        };
        findings.push(DiagnosisFinding {
            id: "frame-pacing-stutter".to_owned(),
            severity: FindingSeverity::Warning,
            title: format!("Frequent gameplay frame hitches ({summary_counts})"),
            detail: "Multiple active gameplay windows exceeded 150 ms frame time. Check Low Power Mode, prewarm pipelines, or test frame-generation pacing switches in Troubleshoot.".to_owned(),
            rule: "log:frame-pacing-stutter".to_owned(),
        });
    }

    // Rule 9: Non-default settings diff (RPCS3 CompatBot style)
    let mut non_default_overrides = Vec::new();
    for entry in resolved.entries.values() {
        let is_user_override = matches!(
            entry.source,
            ValueSource::ExplicitEnv | ValueSource::Workaround(_)
        );
        if !is_user_override || is_internal_override_key(&entry.key) {
            continue;
        }
        let default_val = registry_spec(&entry.key)
            .map(|s| s.default_value)
            .unwrap_or("");
        let stale_ver = match &entry.source {
            ValueSource::Workaround(ver)
                if !ver.is_empty()
                    && !host_health.hayt_version.is_empty()
                    && ver != &host_health.hayt_version =>
            {
                Some(ver.clone())
            }
            _ => None,
        };
        let risk_note = if entry.key == "HAYT_RAYS"
            && !matches!(entry.value.trim(), "" | "0" | "off")
            && resolved.host.ram_gb <= 18
        {
            Some("Ray tracing is forced on a <=18 GB Mac and may cause memory pressure.".to_owned())
        } else if entry.key == "HAYT_METAL_BOUNDS"
            && entry.value.trim() == "0"
            && resolved.host.gpu_family <= 8
        {
            Some("Disabling converter bounds checks on Apple 7-8 (M1/M2) risks GPU hangs.".to_owned())
        } else {
            None
        };
        if let Some(ref stale) = stale_ver {
            findings.push(DiagnosisFinding {
                id: format!("stale-workaround-{}", entry.key),
                severity: FindingSeverity::Tip,
                title: format!(
                    "Saved workaround {}={} is from v{stale}",
                    entry.key, entry.value
                ),
                detail: format!(
                    "Consider re-testing default on v{} (`hayt run --no-workarounds ...`).",
                    host_health.hayt_version
                ),
                rule: "config:stale-workaround".to_owned(),
            });
        }
        if let Some(ref risk) = risk_note {
            findings.push(DiagnosisFinding {
                id: format!("risky-override-{}", entry.key),
                severity: FindingSeverity::Warning,
                title: format!("Manual override {}={} carries risk on this Mac", entry.key, entry.value),
                detail: risk.clone(),
                rule: "config:risky-override".to_owned(),
            });
        }
        non_default_overrides.push(NonDefaultOverride {
            key: entry.key.clone(),
            value: entry.value.clone(),
            default_value: default_val.to_owned(),
            source: entry.source.label(),
            stale_workaround_version: stale_ver,
            risk_note,
        });
    }

    // Rule 9b: 16-18 GB unified-memory over-specced settings (e.g. Series X / 1440p+ / RT / Pro)
    let heavy_settings = heavy_settings_active(resolved);
    if resolved.host.ram_gb <= 18 && !heavy_settings.is_empty() {
        findings.push(DiagnosisFinding {
            id: "hardware-ram-overspec".to_owned(),
            severity: FindingSeverity::Warning,
            title: format!("Heavy settings active on a {} GB Mac", resolved.host.ram_gb),
            detail: format!(
                "Active settings ({}) exceed what a {} GB Mac handles smoothly and can drop FPS or run out of memory. Switch to the 16gb-safe profile for the best stability and frame rate.",
                heavy_settings.join(", "),
                resolved.host.ram_gb
            ),
            rule: "hardware:16gb-overspec".to_owned(),
        });
        if seen_candidate_ids.insert("profile-16gb-safe".to_owned()) {
            pinpointed_candidates.push(TroubleshootCandidate {
                id: "profile-16gb-safe".to_owned(),
                title: "Switch to 16 GB Safe profile (--profile 16gb-safe)".to_owned(),
                reason: "Hardware-tuned lowest unified-memory footprint for 16-18 GB Macs.".to_owned(),
                env_overrides: BTreeMap::new(),
                cli_flags: vec!["--profile".to_owned(), "16gb-safe".to_owned()],
                safe_mode: SafeMode::Off,
                cache_bypass: false,
                rebuilds_shaders: false,
                requires_confirmation: false,
                confirmation_prompt: None,
                changed_since_last_good: false,
                pinpointed: true,
            });
        }
        if resolved.get("HAYT_PIN_TABLES").trim() != "0"
            && seen_candidate_ids.insert("unpin-descriptor-tables".to_owned())
        {
            let mut ov = BTreeMap::new();
            ov.insert("HAYT_PIN_TABLES".to_owned(), "0".to_owned());
            tip_candidates.push(TroubleshootCandidate {
                id: "unpin-descriptor-tables".to_owned(),
                title: "Unpin descriptor tables (HAYT_PIN_TABLES=0)".to_owned(),
                reason: "Frees ~32 MB of wired RAM when macOS or background apps are competing for unified memory.".to_owned(),
                env_overrides: ov,
                cli_flags: Vec::new(),
                safe_mode: SafeMode::Off,
                cache_bypass: false,
                rebuilds_shaders: false,
                requires_confirmation: false,
                confirmation_prompt: None,
                changed_since_last_good: false,
                pinpointed: false,
            });
        }
    }

    // Rule 9c: M1/M2 (Apple 7-8) heavy GPU settings on >18 GB Macs
    if resolved.host.gpu_family <= 8 && resolved.host.ram_gb > 18 {
        let mut gpu_heavy: Vec<&'static str> = heavy_settings
            .iter()
            .copied()
            .filter(|s| matches!(*s, "Ray tracing" | "Pro graphics" | "Full reflections"))
            .collect();
        if heavy_settings.contains(&"1440p+ output")
            && (resolved.host.chip_tier == crate::run_config::ChipTier::Base
                || resolved.host.ram_gb <= 24)
        {
            gpu_heavy.push("1440p+ output");
        }
        if !gpu_heavy.is_empty() {
            findings.push(DiagnosisFinding {
                id: "hardware-gpu-overspec".to_owned(),
                severity: FindingSeverity::Warning,
                title: format!(
                    "Heavy graphics settings active on M1/M2 (Apple {})",
                    resolved.host.gpu_family
                ),
                detail: format!(
                    "Active settings ({}) are demanding on Apple {} (M1/M2) GPUs and significantly lower FPS. Switch to Auto (default) for hardware-tuned performance.",
                    gpu_heavy.join(", "),
                    resolved.host.gpu_family
                ),
                rule: "hardware:apple7-8-heavy".to_owned(),
            });
            if seen_candidate_ids.insert("profile-auto-default".to_owned()) {
                pinpointed_candidates.push(TroubleshootCandidate {
                    id: "profile-auto-default".to_owned(),
                    title: "Switch to Auto (default) for M1/M2 (--profile default)".to_owned(),
                    reason: "Restores hardware-tuned M1/M2 defaults without heavy ray-tracing or Pro overrides.".to_owned(),
                    env_overrides: BTreeMap::new(),
                    cli_flags: vec!["--profile".to_owned(), "default".to_owned()],
                    safe_mode: SafeMode::Off,
                    cache_bypass: false,
                    rebuilds_shaders: false,
                    requires_confirmation: false,
                    confirmation_prompt: None,
                    changed_since_last_good: false,
                    pinpointed: true,
                });
            }
        }
    }

    // Rule 10: Last-known-good soak diff (automatic bisect substitute)
    let mut changed_since_last_good = Vec::new();
    let mut changed_keys = BTreeSet::new();
    if let Some(lkg) = &workarounds_state.last_known_good {
        for soak in SOAKING_DEFAULTS {
            if let Some(prev) = lkg.soak_snapshot.get(soak.key) {
                let cur = resolved.get(soak.key);
                if prev != cur && changed_keys.insert(soak.key.to_owned()) {
                    changed_since_last_good.push(ChangedSinceGood {
                        key: soak.key.to_owned(),
                        previous_value: prev.clone(),
                        current_value: cur.to_owned(),
                        title: soak.title.to_owned(),
                    });
                }
            }
        }
        if !changed_since_last_good.is_empty() {
            let names: Vec<&str> = changed_since_last_good
                .iter()
                .map(|c| c.key.as_str())
                .collect();
            findings.push(DiagnosisFinding {
                id: "changed-since-last-good".to_owned(),
                severity: FindingSeverity::Tip,
                title: format!(
                    "{} default(s) changed since your last clean session on v{}",
                    changed_since_last_good.len(),
                    lkg.version
                ),
                detail: format!("Changed soaking defaults: {}", names.join(", ")),
                rule: "history:last-known-good".to_owned(),
            });
        }
    }

    // Assemble ordered candidates:
    // 1. Pinpointed surgical fixes
    // 2. Active soaking defaults matching this Mac (+ optional symptom), boosting changed_since_last_good
    //    and zero-shader-rebuild flags first
    // 3. Fast Safe Mode (--safe) fallback (zero shader rebuild)
    // 4. Full Safe Mode (--safe-full) escalation (requires confirmation)
    let mut candidates = pinpointed_candidates;
    let has_pinpointed = !candidates.is_empty();

    let mut soak_candidates: Vec<TroubleshootCandidate> = Vec::new();
    if ane_enabled
        && resolved.host.gpu_family >= 9
        && symptom.is_none_or(|s| {
            matches!(
                s,
                SymptomCategory::FrameGenOrHud
                    | SymptomCategory::StutterOrPacing
                    | SymptomCategory::MemoryOrOom
            )
        })
        && !candidates
            .iter()
            .any(|c| c.env_overrides.get("HAYT_REDSTONE_NEURAL").map(String::as_str) == Some("0"))
        && seen_candidate_ids.insert("redstone-ane".to_owned())
    {
        let mut ov = BTreeMap::new();
        ov.insert("HAYT_REDSTONE_NEURAL".to_owned(), "0".to_owned());
        soak_candidates.push(TroubleshootCandidate {
            id: "redstone-ane".to_owned(),
            title: "AMD Redstone Neural Engine offload (HAYT_REDSTONE_NEURAL=0)".to_owned(),
            reason: "Disable ANE offload to run Redstone optical flow on the GPU if you see FG pacing hiccups or repeated ANE fallbacks.".to_owned(),
            env_overrides: ov,
            cli_flags: Vec::new(),
            safe_mode: SafeMode::Off,
            cache_bypass: false,
            rebuilds_shaders: false,
            requires_confirmation: false,
            confirmation_prompt: None,
            changed_since_last_good: false,
            pinpointed: false,
        });
    }
    for soak in SOAKING_DEFAULTS {
        if !soak.applies_to(&resolved.host, resolved) {
            continue;
        }
        if let Some(sym) = symptom
            && !soak.symptoms.contains(&sym)
        {
            continue;
        }
        if !seen_candidate_ids.insert(soak.id.to_owned()) {
            continue;
        }
        // Avoid proposing redundant rollback if an identical key=value is already pinpointed.
        if candidates
            .iter()
            .any(|c| c.env_overrides.get(soak.key).map(String::as_str) == Some(soak.rollback_value))
        {
            continue;
        }
        let mut ov = BTreeMap::new();
        ov.insert(soak.key.to_owned(), soak.rollback_value.to_owned());
        let changed = changed_keys.contains(soak.key);
        soak_candidates.push(TroubleshootCandidate {
            id: soak.id.to_owned(),
            title: format!("{} ({}={})", soak.title, soak.key, soak.rollback_value),
            reason: soak.symptom_hint.to_owned(),
            env_overrides: ov,
            cli_flags: Vec::new(),
            safe_mode: SafeMode::Off,
            cache_bypass: false,
            rebuilds_shaders: soak.rebuilds_shaders,
            requires_confirmation: false,
            confirmation_prompt: None,
            changed_since_last_good: changed,
            pinpointed: false,
        });
    }
    soak_candidates.sort_by_key(|c| {
        let matches_stutter = auto_stutter
            && symptom.is_none()
            && SOAKING_DEFAULTS
                .iter()
                .find(|s| s.id == c.id)
                .is_some_and(|s| s.symptoms.contains(&SymptomCategory::StutterOrPacing));
        (!c.changed_since_last_good, !matches_stutter, c.rebuilds_shaders)
    });

    let unclear_failure = (log_summary.gpu_errors_max > 0 || abnormal_exit) && !has_pinpointed;

    let fast_safe = TroubleshootCandidate {
        id: "safe-mode-fast".to_owned(),
        title: "Fast Safe Mode (--safe, no shader rebuild)".to_owned(),
        reason: "Reverts all active runtime/bridge soaking defaults in one shot without recompiling shaders."
            .to_owned(),
        env_overrides: BTreeMap::new(),
        cli_flags: vec!["--safe".to_owned()],
        safe_mode: SafeMode::Fast,
        cache_bypass: false,
        rebuilds_shaders: false,
        requires_confirmation: false,
        confirmation_prompt: None,
        changed_since_last_good: false,
        pinpointed: false,
    };
    let full_safe = TroubleshootCandidate {
        id: "safe-mode-full".to_owned(),
        title: "Full Safe Mode (--safe-full, rebuilds shaders)".to_owned(),
        reason: "Also falls back to Metal 3 and conservative shader codegen (only if Fast Safe Mode did not help)."
            .to_owned(),
        env_overrides: BTreeMap::new(),
        cli_flags: vec!["--safe-full".to_owned()],
        safe_mode: SafeMode::Full,
        cache_bypass: false,
        rebuilds_shaders: true,
        requires_confirmation: true,
        confirmation_prompt: Some(SAFE_FULL_CONFIRMATION.to_owned()),
        changed_since_last_good: false,
        pinpointed: false,
    };

    if unclear_failure {
        candidates.push(fast_safe);
        candidates.extend(soak_candidates);
        candidates.extend(tip_candidates);
        candidates.push(full_safe);
    } else if auto_stutter || auto_pipeline_stalls || has_pinpointed {
        candidates.extend(soak_candidates);
        candidates.extend(tip_candidates);
        candidates.push(fast_safe);
        candidates.push(full_safe);
    } else {
        candidates.extend(tip_candidates);
        candidates.extend(soak_candidates);
        candidates.push(fast_safe);
        candidates.push(full_safe);
    }

    let confidence = if has_pinpointed {
        TriageConfidence::Pinpointed
    } else if unclear_failure {
        TriageConfidence::Unclear
    } else if symptom.is_some()
        || !changed_since_last_good.is_empty()
        || auto_stutter
        || auto_pipeline_stalls
    {
        TriageConfidence::Suspected
    } else {
        TriageConfidence::Clean
    };

    let headline = match confidence {
        TriageConfidence::Pinpointed => {
            if let Some(first) = candidates.first() {
                format!("Pinpointed likely fix: {}", first.title)
            } else {
                "Pinpointed issue from session log".to_owned()
            }
        }
        TriageConfidence::Unclear => {
            "Session failed without a single clear cause; try Fast Safe Mode (--safe).".to_owned()
        }
        TriageConfidence::Suspected => {
            if let Some(sym) = symptom {
                format!(
                    "Session log is clean (0 GPU errors). Top targeted checks for {}:",
                    sym.label()
                )
            } else if auto_stutter {
                let worst = log_summary
                    .worst_gameplay_frame_ms
                    .or(log_summary.worst_frame_ms)
                    .map(|ms| format!(" (worst {ms} ms)"))
                    .unwrap_or_default();
                format!("Frequent gameplay hitches detected{worst}. Top pacing checks:")
            } else if auto_pipeline_stalls {
                format!(
                    "In-game pipeline compilation stalls detected ({} skipped draws). Run Prepare all pipelines before playing.",
                    log_summary.pipeline_skips_total
                )
            } else {
                "Session log is clean; defaults changed since your last clean session.".to_owned()
            }
        }
        TriageConfidence::Clean => {
            if log_summary.has_log {
                "Session log looks clean (0 GPU errors). Pass --symptom <water|flicker|fg|stutter|crash|memory> for guided checks.".to_owned()
            } else {
                "No session log found yet. Pass --symptom <water|flicker|fg|stutter|crash|memory> for guided checks.".to_owned()
            }
        }
    };

    let manifest_line = log_summary
        .manifest_line
        .clone()
        .unwrap_or_else(|| resolved.manifest_line());

    DiagnosisReport {
        confidence,
        headline,
        hayt_version: host_health.hayt_version.clone(),
        git_short_sha: host_health.git_short_sha.clone(),
        host_summary: resolved.host.summary(),
        profile: log_summary
            .profile
            .clone()
            .unwrap_or_else(|| resolved.profile_name.clone()),
        manifest_line,
        symptom,
        log_summary,
        findings,
        non_default_overrides,
        changed_since_last_good,
        candidates,
        snap_summary,
    }
}

impl DiagnosisReport {
    /// Concise 3-5 line automatic triage banner printed by `hayt run` on failure/GPU error.
    pub fn format_exit_banner(&self) -> Option<String> {
        let should_show = matches!(
            self.confidence,
            TriageConfidence::Pinpointed | TriageConfidence::Unclear
        ) || self.log_summary.gpu_errors_max > 0
            || self.log_summary.exit_code.is_some_and(|c| c != 0);
        if !should_show {
            return None;
        }
        let mut out = String::new();
        out.push_str("\nhayt diagnose: ");
        out.push_str(&self.headline);
        out.push('\n');
        for f in self
            .findings
            .iter()
            .filter(|f| matches!(f.severity, FindingSeverity::Critical | FindingSeverity::Warning))
            .take(2)
        {
            out.push_str(&format!(
                "  [{}] {}: {}\n",
                f.severity.as_str(),
                f.title,
                f.detail
            ));
        }
        if let Some(top) = self.candidates.first() {
            out.push_str(&format!("  try: {}\n", top.cli_retry_hint()));
        }
        out.push_str("  details: run `hayt diagnose` (or `hayt diagnose --issue` for a clean-room GitHub report)\n");
        Some(out)
    }

    /// Full human-readable CLI report.
    pub fn format_text(&self) -> String {
        let mut out = String::new();
        out.push_str("Hayt Diagnose\n");
        out.push_str(&format!("  status:   {} ({})\n", self.confidence.as_str(), self.headline));
        out.push_str(&format!("  host:     {}\n", self.host_summary));
        out.push_str(&format!("  profile:  {}\n", self.profile));
        if self.log_summary.has_log {
            out.push_str(&format!(
                "  session:  gpu_errors={} windows={}",
                self.log_summary.gpu_errors_max, self.log_summary.gameplay_windows
            ));
            if let Some(code) = self.log_summary.exit_code {
                out.push_str(&format!(" exit={code}"));
            }
            if self.log_summary.hitches_total > 0 {
                out.push_str(&format!(" hitches={}", self.log_summary.hitches_total));
            }
            if self.log_summary.stutter_windows > 0 {
                out.push_str(&format!(" stutter_windows={}", self.log_summary.stutter_windows));
            }
            if let Some(w) = self.log_summary.worst_gameplay_frame_ms {
                out.push_str(&format!(" worst_gameplay_ms={w}"));
            }
            if self.log_summary.pipeline_skips_total > 0 {
                out.push_str(&format!(" skipped={}", self.log_summary.pipeline_skips_total));
            }
            if let Some(fps) = self.log_summary.gameplay_fps_median {
                out.push_str(&format!(" fps={fps:.1}"));
            }
            if let Some(gms) = self.log_summary.gameplay_gpu_ms_median {
                out.push_str(&format!(" gpu={gms:.1}ms"));
            }
            if self.log_summary.redstone_ane_active {
                out.push_str(" ane=active");
            }
            if self.log_summary.redstone_ane_fallbacks > 0 {
                out.push_str(&format!(" ane_fb={}", self.log_summary.redstone_ane_fallbacks));
            }
            if !self.log_summary.snap_markers.is_empty() {
                out.push_str(&format!(" snaps={}", self.log_summary.snap_markers.len()));
            }
            out.push('\n');
        }
        if !self.findings.is_empty() {
            out.push_str("\nFindings:\n");
            for f in &self.findings {
                out.push_str(&format!(
                    "  [{}] {} - {}\n",
                    f.severity.as_str().to_ascii_uppercase(),
                    f.title,
                    f.detail
                ));
            }
        }
        if !self.non_default_overrides.is_empty() {
            out.push_str("\nNon-default overrides active:\n");
            for o in &self.non_default_overrides {
                let mut extra = String::new();
                if let Some(ver) = &o.stale_workaround_version {
                    extra.push_str(&format!(" [saved on v{ver}]"));
                }
                if let Some(risk) = &o.risk_note {
                    extra.push_str(&format!(" [risk: {risk}]"));
                }
                out.push_str(&format!(
                    "  {}={} (default: '{}', source: {}){}\n",
                    o.key, o.value, o.default_value, o.source, extra
                ));
            }
        }
        if !self.changed_since_last_good.is_empty() {
            out.push_str("\nChanged since last clean session:\n");
            for c in &self.changed_since_last_good {
                out.push_str(&format!(
                    "  {}: {} -> {} ({})\n",
                    c.key, c.previous_value, c.current_value, c.title
                ));
            }
        }
        if !self.candidates.is_empty() {
            out.push_str("\nSuggested next steps (most targeted first):\n");
            for (idx, c) in self.candidates.iter().take(5).enumerate() {
                let mut tags = Vec::new();
                if c.pinpointed {
                    tags.push("pinpointed");
                }
                if c.changed_since_last_good {
                    tags.push("changed-since-good");
                }
                if c.rebuilds_shaders {
                    tags.push("rebuilds-shaders");
                }
                if c.requires_confirmation {
                    tags.push("confirmation-required");
                }
                let tag_str = if tags.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", tags.join(", "))
                };
                out.push_str(&format!("  {}. {}{}\n", idx + 1, c.title, tag_str));
                out.push_str(&format!("     {}\n", c.reason));
                out.push_str(&format!("     cmd: {}\n", c.cli_retry_hint()));
            }
        }
        if let Some(snaps) = &self.snap_summary {
            out.push_str("\nLocal visual snaps (kept strictly on this Mac):\n");
            out.push_str(&format!(
                "  folder: {} ({} PNGs across {} burst(s))\n",
                snaps.snap_dir_local, snaps.snap_count, snaps.burst_count
            ));
            if let Some(blink) = snaps.worst_blink_tile {
                out.push_str(&format!("  temporal blink max tile residual: {blink:.2}\n"));
            }
            if let Some(ssim) = snaps.min_ssim {
                out.push_str(&format!("  adjacent-frame min SSIM: {ssim:.4}\n"));
            }
        }
        out
    }

    /// Stable stdlib-only JSON export consumed by the SwiftUI Launcher.
    pub fn format_json(&self) -> String {
        let mut out = String::from("{\n");
        out.push_str(&format!(
            "  \"confidence\": {},\n",
            json_str(self.confidence.as_str())
        ));
        out.push_str(&format!("  \"headline\": {},\n", json_str(&self.headline)));
        out.push_str(&format!(
            "  \"hayt_version\": {},\n",
            json_str(&self.hayt_version)
        ));
        out.push_str(&format!(
            "  \"git_short_sha\": {},\n",
            opt_json_str(self.git_short_sha.as_deref())
        ));
        out.push_str(&format!(
            "  \"host_summary\": {},\n",
            json_str(&self.host_summary)
        ));
        out.push_str(&format!("  \"profile\": {},\n", json_str(&self.profile)));
        out.push_str(&format!(
            "  \"manifest_line\": {},\n",
            json_str(&self.manifest_line)
        ));
        out.push_str(&format!(
            "  \"symptom\": {},\n",
            opt_json_str(self.symptom.map(SymptomCategory::as_str))
        ));

        // log_summary
        out.push_str("  \"log_summary\": {\n");
        out.push_str(&format!("    \"has_log\": {},\n", self.log_summary.has_log));
        out.push_str(&format!(
            "    \"exit_code\": {},\n",
            self.log_summary
                .exit_code
                .map_or_else(|| "null".to_owned(), |c| c.to_string())
        ));
        out.push_str(&format!(
            "    \"gpu_errors_max\": {},\n",
            self.log_summary.gpu_errors_max
        ));
        out.push_str(&format!(
            "    \"mtl4_halted\": {},\n",
            self.log_summary.mtl4_halted
        ));
        out.push_str(&format!(
            "    \"access_revoked\": {},\n",
            self.log_summary.access_revoked
        ));
        out.push_str(&format!(
            "    \"oom_detected\": {},\n",
            self.log_summary.oom_detected
        ));
        out.push_str(&format!(
            "    \"shader_cache_error\": {},\n",
            self.log_summary.shader_cache_error
        ));
        out.push_str(&format!(
            "    \"redstone_error\": {},\n",
            self.log_summary.redstone_error
        ));
        out.push_str(&format!(
            "    \"mast_sigbus\": {},\n",
            self.log_summary.mast_sigbus
        ));
        out.push_str(&format!(
            "    \"guest_crash_exception\": {},\n",
            opt_json_str(self.log_summary.guest_crash_exception.as_deref())
        ));
        out.push_str(&format!(
            "    \"ir_misses_total\": {},\n",
            self.log_summary
                .ir_misses_total
                .map_or_else(|| "null".to_owned(), |n| n.to_string())
        ));
        out.push_str(&format!(
            "    \"gameplay_windows\": {},\n",
            self.log_summary.gameplay_windows
        ));
        out.push_str(&format!(
            "    \"hitches_total\": {},\n",
            self.log_summary.hitches_total
        ));
        out.push_str(&format!(
            "    \"worst_frame_ms\": {},\n",
            self.log_summary
                .worst_frame_ms
                .map_or_else(|| "null".to_owned(), |n| n.to_string())
        ));
        out.push_str(&format!(
            "    \"worst_gameplay_frame_ms\": {},\n",
            self.log_summary
                .worst_gameplay_frame_ms
                .map_or_else(|| "null".to_owned(), |n| n.to_string())
        ));
        out.push_str(&format!(
            "    \"stutter_windows\": {},\n",
            self.log_summary.stutter_windows
        ));
        out.push_str(&format!(
            "    \"pipeline_skips_total\": {},\n",
            self.log_summary.pipeline_skips_total
        ));
        out.push_str(&format!(
            "    \"pipeline_skip_windows\": {},\n",
            self.log_summary.pipeline_skip_windows
        ));
        out.push_str(&format!(
            "    \"gameplay_fps_median\": {},\n",
            self.log_summary
                .gameplay_fps_median
                .map_or_else(|| "null".to_owned(), |v| format!("{v:.2}"))
        ));
        out.push_str(&format!(
            "    \"gameplay_gpu_ms_median\": {},\n",
            self.log_summary
                .gameplay_gpu_ms_median
                .map_or_else(|| "null".to_owned(), |v| format!("{v:.2}"))
        ));
        out.push_str(&format!(
            "    \"redstone_ane_active\": {},\n",
            self.log_summary.redstone_ane_active
        ));
        out.push_str(&format!(
            "    \"redstone_ane_untested\": {},\n",
            self.log_summary.redstone_ane_untested
        ));
        out.push_str(&format!(
            "    \"redstone_ane_fallbacks\": {},\n",
            self.log_summary.redstone_ane_fallbacks
        ));
        out.push_str(&format!(
            "    \"redstone_ane_busy_total\": {},\n",
            self.log_summary.redstone_ane_busy_total
        ));
        out.push_str(&format!(
            "    \"snap_markers_count\": {}\n",
            self.log_summary.snap_markers.len()
        ));
        out.push_str("  },\n");

        // findings
        out.push_str("  \"findings\": [");
        for (idx, f) in self.findings.iter().enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!(
                "{{\"id\": {}, \"severity\": {}, \"title\": {}, \"detail\": {}, \"rule\": {}}}",
                json_str(&f.id),
                json_str(f.severity.as_str()),
                json_str(&f.title),
                json_str(&f.detail),
                json_str(&f.rule)
            ));
        }
        out.push_str("],\n");

        // non_default_overrides
        out.push_str("  \"non_default_overrides\": [");
        for (idx, o) in self.non_default_overrides.iter().enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!(
                "{{\"key\": {}, \"value\": {}, \"default_value\": {}, \"source\": {}, \"stale_workaround_version\": {}, \"risk_note\": {}}}",
                json_str(&o.key),
                json_str(&o.value),
                json_str(&o.default_value),
                json_str(&o.source),
                opt_json_str(o.stale_workaround_version.as_deref()),
                opt_json_str(o.risk_note.as_deref())
            ));
        }
        out.push_str("],\n");

        // changed_since_last_good
        out.push_str("  \"changed_since_last_good\": [");
        for (idx, c) in self.changed_since_last_good.iter().enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!(
                "{{\"key\": {}, \"previous_value\": {}, \"current_value\": {}, \"title\": {}}}",
                json_str(&c.key),
                json_str(&c.previous_value),
                json_str(&c.current_value),
                json_str(&c.title)
            ));
        }
        out.push_str("],\n");

        // candidates
        out.push_str("  \"candidates\": [");
        for (idx, c) in self.candidates.iter().enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            out.push_str("{\"id\": ");
            out.push_str(&json_str(&c.id));
            out.push_str(", \"title\": ");
            out.push_str(&json_str(&c.title));
            out.push_str(", \"reason\": ");
            out.push_str(&json_str(&c.reason));
            out.push_str(", \"env_overrides\": {");
            for (eidx, (k, v)) in c.env_overrides.iter().enumerate() {
                if eidx > 0 {
                    out.push_str(", ");
                }
                out.push_str(&format!("{}: {}", json_str(k), json_str(v)));
            }
            out.push_str("}, \"cli_flags\": [");
            for (fidx, f) in c.cli_flags.iter().enumerate() {
                if fidx > 0 {
                    out.push_str(", ");
                }
                out.push_str(&json_str(f));
            }
            out.push_str("], \"retry_command\": ");
            out.push_str(&json_str(&c.cli_retry_hint()));
            out.push_str(&format!(
                ", \"safe_mode\": {}, \"cache_bypass\": {}, \"rebuilds_shaders\": {}, \"requires_confirmation\": {}, \"confirmation_prompt\": {}, \"changed_since_last_good\": {}, \"pinpointed\": {}}}",
                json_str(c.safe_mode.as_str()),
                c.cache_bypass,
                c.rebuilds_shaders,
                c.requires_confirmation,
                opt_json_str(c.confirmation_prompt.as_deref()),
                c.changed_since_last_good,
                c.pinpointed
            ));
        }
        out.push_str("],\n");

        // snap_summary (local-only path for Launcher filmstrip; never exported to GitHub issues)
        match &self.snap_summary {
            Some(s) => {
                out.push_str(&format!(
                    "  \"snap_summary\": {{\"snap_dir_local\": {}, \"snap_count\": {}, \"burst_count\": {}, \"worst_blink_tile\": {}, \"min_ssim\": {}}}\n",
                    json_str(&s.snap_dir_local),
                    s.snap_count,
                    s.burst_count,
                    s.worst_blink_tile
                        .map_or_else(|| "null".to_owned(), |v| format!("{v:.3}")),
                    s.min_ssim
                        .map_or_else(|| "null".to_owned(), |v| format!("{v:.4}")),
                ));
            }
            None => out.push_str("  \"snap_summary\": null\n"),
        }
        out.push_str("}\n");
        out
    }
}

fn is_internal_override_key(key: &str) -> bool {
    matches!(
        key,
        "HAYT_PROFILE"
            | "HAYT_REPO_ROOT"
            | "HAYT_WORKAROUNDS_FILE"
            | "HAYT_NO_WORKAROUNDS"
            | "HAYT_VISUAL_SHOT_DIR"
            | "HAYT_VISUAL_SHOT_TRIGGER"
            | "HAYT_VISUAL_SHOT_FG"
            | "HAYT_HOST_CAPS"
            | "HAYT_METAL_CACHE"
    )
}

fn opt_json_str(val: Option<&str>) -> String {
    match val {
        Some(s) => json_str(s),
        None => "null".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Clean-room sanitizer & GitHub issue draft builder
// ---------------------------------------------------------------------------

/// Redact local filesystem paths, local capture files, and long hex runs for clean-room sharing.
pub fn sanitize_clean_room(input: &str) -> String {
    let clean = strip_ansi_sgr(input);
    let mut lines = Vec::new();
    for line in clean.lines() {
        let mut tokens = Vec::new();
        for tok in line.split(' ') {
            tokens.push(sanitize_token(tok));
        }
        lines.push(tokens.join(" "));
    }
    lines.join("\n")
}

fn sanitize_token(tok: &str) -> String {
    if let Some((k, v)) = tok.split_once('=')
        && !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return format!("{k}={}", sanitize_scalar(v));
    }
    sanitize_scalar(tok)
}

fn sanitize_scalar(tok: &str) -> String {
    let leading_trim = tok
        .chars()
        .take_while(|c| matches!(c, '(' | '[' | '"' | '\'' | '`'))
        .count();
    let trailing_trim = tok
        .chars()
        .rev()
        .take_while(|c| matches!(c, ')' | ']' | '"' | '\'' | '`' | ',' | ';' | '.'))
        .count();
    let total_chars = tok.chars().count();
    if leading_trim + trailing_trim >= total_chars {
        return tok.to_owned();
    }
    let prefix: String = tok.chars().take(leading_trim).collect();
    let core: String = tok
        .chars()
        .skip(leading_trim)
        .take(total_chars - leading_trim - trailing_trim)
        .collect();
    let suffix: String = tok
        .chars()
        .skip(total_chars - trailing_trim)
        .collect();

    let lower = core.to_ascii_lowercase();
    let is_local_home = lower.starts_with("/users/")
        || lower.starts_with("/home/")
        || lower.starts_with("/private/var/")
        || (core.len() >= 3
            && core.as_bytes()[0].is_ascii_alphabetic()
            && core.as_bytes()[1] == b':'
            && matches!(core.as_bytes()[2], b'\\' | b'/'));
    if is_local_home {
        return format!("{prefix}<redacted-path>{suffix}");
    }
    if lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".gputrace")
        || lower.ends_with(".dmp")
    {
        return format!("{prefix}<redacted-local-file>{suffix}");
    }
    let hex_part = core.strip_prefix("0x").or_else(|| core.strip_prefix("0X")).unwrap_or(&core);
    if hex_part.len() >= 32 && hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
        return format!("{prefix}<redacted-hex>{suffix}");
    }
    tok.to_owned()
}

/// Build a strictly clean-room, text-only `(title, markdown_body)` issue draft.
pub fn render_clean_room_issue(
    report: &DiagnosisReport,
    symptom: Option<SymptomCategory>,
    confirmed_workaround: Option<&str>,
) -> (String, String) {
    let symptom_label = symptom
        .or(report.symptom)
        .map(SymptomCategory::label)
        .unwrap_or("Session issue");
    let title = if let Some(wa) = confirmed_workaround.filter(|s| !s.trim().is_empty()) {
        format!(
            "[Diagnose] {} on {} (workaround: {})",
            symptom_label,
            report.host_summary,
            sanitize_clean_room(wa.trim())
        )
    } else {
        format!("[Diagnose] {} on {}", symptom_label, report.host_summary)
    };

    let mut lines: Vec<String> = Vec::new();
    lines.push("### Hayt Clean-Room Diagnostic Report (Text Only)".to_owned());
    lines.push(String::new());
    let build_str = match &report.git_short_sha {
        Some(sha) if !sha.is_empty() => format!("v{} ({sha})", report.hayt_version),
        _ => format!("v{}", report.hayt_version),
    };
    lines.push(format!("- **Hayt Build:** {build_str}"));
    lines.push(format!("- **Host:** `{}`", report.host_summary));
    lines.push(format!("- **Profile:** `{}`", report.profile));
    lines.push(format!("- **Symptom:** {symptom_label}"));
    lines.push(format!("- **Triage Status:** `{}`", report.confidence.as_str()));
    if let Some(wa) = confirmed_workaround.filter(|s| !s.trim().is_empty()) {
        lines.push(format!(
            "- **Confirmed Workaround:** `{}`",
            sanitize_clean_room(wa.trim())
        ));
    }

    lines.push(String::new());
    lines.push("### Startup Manifest".to_owned());
    lines.push("```text".to_owned());
    lines.push(sanitize_clean_room(&report.manifest_line));
    lines.push("```".to_owned());

    lines.push(String::new());
    lines.push("### Session Counters".to_owned());
    lines.push(format!(
        "- `gpu_errors_max={}` | `gameplay_windows={}` | `mtl4_halted={}` | `oom_detected={}` | `access_revoked={}`",
        report.log_summary.gpu_errors_max,
        report.log_summary.gameplay_windows,
        report.log_summary.mtl4_halted,
        report.log_summary.oom_detected,
        report.log_summary.access_revoked,
    ));
    if let Some(code) = report.log_summary.exit_code {
        lines.push(format!("- `exit_code={code}`"));
    }
    if let Some(misses) = report.log_summary.ir_misses_total {
        lines.push(format!("- `ir_misses_total={misses}`"));
    }
    if report.log_summary.hitches_total > 0
        || report.log_summary.stutter_windows > 0
        || report.log_summary.pipeline_skips_total > 0
    {
        let mut pacing = Vec::new();
        if report.log_summary.hitches_total > 0 {
            pacing.push(format!("`hitches_total={}`", report.log_summary.hitches_total));
        }
        if report.log_summary.stutter_windows > 0 {
            pacing.push(format!("`stutter_windows={}`", report.log_summary.stutter_windows));
        }
        if let Some(w) = report.log_summary.worst_gameplay_frame_ms {
            pacing.push(format!("`worst_gameplay_frame_ms={w}`"));
        }
        if report.log_summary.pipeline_skips_total > 0 {
            pacing.push(format!(
                "`pipeline_skips_total={}` (`pipeline_skip_windows={}`)",
                report.log_summary.pipeline_skips_total, report.log_summary.pipeline_skip_windows
            ));
        }
        lines.push(format!("- Pacing/pipeline counters: {}", pacing.join(" | ")));
    }
    if let Some(snaps) = &report.snap_summary
        && (snaps.worst_blink_tile.is_some() || snaps.min_ssim.is_some())
    {
        let mut metrics = Vec::new();
        if let Some(b) = snaps.worst_blink_tile {
            metrics.push(format!("worst_blink_tile={b:.2}"));
        }
        if let Some(s) = snaps.min_ssim {
            metrics.push(format!("min_ssim={s:.4}"));
        }
        lines.push(format!(
            "- Local burst-snap numeric check ({} burst(s)): {}",
            snaps.burst_count,
            metrics.join(", ")
        ));
    }

    if !report.findings.is_empty() {
        lines.push(String::new());
        lines.push("### Matched Findings".to_owned());
        for f in &report.findings {
            lines.push(format!(
                "- **[{}]** `{}`: {}",
                f.severity.as_str(),
                f.rule,
                sanitize_clean_room(&f.title)
            ));
        }
    }

    if !report.non_default_overrides.is_empty() {
        lines.push(String::new());
        lines.push("### Active Non-Default Overrides".to_owned());
        for o in &report.non_default_overrides {
            lines.push(format!(
                "- `{}={}` (source: `{}`)",
                o.key,
                sanitize_clean_room(&o.value),
                o.source
            ));
        }
    }

    lines.push(String::new());
    lines.push("### Clean-Room Note".to_owned());
    lines.push("- Text and numeric diagnostics only: zero game files, binaries, shaders, local paths, or screenshots included. Any local snap PNGs stay strictly on this Mac.".to_owned());

    (sanitize_clean_room(&title), sanitize_clean_room(&lines.join("\n")))
}

/// Build a percent-encoded pre-filled GitHub new-issue URL (clamped safely for browser limits).
pub fn github_issue_url(title: &str, body: &str) -> String {
    let clamped_body: String = body.chars().take(5500).collect();
    format!(
        "{GITHUB_NEW_ISSUE_BASE}?title={}&body={}",
        percent_encode(title),
        percent_encode(&clamped_body)
    )
}

// ---------------------------------------------------------------------------
// Active local visual snap session pointer (`active-snap-session.toml`)
// ---------------------------------------------------------------------------

/// Pointer file written while `hayt run --snap` is running so `hayt snap`
/// or the Launcher's "Snap Now" button can trigger burst captures cleanly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveSnapSession {
    pub snap_dir: PathBuf,
    pub trigger_path: PathBuf,
    #[serde(default)]
    pub log_path: Option<PathBuf>,
    #[serde(default)]
    pub manifest: String,
    #[serde(default)]
    pub started_at_unix: u64,
    #[serde(default)]
    pub next_seq: u32,
}

/// Default local snaps root outside the repository (`~/.cache/hayt/snaps`).
pub fn snaps_root_from<F>(get_env: F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<OsString>,
{
    if let Some(xdg) = get_env("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("hayt").join("snaps"));
    }
    get_env("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join(".cache").join("hayt").join("snaps"))
}

pub fn default_snaps_root() -> Option<PathBuf> {
    snaps_root_from(|k| std::env::var_os(k))
}

pub fn active_snap_session_path_from<F>(get_env: F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<OsString>,
{
    if let Some(xdg) = get_env("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("hayt").join("active-snap-session.toml"));
    }
    get_env("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join(".cache").join("hayt").join("active-snap-session.toml"))
}

pub fn default_active_snap_session_path() -> Option<PathBuf> {
    active_snap_session_path_from(|k| std::env::var_os(k))
}

pub fn save_active_snap_session(path: &Path, session: &ActiveSnapSession) -> Result<()> {
    ensure_outside_repo(path)?;
    ensure_outside_repo(&session.snap_dir)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::create_dir_all(&session.snap_dir)?;
    let rendered = toml::to_string_pretty(session).context("serializing active snap session")?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, rendered)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn load_active_snap_session(path: &Path) -> Result<ActiveSnapSession> {
    if !path.is_file() {
        bail!(
            "no active snap session found; launch with `hayt run --snap <game.exe>` first"
        );
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading active snap session {}", path.display()))?;
    let parsed: ActiveSnapSession = toml::from_str(&text)
        .with_context(|| format!("parsing active snap session {}", path.display()))?;
    Ok(parsed)
}

/// Sanitize a snap label to match `bridge/metal/visual-shot.h` rules.
pub fn sanitize_snap_label(raw: &str) -> Result<String> {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .take(64)
        .collect();
    if clean.is_empty() || clean.starts_with('.') || clean.contains("..") {
        bail!("invalid snap label '{raw}' (use letters, digits, '_', or '-')");
    }
    Ok(clean)
}

/// Result of triggering a local visual snap burst.
#[derive(Debug, Clone)]
pub struct SnapTriggerResult {
    pub label: String,
    pub frames: u32,
    pub stride: u32,
    pub snap_dir: PathBuf,
    pub trigger_path: PathBuf,
    pub moment_path: PathBuf,
}

impl SnapTriggerResult {
    pub fn format_json(&self) -> String {
        format!(
            "{{\n  \"label\": {},\n  \"frames\": {},\n  \"stride\": {},\n  \"snap_dir\": {},\n  \"trigger_path\": {},\n  \"moment_path\": {}\n}}\n",
            json_str(&self.label),
            self.frames,
            self.stride,
            json_str(&self.snap_dir.display().to_string()),
            json_str(&self.trigger_path.display().to_string()),
            json_str(&self.moment_path.display().to_string()),
        )
    }
}

/// Write a `visual-shot.h` trigger file and a synchronized sanitized log-moment file.
pub fn trigger_snap_burst(
    session_file: &Path,
    label_override: Option<&str>,
    frames: u32,
    stride: u32,
) -> Result<SnapTriggerResult> {
    let mut session = load_active_snap_session(session_file)?;
    ensure_outside_repo(&session.snap_dir)?;
    let frames = frames.clamp(1, 16);
    let stride = stride.clamp(1, 60);
    let seq = session.next_seq.saturating_add(1);
    let label = match label_override {
        Some(raw) => sanitize_snap_label(raw)?,
        None => format!("snap-{seq:02}"),
    };
    std::fs::create_dir_all(&session.snap_dir)?;

    // Write atomic trigger file read by bridge/metal/visual-shot.h
    let payload = format!("{label} {frames} {stride}\n");
    let tmp_trig = session.trigger_path.with_extension("tmp");
    std::fs::write(&tmp_trig, payload)
        .with_context(|| format!("writing trigger temp file {}", tmp_trig.display()))?;
    std::fs::rename(&tmp_trig, &session.trigger_path)
        .with_context(|| format!("moving trigger file to {}", session.trigger_path.display()))?;

    // Save synchronized sanitized log-moment snapshot beside the burst PNGs
    let moment_path = session.snap_dir.join(format!("{label}-moment.txt"));
    let mut moment = String::new();
    moment.push_str(&format!(
        "hayt-snap: id={label} frames={frames} stride={stride} ts={}\n",
        now_unix()
    ));
    if !session.manifest.is_empty() {
        moment.push_str(&sanitize_clean_room(&session.manifest));
        moment.push('\n');
    }
    if let Some(log_path) = &session.log_path
        && let Ok(text) = std::fs::read_to_string(log_path)
    {
        let lines: Vec<&str> = text.lines().collect();
        let start = lines.len().saturating_sub(60);
        moment.push_str("--- log tail (sanitized) ---\n");
        for line in &lines[start..] {
            moment.push_str(&sanitize_clean_room(line));
            moment.push('\n');
        }
    }
    let _ = std::fs::write(&moment_path, moment);

    session.next_seq = seq;
    let _ = save_active_snap_session(session_file, &session);

    Ok(SnapTriggerResult {
        label,
        frames,
        stride,
        snap_dir: session.snap_dir,
        trigger_path: session.trigger_path,
        moment_path,
    })
}

/// Scan a local snaps root for the most recent snap session summary.
pub fn scan_latest_snap_session(snaps_root: &Path) -> Option<SnapSessionSummary> {
    let entries = std::fs::read_dir(snaps_root).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    let latest = dirs.pop()?;
    let mut pngs = 0usize;
    let mut bursts: BTreeSet<String> = BTreeSet::new();
    if let Ok(files) = std::fs::read_dir(&latest) {
        for f in files.flatten() {
            let p = f.path();
            if p.extension().and_then(|s| s.to_str()) == Some("png") {
                pngs += 1;
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    let base = stem.strip_suffix("-fg").unwrap_or(stem);
                    if let Some((prefix, _)) = base.rsplit_once("-b") {
                        bursts.insert(prefix.to_owned());
                    } else {
                        bursts.insert(base.to_owned());
                    }
                }
            }
        }
    }
    Some(SnapSessionSummary {
        snap_dir_local: latest.display().to_string(),
        snap_count: pngs,
        burst_count: bursts.len(),
        worst_blink_tile: None,
        min_ssim: None,
    })
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 32);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_config::{ResolveInput, resolve};

    fn sample_host(gpu_family: u32, ram_gb: u32, runtime: WineRuntime) -> HostCaps {
        HostCaps {
            gpu_family,
            ram_gb,
            macos_major: 27,
            runtime,
            fsr4_installed: true,
            redstone_installed: gpu_family >= 9,
            ..Default::default()
        }
    }

    fn sample_health() -> HostHealthSnapshot {
        HostHealthSnapshot {
            hayt_version: "0.2.1".to_owned(),
            git_short_sha: Some("5264e784".to_owned()),
            low_power_mode: Some(false),
            chromium_gpu_helpers: Vec::new(),
            mast_version: Some("1.0.40".to_owned()),
            mast_needs_upgrade: false,
            recommended_mast_version: Some("1.0.40".to_owned()),
        }
    }

    #[test]
    fn all_soaking_defaults_exist_in_registry_and_match_shader_cache_flag() {
        assert!(SOAKING_DEFAULTS.len() <= 6);
        for soak in SOAKING_DEFAULTS {
            let spec = registry_spec(soak.key)
                .unwrap_or_else(|| panic!("soak key {} missing from REGISTRY", soak.key));
            assert_eq!(
                soak.rebuilds_shaders, spec.affects_shader_cache,
                "soak {} rebuilds_shaders mismatch",
                soak.key
            );
        }
    }

    #[test]
    fn fast_safe_mode_never_changes_shader_hash_across_apple_families() {
        for gpu_family in [7u32, 8, 9, 10] {
            let host = sample_host(gpu_family, 32, WineRuntime::Arm64Mast);
            let normal = resolve(&ResolveInput {
                host: host.clone(),
                ..Default::default()
            });
            let fast_safe = resolve(&ResolveInput {
                host: host.clone(),
                safe_mode: SafeMode::Fast,
                ..Default::default()
            });
            assert_eq!(
                normal.shader_hash(),
                fast_safe.shader_hash(),
                "Fast Safe Mode must not invalidate shader cache on Apple {gpu_family}"
            );
            assert_eq!(fast_safe.get("HAYT_METAL_CANONICAL_SPANS"), "0");
            assert_eq!(fast_safe.get("HAYT_METAL_LAZY_RESIDENCY"), "0");
            assert_eq!(fast_safe.get("HAYT_METALFX_FG"), "0");

            let full_safe = resolve(&ResolveInput {
                host,
                safe_mode: SafeMode::Full,
                ..Default::default()
            });
            assert_eq!(full_safe.get("HAYT_METAL4_CMD"), "0");
            assert_eq!(full_safe.get("HAYT_METAL_BOUNDS"), "1");
            assert_eq!(full_safe.get("HAYT_NATIVE_ATOMICS"), "0");
        }
    }

    #[test]
    fn workarounds_roundtrip_and_last_known_good_diff() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workarounds.toml");

        let host = sample_host(9, 64, WineRuntime::Arm64Mast);
        let mut wf = WorkaroundsFile::default();
        wf.upsert_workaround(
            "HAYT_METAL_CANONICAL_SPANS".to_owned(),
            "0".to_owned(),
            "0.2.0".to_owned(),
            "water squares".to_owned(),
        );
        let resolved_prev = resolve(&ResolveInput {
            host: host.clone(),
            ..Default::default()
        });
        wf.record_last_known_good("0.2.0", "11112222", &resolved_prev);
        // Simulate that canonical spans was "0" on the previous clean build.
        if let Some(lkg) = wf.last_known_good.as_mut() {
            lkg.soak_snapshot
                .insert("HAYT_METAL_CANONICAL_SPANS".to_owned(), "0".to_owned());
        }
        save_workarounds(&path, &wf).unwrap();

        let loaded = load_workarounds(&path).unwrap();
        assert_eq!(loaded.workarounds.len(), 1);
        assert_eq!(loaded.stale_workarounds("0.2.1").len(), 1);

        // Workarounds apply in run_config::resolve at Layer 4.5.
        let resolved_with_wa = resolve(&ResolveInput {
            host: host.clone(),
            workarounds: loaded.to_override_map(),
            ..Default::default()
        });
        assert_eq!(resolved_with_wa.get("HAYT_METAL_CANONICAL_SPANS"), "0");
        assert_eq!(
            resolved_with_wa.entries["HAYT_METAL_CANONICAL_SPANS"].source,
            ValueSource::Workaround("0.2.0".to_owned())
        );

        // Explicit env overrides saved workarounds.
        let mut env = BTreeMap::new();
        env.insert("HAYT_METAL_CANONICAL_SPANS".to_owned(), "1".to_owned());
        let resolved_explicit = resolve(&ResolveInput {
            host,
            workarounds: loaded.to_override_map(),
            explicit_env: env,
            ..Default::default()
        });
        assert_eq!(resolved_explicit.get("HAYT_METAL_CANONICAL_SPANS"), "1");

        // Last-known-good diff catches HAYT_METAL_CANONICAL_SPANS flip from 0 -> 1.
        let report = analyze_session(
            "hayt-run: profile=default intent=11111111 effective=22222222 | host=apple9/64g/macos27/arm64-mast\n",
            None,
            Some(0),
            &resolved_prev,
            &sample_health(),
            &loaded,
            Some(SymptomCategory::WaterOrGeometry),
            None,
        );
        assert!(report
            .changed_since_last_good
            .iter()
            .any(|c| c.key == "HAYT_METAL_CANONICAL_SPANS"));
        assert!(report.candidates[0].changed_since_last_good);
        assert_eq!(
            report.candidates[0]
                .env_overrides
                .get("HAYT_METAL_CANONICAL_SPANS")
                .map(String::as_str),
            Some("0")
        );
    }

    #[test]
    fn pinpoints_redstone_without_going_nuclear_to_safe_mode() {
        let host = sample_host(9, 64, WineRuntime::Arm64Mast);
        let resolved = resolve(&ResolveInput {
            host,
            ..Default::default()
        });
        let log = "hayt-run: profile=default intent=11111111 effective=22222222 | host=apple9/64g/macos27/arm64-mast\n\
                   hayt_metal: Redstone FG failed to initialize (unsupported size)\n";
        let report = analyze_session(
            log,
            None,
            Some(0),
            &resolved,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(report.confidence, TriageConfidence::Pinpointed);
        assert_eq!(report.candidates[0].id, "redstone-to-metalfx");
        assert_eq!(
            report.candidates[0].env_overrides.get("HAYT_METALFX_FG").map(String::as_str),
            Some("1")
        );
        assert_eq!(report.candidates[0].safe_mode, SafeMode::Off);
    }

    #[test]
    fn pinpoints_mtl4_halt_and_apple7_bounds() {
        let host_a9 = sample_host(9, 32, WineRuntime::Arm64Mast);
        let resolved_a9 = resolve(&ResolveInput {
            host: host_a9,
            ..Default::default()
        });
        let log = "hayt_metal: mtl4 semaphore timeout (10s) in submit; halting submissions\n";
        let r9 = analyze_session(
            log,
            None,
            Some(1),
            &resolved_a9,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(r9.confidence, TriageConfidence::Pinpointed);
        assert_eq!(r9.candidates[0].id, "fallback-metal3");
        assert_eq!(
            r9.candidates[0].env_overrides.get("HAYT_METAL4_CMD").map(String::as_str),
            Some("0")
        );

        let mut env = BTreeMap::new();
        env.insert("HAYT_METAL_BOUNDS".to_owned(), "0".to_owned());
        let resolved_a7 = resolve(&ResolveInput {
            host: sample_host(7, 16, WineRuntime::Arm64Mast),
            explicit_env: env,
            ..Default::default()
        });
        let r7 = analyze_session(
            log,
            None,
            Some(1),
            &resolved_a7,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(r7.candidates[0].id, "enable-metal-bounds");
    }

    #[test]
    fn pinpoints_oom_and_cache_error_requires_confirmation() {
        let resolved_16 = resolve(&ResolveInput {
            host: sample_host(10, 16, WineRuntime::Arm64Mast),
            profile_name: Some("series-s-1080p-rt".to_owned()),
            ..Default::default()
        });
        let oom_log = "XMemAllocDefault: the host heap is out of memory\n";
        let r_oom = analyze_session(
            oom_log,
            None,
            Some(1),
            &resolved_16,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(r_oom.confidence, TriageConfidence::Pinpointed);
        assert_eq!(r_oom.candidates[0].id, "profile-16gb-safe");

        let cache_log = "hayt_metal: MTLBinaryArchive load failed: corrupt binary archive\n";
        let r_cache = analyze_session(
            cache_log,
            None,
            Some(1),
            &resolved_16,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(r_cache.confidence, TriageConfidence::Pinpointed);
        assert_eq!(r_cache.candidates[0].id, "bypass-cache");
        assert!(r_cache.candidates[0].cache_bypass);
        assert!(r_cache.candidates[0].requires_confirmation);
        assert!(r_cache.candidates[0]
            .confirmation_prompt
            .as_deref()
            .is_some_and(|p| p.contains("Are you sure")));
    }

    #[test]
    fn unclear_crash_falls_back_to_fast_safe_mode_and_folds_host_health() {
        let resolved = resolve(&ResolveInput {
            host: sample_host(10, 16, WineRuntime::Arm64Mast),
            ..Default::default()
        });
        let mut health = sample_health();
        health.low_power_mode = Some(true);
        health.chromium_gpu_helpers = vec!["Chrome Helper (GPU)".to_owned()];

        let r = analyze_session(
            "hayt-run: profile=default intent=11111111 effective=22222222\n",
            None,
            Some(139),
            &resolved,
            &health,
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(r.confidence, TriageConfidence::Unclear);
        assert_eq!(r.candidates[0].safe_mode, SafeMode::Fast);
        assert!(r.findings.iter().any(|f| f.id == "low-power-mode"));
        assert!(r.findings.iter().any(|f| f.id == "chromium-gpu-helpers"));
        assert!(r.format_exit_banner().is_some());
    }

    #[test]
    fn clean_room_issue_redacts_paths_hex_and_images_and_encodes_plus() {
        let long_hex = "ab".repeat(20);
        let sample = format!(
            "path=/Users/example/secret.exe win=C:\\Users\\example\\foo.log img=snap-01.png hash={long_hex} delta=+5"
        );
        let clean = sanitize_clean_room(&sample);
        assert!(!clean.contains("example"));
        assert!(!clean.contains("snap-01.png"));
        assert!(!clean.contains(&long_hex));
        assert!(clean.contains("<redacted-local-file>"));
        assert!(clean.contains("<redacted-hex>"));

        let resolved = resolve(&ResolveInput {
            host: sample_host(9, 64, WineRuntime::Arm64Mast),
            ..Default::default()
        });
        let report = analyze_session(
            "hayt-run: profile=default intent=11111111 effective=22222222 | host=apple9/64g/macos27/arm64-mast\n",
            None,
            Some(0),
            &resolved,
            &sample_health(),
            &WorkaroundsFile::default(),
            Some(SymptomCategory::WaterOrGeometry),
            Some(SnapSessionSummary {
                snap_dir_local: "/Users/example/Library/Caches/Hayt/snaps/s1".to_owned(),
                snap_count: 6,
                burst_count: 1,
                worst_blink_tile: Some(14.25),
                min_ssim: Some(0.9812),
            }),
        );
        let (title, body) = render_clean_room_issue(
            &report,
            Some(SymptomCategory::WaterOrGeometry),
            Some("HAYT_METAL_CANONICAL_SPANS=0"),
        );
        assert!(title.contains("HAYT_METAL_CANONICAL_SPANS=0"));
        assert!(body.contains("worst_blink_tile=14.25"));
        assert!(!body.contains("/Users/"));
        assert!(!body.contains("example"));

        let url = github_issue_url("Test + Title", "delta=+1\nline2");
        assert!(url.starts_with(GITHUB_NEW_ISSUE_BASE));
        assert!(url.contains("%2B"));
        assert!(!url.contains('+'));
    }

    #[test]
    fn parses_ansi_colored_tracing_frame_summaries_and_filters_internal_overrides() {
        let ansi_log = "\x1b[2m2026-12-30T20:20:17Z\x1b[0m \x1b[32mINFO\x1b[0m \x1b[2mhayt_gpu::metal\x1b[0m: metal frame summary \x1b[3mframe\x1b[0m\x1b[2m=\x1b[0m100 \x1b[3mfps\x1b[0m\x1b[2m=\x1b[0m30.00 \x1b[3mgpu_ms\x1b[0m\x1b[2m=\x1b[0m0.4 \x1b[3mgpu_errors\x1b[0m\x1b[2m=\x1b[0m0\n\
                        \x1b[2m2026-12-30T20:20:22Z\x1b[0m \x1b[32mINFO\x1b[0m \x1b[2mhayt_gpu::metal\x1b[0m: metal frame summary \x1b[3mframe\x1b[0m\x1b[2m=\x1b[0m250 \x1b[3mfps\x1b[0m\x1b[2m=\x1b[0m29.9 \x1b[3mgpu_ms\x1b[0m\x1b[2m=\x1b[0m0.5 \x1b[3mgpu_errors\x1b[0m\x1b[2m=\x1b[0m3\n";
        let summary = parse_session_log(ansi_log, None, Some(0));
        assert_eq!(summary.gameplay_windows, 2);
        assert_eq!(summary.gpu_errors_max, 3);
        let cleaned = sanitize_clean_room(ansi_log);
        assert!(!cleaned.contains('\x1b'));
        assert!(cleaned.contains("fps=30.00"));

        let mut env = BTreeMap::new();
        env.insert("HAYT_REPO_ROOT".to_owned(), "/tmp/repo".to_owned());
        env.insert("HAYT_WORKAROUNDS_FILE".to_owned(), "/tmp/wa.toml".to_owned());
        env.insert("HAYT_VISUAL_SHOT_DIR".to_owned(), "/tmp/snaps".to_owned());
        env.insert("HAYT_METAL_CANONICAL_SPANS".to_owned(), "0".to_owned());
        let resolved = resolve(&ResolveInput {
            host: sample_host(9, 64, WineRuntime::Arm64Mast),
            explicit_env: env,
            ..Default::default()
        });
        let report = analyze_session(
            ansi_log,
            None,
            Some(0),
            &resolved,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(report.non_default_overrides.len(), 1);
        assert_eq!(report.non_default_overrides[0].key, "HAYT_METAL_CANONICAL_SPANS");
    }

    #[test]
    fn auto_detects_gameplay_hitches_and_pipeline_skips_without_loading_false_positives() {
        let resolved = resolve(&ResolveInput {
            host: sample_host(9, 64, WineRuntime::Arm64Mast),
            ..Default::default()
        });

        // 1. Loading-screen spike (gpu_ms=1.2, worst_ms=256) + single skipped=79 window stays Clean.
        let clean_log = "\
            metal frame summary frame=100 fps=28.7 gpu_ms=1.2 gpu_errors=0 worst_ms=256 hitches=0 skipped=0\n\
            metal frame summary frame=250 fps=30.0 gpu_ms=29.1 gpu_errors=0 worst_ms=56 hitches=0 skipped=79\n\
            metal frame summary frame=400 fps=30.0 gpu_ms=29.8 gpu_errors=0 worst_ms=42 hitches=0 skipped=1\n";
        let clean_report = analyze_session(
            clean_log,
            None,
            Some(0),
            &resolved,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(clean_report.confidence, TriageConfidence::Clean);
        assert_eq!(clean_report.log_summary.worst_frame_ms, Some(256));
        assert_eq!(clean_report.log_summary.worst_gameplay_frame_ms, Some(56));
        assert_eq!(clean_report.log_summary.stutter_windows, 0);
        assert_eq!(clean_report.log_summary.pipeline_skips_total, 80);
        assert_eq!(clean_report.log_summary.pipeline_skip_windows, 1);
        assert!(clean_report.findings.is_empty());

        // 2. Active gameplay hitches (3 windows with gpu_ms>=5 and worst_ms>=150) triggers frame-pacing-stutter.
        let hitch_log = "\
            metal frame summary frame=100 fps=24.0 gpu_ms=22.5 gpu_errors=0 worst_ms=180 hitches=1 skipped=0\n\
            metal frame summary frame=250 fps=25.0 gpu_ms=24.0 gpu_errors=0 worst_ms=210 hitches=1 skipped=0\n\
            metal frame summary frame=400 fps=23.5 gpu_ms=26.1 gpu_errors=0 worst_ms=165 hitches=1 skipped=0\n";
        let hitch_report = analyze_session(
            hitch_log,
            None,
            Some(0),
            &resolved,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(hitch_report.confidence, TriageConfidence::Suspected);
        assert_eq!(hitch_report.log_summary.stutter_windows, 3);
        assert_eq!(hitch_report.log_summary.hitches_total, 3);
        assert_eq!(hitch_report.log_summary.worst_gameplay_frame_ms, Some(210));
        assert!(hitch_report.findings.iter().any(|f| f.id == "frame-pacing-stutter"));
        let first_id = hitch_report.candidates.first().map(|c| c.id.as_str()).unwrap_or("");
        assert!(
            SOAKING_DEFAULTS
                .iter()
                .find(|s| s.id == first_id)
                .is_some_and(|s| s.symptoms.contains(&SymptomCategory::StutterOrPacing)),
            "expected StutterOrPacing candidate first, got {first_id}"
        );

        // 3. Sustained pipeline compilation skips (3 windows >= 20, total 180) triggers pipeline-compile-skips.
        let skip_log = "\
            metal frame summary frame=100 fps=29.5 gpu_ms=25.0 gpu_errors=0 worst_ms=55 hitches=0 skipped=60\n\
            metal frame summary frame=250 fps=29.4 gpu_ms=25.0 gpu_errors=0 worst_ms=58 hitches=0 skipped=60\n\
            metal frame summary frame=400 fps=29.2 gpu_ms=25.0 gpu_errors=0 worst_ms=61 hitches=0 skipped=60\n";
        let skip_report = analyze_session(
            skip_log,
            None,
            Some(0),
            &resolved,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(skip_report.confidence, TriageConfidence::Suspected);
        assert_eq!(skip_report.log_summary.pipeline_skips_total, 180);
        assert_eq!(skip_report.log_summary.pipeline_skip_windows, 3);
        assert!(skip_report.findings.iter().any(|f| f.id == "pipeline-compile-skips"));
    }

    #[test]
    fn flags_overspecced_settings_on_16gb_and_m1_m2_without_false_positives_on_m4_max() {
        // 1. M1 16 GB forcing Series X + 1440p -> hardware-ram-overspec + profile-16gb-safe
        let mut m1_16_env = BTreeMap::new();
        m1_16_env.insert("HAYT_CONSOLE".to_owned(), "series-x".to_owned());
        m1_16_env.insert("HAYT_OUTPUT".to_owned(), "2560x1440".to_owned());
        let m1_16_resolved = resolve(&ResolveInput {
            host: sample_host(7, 16, WineRuntime::Arm64Mast),
            explicit_env: m1_16_env,
            ..Default::default()
        });
        let m1_16_report = analyze_session(
            "",
            None,
            Some(0),
            &m1_16_resolved,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(m1_16_report.confidence, TriageConfidence::Pinpointed);
        assert!(m1_16_report.findings.iter().any(|f| f.id == "hardware-ram-overspec"));
        assert_eq!(
            m1_16_report.candidates.first().map(|c| c.id.as_str()),
            Some("profile-16gb-safe")
        );

        // 2. M1 24 GB forcing Ray tracing -> hardware-gpu-overspec + profile-auto-default
        let mut m1_24_env = BTreeMap::new();
        m1_24_env.insert("HAYT_RAYS".to_owned(), "1".to_owned());
        let m1_24_resolved = resolve(&ResolveInput {
            host: sample_host(7, 24, WineRuntime::Arm64Mast),
            explicit_env: m1_24_env,
            ..Default::default()
        });
        let m1_24_report = analyze_session(
            "",
            None,
            Some(0),
            &m1_24_resolved,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(m1_24_report.confidence, TriageConfidence::Pinpointed);
        assert!(m1_24_report.findings.iter().any(|f| f.id == "hardware-gpu-overspec"));
        assert_eq!(
            m1_24_report.candidates.first().map(|c| c.id.as_str()),
            Some("profile-auto-default")
        );

        // 3. M4 Max 64 GB with Series X + 1440p + RT -> Clean (zero hardware overspec warnings)
        let mut m4_64_env = BTreeMap::new();
        m4_64_env.insert("HAYT_CONSOLE".to_owned(), "series-x".to_owned());
        m4_64_env.insert("HAYT_OUTPUT".to_owned(), "2560x1440".to_owned());
        m4_64_env.insert("HAYT_RAYS".to_owned(), "1".to_owned());
        let m4_64_resolved = resolve(&ResolveInput {
            host: sample_host(9, 64, WineRuntime::Arm64Mast),
            explicit_env: m4_64_env,
            ..Default::default()
        });
        let m4_64_report = analyze_session(
            "",
            None,
            Some(0),
            &m4_64_resolved,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(m4_64_report.confidence, TriageConfidence::Clean);
        assert!(!m4_64_report.findings.iter().any(|f| f.id.starts_with("hardware-")));
    }

    #[test]
    fn diagnose_suggests_redstone_ane_on_gpu_bound_apple9_and_pinpoints_fallbacks() {
        let gpu_bound_log = "\
            hayt_gpu::metal: metal frame summary frame=300 fps=30.00 frame_ms=33.3 gpu_ms=28.2 gpu_errors=0\n\
            hayt_gpu::metal: metal frame summary frame=450 fps=30.00 frame_ms=33.3 gpu_ms=29.1 gpu_errors=0\n\
            hayt_gpu::metal: metal frame summary frame=600 fps=29.90 frame_ms=33.4 gpu_ms=28.6 gpu_errors=0\n";
        let mut rs_env = BTreeMap::new();
        rs_env.insert("HAYT_METALFX_FG".to_owned(), "redstone".to_owned());
        let mut host9 = sample_host(9, 64, WineRuntime::Arm64Mast);
        host9.redstone_installed = true;
        let resolved_gpu = resolve(&ResolveInput {
            host: host9.clone(),
            explicit_env: rs_env.clone(),
            ..Default::default()
        });
        let rep = analyze_session(
            gpu_bound_log,
            None,
            Some(0),
            &resolved_gpu,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(rep.confidence, TriageConfidence::Clean);
        assert!(rep.format_exit_banner().is_none());
        assert!(rep.findings.iter().any(|f| f.rule == "perf:suggest-redstone-ane"));
        assert_eq!(rep.candidates[0].id, "enable-redstone-ane-worker");
        assert_eq!(
            rep.candidates[0].env_overrides.get("HAYT_REDSTONE_NEURAL").map(String::as_str),
            Some("worker")
        );
        assert!((rep.log_summary.gameplay_fps_median.unwrap() - 30.0).abs() < 0.05);
        assert!((rep.log_summary.gameplay_gpu_ms_median.unwrap() - 28.6).abs() < 0.05);

        // Must NOT suggest ANE on Apple 8 or high-FPS (60 fps / 12 ms GPU) or when ANE is already on.
        let mut host8 = sample_host(8, 16, WineRuntime::Arm64Mast);
        host8.redstone_installed = true;
        let resolved_a8 = resolve(&ResolveInput {
            host: host8,
            explicit_env: rs_env.clone(),
            ..Default::default()
        });
        let rep_a8 = analyze_session(
            gpu_bound_log,
            None,
            Some(0),
            &resolved_a8,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert!(!rep_a8.findings.iter().any(|f| f.rule == "perf:suggest-redstone-ane"));

        let fast_log = "\
            hayt_gpu::metal: metal frame summary frame=300 fps=60.00 frame_ms=16.7 gpu_ms=11.5 gpu_errors=0\n\
            hayt_gpu::metal: metal frame summary frame=600 fps=60.00 frame_ms=16.7 gpu_ms=12.0 gpu_errors=0\n\
            hayt_gpu::metal: metal frame summary frame=900 fps=59.90 frame_ms=16.7 gpu_ms=11.8 gpu_errors=0\n";
        let rep_fast = analyze_session(
            fast_log,
            None,
            Some(0),
            &resolved_gpu,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert!(!rep_fast.findings.iter().any(|f| f.rule == "perf:suggest-redstone-ane"));

        // Repeated ANE fallbacks pinpoint surgical rollback to GPU Redstone (not MetalFX).
        let mut ane_env = rs_env.clone();
        ane_env.insert("HAYT_REDSTONE_NEURAL".to_owned(), "worker".to_owned());
        let resolved_ane = resolve(&ResolveInput {
            host: host9.clone(),
            explicit_env: ane_env,
            ..Default::default()
        });
        let fb_log = "\
            hayt_metal: AMD Redstone's networks for 1280x720 are on the Neural Engine, opened in 240 ms\n\
            hayt_metal: AMD Redstone computes on the graphics chip again, for 5 s: late\n\
            hayt_metal: AMD Redstone computes on the graphics chip again, for 10 s: late\n\
            hayt_metal: Redstone paced FG (5 s): mult=2x avg_made=1.00 dropped_late=0 reals=80 sk=[drop=0 snap=0 prev=0 hitch=0 hud=0 busy=2 rst=0 fb=40]\n";
        let rep_fb = analyze_session(
            fb_log,
            None,
            Some(0),
            &resolved_ane,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert_eq!(rep_fb.confidence, TriageConfidence::Pinpointed);
        assert!(rep_fb.log_summary.redstone_ane_active);
        assert_eq!(rep_fb.log_summary.redstone_ane_fallbacks, 2);
        assert_eq!(rep_fb.log_summary.redstone_ane_busy_total, 2);
        assert!(!rep_fb.log_summary.redstone_error);
        assert!(rep_fb.findings.iter().any(|f| f.rule == "log:redstone-ane-fallback"));
        assert_eq!(rep_fb.candidates[0].id, "redstone-ane-to-gpu");
        assert_eq!(
            rep_fb.candidates[0].env_overrides.get("HAYT_REDSTONE_NEURAL").map(String::as_str),
            Some("0")
        );

        // Untested ANE models emit log:redstone-ane-untested without false redstone-error.
        let untested_log = "hayt_metal: AMD Redstone's networks for 1280x720 stay on the graphics chip: Setup has not tested the models yet\n";
        let rep_untested = analyze_session(
            untested_log,
            None,
            Some(0),
            &resolved_ane,
            &sample_health(),
            &WorkaroundsFile::default(),
            Some(SymptomCategory::FrameGenOrHud),
            None,
        );
        assert!(rep_untested.log_summary.redstone_ane_untested);
        assert!(!rep_untested.log_summary.redstone_error);
        assert!(rep_untested.findings.iter().any(|f| f.rule == "log:redstone-ane-untested"));
        assert!(rep_untested.candidates.iter().any(|c| c.id == "redstone-ane"));
        assert!(rep_untested.format_json().contains("\"redstone_ane_untested\": true"));
    }

    #[test]
    fn diagnose_offers_unpin_descriptor_tables_on_memory_pressure() {
        let host = sample_host(10, 16, WineRuntime::Arm64Mast);
        let oom_log = "XMemAllocDefault: the host heap is out of memory\n";
        let resolved_on = resolve(&ResolveInput {
            host: host.clone(),
            ..Default::default()
        });
        assert_eq!(resolved_on.get("HAYT_PIN_TABLES"), "1");
        let rep_on = analyze_session(
            oom_log,
            None,
            Some(1),
            &resolved_on,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        let cand = rep_on
            .candidates
            .iter()
            .find(|c| c.id == "unpin-descriptor-tables")
            .expect("expected unpin-descriptor-tables candidate");
        assert_eq!(
            cand.env_overrides.get("HAYT_PIN_TABLES").map(String::as_str),
            Some("0")
        );

        let mut env_off = BTreeMap::new();
        env_off.insert("HAYT_PIN_TABLES".to_owned(), "0".to_owned());
        let resolved_off = resolve(&ResolveInput {
            host,
            explicit_env: env_off,
            ..Default::default()
        });
        let rep_off = analyze_session(
            oom_log,
            None,
            Some(1),
            &resolved_off,
            &sample_health(),
            &WorkaroundsFile::default(),
            None,
            None,
        );
        assert!(
            !rep_off
                .candidates
                .iter()
                .any(|c| c.id == "unpin-descriptor-tables")
        );
    }
}
