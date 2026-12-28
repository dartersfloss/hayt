# Clean-Room Benchmarking & Visual A/B Guide

Hayt includes a pure-stdlib Python 3.11+ benchmarking and visual analysis suite under `tools/bench/`, accessible via `hayt bench <subcommand>`.

## Clean-Room Design (`scenario.jsonl` Protocol)

Hayt ships **zero** third-party benchmark binaries, mod DLLs, track coordinates, or captured screenshots. Instead, `tools/bench/` implements the generic `scenario.jsonl` phase-marker protocol so users can plug in compatible external benchmark packs at runtime:

- Pass `--bench-dir /path/to/pack` or set `HAYT_BENCH_DIR=/path/to/pack`.
- Pass `--game /path/to/title.exe` or set `HAYT_GAME=/path/to/title.exe`.

## Subcommands

```bash
# Run a benchmark track under Hayt (`--runtime`: arm64-crossarch, arm64-fex, or arm64-mast)
hayt bench run --repo . --game /path/to/title.exe --bench-dir /path/to/pack --track <track.toml>
hayt bench run --runtime arm64-mast --repo . --game /path/to/title.exe --bench-dir /path/to/pack --track <track.toml>

# Run with opt-in native Metal visual checkpoint capture (built into bridge/metal/visual-shot.h)
hayt bench run --repo . --game /path/to/title.exe --bench-dir /path/to/pack \
  --track <track.toml> --visual-shots --visual-burst 5 --visual-burst-stride 4

# Score a single run or compare two run directories
hayt bench score /path/to/run-dir
hayt bench score --compare /path/to/run-a /path/to/run-b

# Compare visual checkpoints (SSIM, PSNR, 8x8 tile diff, contact sheets, worst-tile zoom)
hayt bench compare /path/to/run-a /path/to/run-b --out /tmp/visual-diff

# Analyze consecutive-frame burst captures for temporal flicker / blink residuals
hayt bench flicker /path/to/run-dir --out /tmp/flicker-report

# Interleaved A/B PR harness (A -> B -> A -> B, APFS CoW cache clones, manifest & threshold gates)
hayt bench ab --runtime arm64-crossarch --arm-a-ref main --arm-b-ref HEAD --profile bench-seriesx-1440p-nofg --pairs 2
```

## Native Metal Visual Capture (`visual-shot.h`)

`bridge/metal/visual-shot.h` is compiled directly into Hayt's ARM64 Metal bridge and remains completely inactive (zero overhead) unless both `HAYT_VISUAL_SHOT_DIR` and `HAYT_VISUAL_SHOT_TRIGGER` are set to absolute paths.

- Works on both Metal 3 and Metal 4 present paths, including locked or remote SSH sessions where macOS `screencapture` cannot capture windows.
- Supports single-frame and multi-frame burst captures (`<label> <burst_count> <stride>`).
- Verified offline without a title via `sh tools/tests/visual-shot-roundtrip.sh`.

## A/B Integrity & Regression Thresholds

`hayt bench ab` enforces apples-to-apples comparisons:

1. **Pre-flight checks:** Warns when macOS Low Power Mode is active (`pmset -g`) or Chromium GPU helper processes are contending with WindowServer / `CAMetalLayer`.
2. **APFS Copy-on-Write Cache Isolation:** Clones the warm shader/pipeline cache via `cp -cR` per arm so Arm A and Arm B cannot cross-contaminate.
3. **`hayt-run:` Manifest Verification:** Parses the startup manifest from both arms and fails if `host=` or `intent=` hashes diverge (unless `--allow-intent-diff` is explicitly set).
4. **JSON Baseline Regression Gates (`--baseline-json`):** Enforces `max_gpu_errors`, `max_unmap_waits`, `max_hitches`, `min_fps_med`, `min_fps_p5`, and `require_warm_cache`.

## Sharing a Session as a Benchmark Report (`hayt bench export`)

`hayt bench export <session-log> [--json]` turns one `hayt run` log captured with `HAYT_METAL_STATS=1` into a plain-text report matching the community benchmark form: project, repo and short commit, stock or custom build, Mac details recorded by Hayt, stack, console profile, ray tracing, frame generation OFF, fps average and median, frame ms, GPU ms, cpu_gap ms, p10, slowest 5 seconds, minutes played, hitches, GPU errors, output resolution and upscaler. A value the log does not contain is written as `not recorded`.

- The first 120 seconds are left out (shader warm-up). Under 3 minutes left: exits 2 and says how much longer to play.
- A log whose `hayt-run:` manifest has `fg=1` is refused.
- Text only: no user name, home folder, file path, computer name or serial number is included.
- Hardware the log lacks (model, chip, GPU cores, RAM, macOS version and build) is read from this Mac when exporting, only if the log's GPU family matches this Mac's chip; otherwise it stays `not recorded`. Pass `--scene <form option>` to put the chosen scene into the text and the issue title. `--json` prints `{ok, fields, manual, title, text}`; `manual` lists the form's dropdowns (build type, execution stack, console profile, scene, ray tracing) that GitHub does not accept in a prefilled link. The launcher's Session page **Benchmark** card starts a frame-generation-off session and opens the Share result sheet for this command.
