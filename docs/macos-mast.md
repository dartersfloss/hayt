# Running Hayt on Mast Framework

Hayt runs its Windows guest (`hayt-rt.exe`) under the external **Mast Framework** on Apple Silicon with macOS 27+. Automatic selection uses the ARM64EC guest with Mast 1.1.0 or later. Older Mast installations use the x86-64 guest. Mast runs x86-64 title code with either guest, and both use the same Metal and native MBI plugins.

## Guest selection

```sh
./setup.sh
./target/release/hayt doctor
./target/release/hayt config --effective
./target/release/hayt run --dry-run /path/to/title.exe
```

Default setup builds both guests and installs the ARM64EC Rust target, LLVM-MinGW and Microsoft SDK libraries. The ARM64EC build is shared with CrossArch and FEX. For an x86-64-only Mast installation, use `./setup.sh --mast`.

To choose a guest explicitly, select **Mast ARM64EC** or **Mast x86-64** in the launcher, or pass `--runtime mast-arm64ec` or `--runtime mast` to `run` or `prewarm`. ARM64EC requires Mast 1.1.0 or later, which fixes an ARM64EC fault-tracking race. The manifest identifies this guest as `arm64-mast-arm64ec`.

The ARM64EC guest uses the standard Rust/MSVC entry point. Under Mast, Hayt checks whether mimalloc still needs initialization before starting workers. It supplies thread cleanup only when it had to initialize mimalloc itself.

The CLI inspects the selected executable to locate its Mast container for saves and guest caches. Both builds use the same shader format and compiler settings. Changing this selector alone does not invalidate compatible shader entries. Separate containers can have independent cold caches.

## Architecture & Clean-Room Licensing

- **External runtime:** Mast Framework is `AGPL-3.0-only` and is never vendored or redistributed inside Hayt. Users install upstream Mast separately (or via `tools/macos/install-mast.sh`, which verifies `TeamIdentifier=TQK8H7V7RP` and SHA-256 on direct DMG fallback).
- **Clean-room ABI boundary:** `bridge/metal/mast-abi.h` declares only minimal `GPL-3.0-or-later` C ABI structs matching Mast's public MBI ABI v1 layout (`mbi_bridge_entry`).
- **Dual-entry Metal bridge:** `tools/macos/build-metal-bridge.sh` builds a native `arm64` library exporting both Wine's `__wine_unix_call_funcs` and Mast's `mbi_bridge_entry` (`hayt_metal_mast.dll` → `hayt_metal_call`), packaged under `<bridge_dir>/mast-bridges/hayt-metal/`.
- **Native ARM64 helper bridge:** `tools/macos/build-mast-native.sh` builds `crates/hayt-mast-bridge` (`libhayt_native_mast.dylib`), accelerating hot pure-Rust operations (zlib inflate, BCPack decode, hashing, texture walks, DSP convolution, XMA decode) directly in shared guest memory.
- **In-process native calls:** When running under Mast (`HAYT_MAST=1`), `hayt-metal-bridge` calls `hayt_metal_call(code, args)` directly on the same thread instead of going through `ntdll!__wine_unix_call`.
- **Direct-AIR 2.7:** Shaders compile directly from SSA IR to Apple AIR 2.7 (`MTLB` v2.8) with no MSC or GPTK dependency.
- The F9 HUD hides the default Mast runtime badge (showing `CROSSARCH` or `FEX` only for optional Wine runtimes). Toggle it with `F9` or from the `F10` menu.

## Signing & Automatic Detection

Official Mast `1.0.1` helpers (`mast-host-arm-game.app`) are signed with Hardened Runtime without `com.apple.security.cs.disable-library-validation`, so stock `Mast.app` 1.0.1 rejects third-party bridge dylibs signed ad-hoc or with a different Team ID.

Starting in Mast `1.0.3+`, upstream ships dedicated `mast-host-own-game.app` / `mast-host-own.app` helpers with `com.apple.security.cs.disable-library-validation` for `MAST_BRIDGE_FOLDER` plugins while keeping regular game helpers locked down. Hayt scans all `Helpers/mast-host*.app` bundles (including `mast-host-own*.app`) and automatically enables stock `Mast.app` with zero signing needed as soon as those helpers are present. Mast `1.0.3+` also enforces `LOAD_LIBRARY_SEARCH_SYSTEM32` strictly without bundling `msvcp140*` or `vcruntime140_1.dll`, so Hayt automatically falls back to the title folder's copy of `msvcp140*` / `vcruntime140*` only when absent from `System32`.

Hayt handles this automatically with zero manual configuration:

- `./setup.sh` installs Mast and both guests. Use `./setup.sh --mast` to build only the x86-64 guest. The launcher builds with Command Line Tools alone.
- **Automatic Mast `1.1.0+` detection & fast upgrades:** `setup.sh`, `hayt-core::run_config`, `hayt doctor`, and `Hayt.app` detect `com.apple.security.cs.disable-library-validation` automatically so stock `Mast.app` runs with zero signing required. If an older Mast build is installed, `Hayt.app` prompts to upgrade and `./target/release/hayt install mast` (or `tools/macos/install-mast.sh --upgrade-mast-only`) upgrades `Mast.app` in place without rebuilding bridges or touching saves.
- **Automatic Team ID bridge signing & yield default:** When running against a Team-ID-signed local `target/mast/mast.framework`, `tools/macos/build-metal-bridge.sh`, `tools/macos/build-mast-native.sh`, and `hayt-cli` automatically sign Mast bridge libraries to match the installed framework's `TeamIdentifier` (and re-sign stale ad-hoc binaries automatically on launch). `hayt-cli` also defaults `PTHREAD_YIELD_TO_ZERO=0` on launch to avoid macOS `sched_yield()` `DEPRESSPRI` stalls.
- **Manual installer:** Run `./tools/macos/install-mast.sh` directly to install/verify `Mast.app` `1.1.0+`, install minimal Homebrew dependencies (`rustup`, `llvm`, `lld`, `mingw-w64`), build the Mast bridges (no `llvm-mingw` required), set up **FSR 4 v5.3** and **AMD Redstone** (non-fatal fallback to MetalFX if offline), build `x86_64` `hayt-rt.exe`, compile `hayt`, and link `/Applications/Hayt.app`.

## Verify & Launch

```sh
# Check runtime, signing entitlement, and bridge status
./target/release/hayt doctor

# Dry run (prints resolved manifest, drive mapping, and Mast bridge layout)
./target/release/hayt run --runtime mast --dry-run /path/to/title.exe

# Live launch (hardware-adaptive default profile)
./target/release/hayt run --runtime mast --profile default /path/to/title.exe
```

## Drive Layout, Saves & Cache Alignment

Mast maps drives differently than Wine (there is no `Z:` drive):

| Drive / Path | Contents |
|---|---|
| `E:` | Game folder passed via `mast run --in <game_dir>`; guest exe launched as `E:\<exe_name>` (or relative path if `HAYT_GAME_DIR` points to an ancestor directory) |
| `C:\hayt\saves` | Persistent saves and `controls.ini` inside the Mast container (automatically imported by `tools/macos/saves-folder.sh`) |
| `C:\hayt\cache` | Shader translation cache inside the Mast container (aligned with `hayt prewarm` when the Mast container exists) |
| `HAYT_METAL_CACHE` | Host POSIX cache directory shared by `hayt prewarm` and `hayt run --runtime mast` (defaults to `$XDG_CACHE_HOME/hayt/cache` or `~/.cache/hayt/cache`) |

POSIX paths in `HAYT_TITLE_PROFILE`, `HAYT_SHADERS_DIR`, or `HAYT_SHADER_REPLACE_DIR` are automatically rewritten to `E:\...` when inside the game folder (`HAYT_TITLE_PROFILE` outside the game folder is staged to `C:\hayt\title-profile.toml`).
