#!/usr/bin/env python3
"""Turn one Hayt session log (`hayt run` with HAYT_METAL_STATS=1) into a text
benchmark report for the community benchmark site's issue form.

Uses score_log.parse_hayt_log for all log parsing. Text only: the report never
contains a user name, a home folder, a file path, a computer name or a serial.

Refuses a log where frame generation was on, or where less than 3 minutes of
measurement remain after leaving out the first 120 seconds (shader warm-up).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import urllib.parse
from datetime import timedelta
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
import score_log  # noqa: E402

PROJECT = "Hayt (dartersfloss)"
WARMUP_SECONDS = 120.0
MIN_MEASURED_SECONDS = 180.0
NOT_RECORDED = "not recorded"

STACK_MAST = "Pure ARM64 + Direct Metal - Zero Wine, Zero Rosetta (BareMetalVI, shitisix, Rustory VI)"
STACK_WINE = (
    "Hybrid - Wine (Native ARM64 CrossArch or Rosetta 2) + Direct Metal "
    "(WinMac, Florida Driving Sim, HybridMac, MacBox GDK, ZverDVD, Silica)"
)
BUILD_STOCK = "Stock release / unmodified main"
BUILD_CUSTOM = "Custom build (open PRs, local patches, or custom branch)"
FG_OFF = "Frame Generation OFF (preferred - pure native FPS)"

# Scene choices, as the form lists them. The scene is picked by the player when sharing.
SCENES = [
    "Menus / Intro / Cutscene (non-gameplay)",
    "Prologue - Cell / Corridor (light interior)",
    "Prologue - Interior / Rooftop / Street Chase (mixed)",
    "Chapter 1 - Boat & Water Sequence (GPU-heavy exterior)",
    "Open World - Free Roam / Driving / City / Highway (heaviest)",
    "Automated Replay / Headless (e.g., fixed-camera / frame replay)",
]

# Form ids whose values GitHub ignores in a prefilled new-issue link.
MANUAL_FIELDS = ["build_type", "scene", "profile", "ray_tracing"]

RAY_LABELS = {
    "1": "Hardware Metal RT (M3+ ray queries - Full or Indoors)",
    "compute": "Software / Compute BVH RT (default translated compute RT)",
    "0": "Ray tracing off in this run. Form choice: Stock defaults / Not sure (not filled in the link)",
}

CONSOLE_LABEL = {"series-x": "Xbox Series X", "series-s": "Xbox Series S"}

HOME_RE = re.compile(r"(?i)(?:/Users/|/home/|[A-Za-z]:\\Users\\)[^/\s\\]+")
MANIFEST_KV_RE = re.compile(r"([a-z_]+)=([^\s|]+)")
HOST_RE = re.compile(r"^apple(\d+)/(\d+)g/macos(\d+)/([a-z0-9_-]+)$")
UPSAMPLE_RE = re.compile(r"^([a-z0-9_-]+)(?:/([a-z0-9_-]+))?$")
GPU_FAMILY_CHIP = {"7": "M1", "8": "M2", "9": "M3/M4", "10": "M5"}


def redact(text: str) -> str:
    return HOME_RE.sub("<home>", text)


def _git(repo: Path, *args: str) -> str | None:
    try:
        out = subprocess.run(
            ["git", "-C", str(repo), *args],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if out.returncode != 0:
        return None
    return out.stdout.strip()


def github_url(remote: str) -> str | None:
    r = remote.strip()
    if not r:
        return None
    if r.startswith("git@github.com:"):
        r = "https://github.com/" + r[len("git@github.com:"):]
    elif r.startswith("ssh://git@github.com/"):
        r = "https://github.com/" + r[len("ssh://git@github.com/"):]
    if not r.startswith("https://github.com/"):
        return None
    r = re.sub(r"\.git$", "", r.rstrip("/"))
    return r


def repo_info(repo: Path | None) -> dict[str, str]:
    """Repo address, short commit, and stock vs custom, from git. Never returns paths."""
    info = {"url": NOT_RECORDED, "commit": NOT_RECORDED, "build": NOT_RECORDED}
    if repo is None or _git(repo, "rev-parse", "HEAD") is None:
        return info
    url = None
    for name in ("upstream", "origin"):
        url = github_url(_git(repo, "remote", "get-url", name) or "")
        if url:
            break
    if url:
        info["url"] = url
    sha = _git(repo, "rev-parse", "--short", "HEAD")
    if sha:
        info["commit"] = sha
    base_ref = None
    for ref in ("upstream/main", "origin/main"):
        if _git(repo, "rev-parse", "--verify", "--quiet", ref + "^{commit}") is not None:
            base_ref = ref
            break
    status = _git(repo, "status", "--porcelain", "--untracked-files=no")
    if sha and base_ref and status is not None:
        on_main = (
            subprocess.run(
                ["git", "-C", str(repo), "merge-base", "--is-ancestor", "HEAD", base_ref],
                capture_output=True,
                timeout=10,
                check=False,
            ).returncode
            == 0
        )
        clean = status == ""
        info["build"] = BUILD_STOCK if (on_main and clean) else BUILD_CUSTOM
    return info


def _manifest_kv(manifest: str | None) -> dict[str, str]:
    if not manifest:
        return {}
    return dict(MANIFEST_KV_RE.findall(manifest))


def _summary_epoch(r: dict[str, Any]) -> float:
    ts = r.get("ts")
    return ts.timestamp() if ts is not None else 0.0


def slowest_5s(rows: list[dict[str, Any]]) -> float | None:
    """Lowest fps over any 5 seconds or more. None when frames or time are missing."""
    if len(rows) < 2 or any(r.get("frame") is None for r in rows):
        return None
    weights = []
    for i in range(1, len(rows)):
        df = rows[i]["frame"] - rows[i - 1]["frame"]
        if df <= 0 or rows[i]["fps"] <= 0:
            return None
        weights.append(df / rows[i]["fps"])
    if sum(weights) < 5.0:
        return None
    best: float | None = None
    for start in range(len(weights)):
        dur = 0.0
        fps_sum = 0.0
        for end in range(start, len(weights)):
            dur += weights[end]
            fps_sum += rows[end + 1]["fps"]
            if dur >= 5.0:
                avg = fps_sum / (end - start + 1)
                best = avg if best is None else min(best, avg)
                break
    return best


def _fixed(v: float, decimals: int) -> str:
    return f"{v:.{decimals}f}"


def analyze(log_path: Path) -> dict[str, Any]:
    summaries, _cpus, cache_raw = score_log.parse_hayt_log(log_path)
    manifest = cache_raw.get("manifest")
    mk = _manifest_kv(manifest)
    if not summaries:
        return {"ok": False, "error": "This log has no metal frame summary lines (was HAYT_METAL_STATS=1 on?)."}
    if mk.get("fg") == "1":
        return {"ok": False, "error": "This log shows frame generation was on (fg=1). Turn Frame Generation off and run the benchmark again."}

    timed = [r for r in summaries if r.get("ts") is not None]
    if not timed:
        return {"ok": False, "error": "This log has no timestamps on its frame summaries."}
    first_ts = timed[0]["ts"]
    cutoff = first_ts + timedelta(seconds=WARMUP_SECONDS)
    rows = [r for r in timed if r["ts"] >= cutoff]
    if len(rows) < 2:
        return {"ok": False, "error": "Play 5 more minutes: the first 2 minutes are left out and at least 3 minutes of play are needed."}
    last_ts = rows[-1]["ts"]
    measured = (last_ts - cutoff).total_seconds()
    if measured < MIN_MEASURED_SECONDS:
        total = (last_ts - first_ts).total_seconds()
        need = max(1, int(round(WARMUP_SECONDS + MIN_MEASURED_SECONDS - total)))
        return {
            "ok": False,
            "error": f"Play {need} more seconds ({_fmt_duration(need)}) before sharing: the first 2 minutes are left out and at least 3 minutes of play are needed.",
        }

    stats = score_log.summarize_rows(rows, [])
    minutes = measured / 60.0
    slow = slowest_5s(rows)
    fields: dict[str, str] = {}

    fields["project"] = PROJECT

    # Repo address and short commit; stock or custom.
    repo_arg = os.environ.get("HAYT_REPO_ROOT") or os.getcwd()
    git = repo_info(Path(repo_arg))
    if git["url"] != NOT_RECORDED and git["commit"] != NOT_RECORDED:
        source = f"{git['url']} (commit {git['commit']})"
    elif git["commit"] != NOT_RECORDED:
        source = f"commit {git['commit']}"
    else:
        source = NOT_RECORDED
    fields["source_url"] = source
    if git["build"] == BUILD_STOCK:
        fields["build_type"] = BUILD_STOCK
    elif git["build"] == BUILD_CUSTOM:
        fields["build_type"] = BUILD_CUSTOM
    else:
        fields["build_type"] = NOT_RECORDED

    # Mac: the log records GPU family, memory tier and macOS major only. Model, chip name,
    # GPU core count and the macOS build are never logged and are not guessed.
    host = HOST_RE.match(mk.get("host", ""))
    if host:
        family, ram, macos_major, runtime = host.groups()
        chip_hint = GPU_FAMILY_CHIP.get(family, f"Apple GPU family {family}")
        fields["hardware"] = (
            f"Mac model: {NOT_RECORDED} | Chip: {NOT_RECORDED} (Apple GPU family {family}, {chip_hint} class) | "
            f"GPU cores: {NOT_RECORDED} | RAM: {ram} GB | macOS: {macos_major}.x (build {NOT_RECORDED})"
        )
    else:
        runtime = ""
        fields["hardware"] = NOT_RECORDED

    if runtime == "mast":
        fields["track"] = STACK_MAST
    elif runtime in ("crossarch", "fex"):
        fields["track"] = STACK_WINE
    else:
        fields["track"] = NOT_RECORDED

    console = mk.get("console", "")
    fields["profile"] = CONSOLE_LABEL.get(console, NOT_RECORDED)

    fields["scene"] = NOT_RECORDED

    rays = mk.get("rays", "")
    fields["ray_tracing"] = RAY_LABELS.get(rays, RAY_LABELS["0"]) if rays else NOT_RECORDED

    fields["fg_mode"] = FG_OFF if mk.get("fg") == "0" else NOT_RECORDED

    metrics = (
        f"{_fixed(stats['fps_mean'], 1)} avg / {_fixed(stats['fps_med'], 1)} median native FPS "
        f"({_fixed(stats['frame_ms_mean'], 1)} ms frame, {_fixed(stats['gpu_ms_mean'], 1)} ms GPU, "
        f"cpu_gap {_fixed(stats['cpu_gap_ms_med'], 1)} ms, p10 {_fixed(stats['fps_p10'], 1)}, "
        f"slowest 5s {_fixed(slow, 1) if slow is not None else NOT_RECORDED})"
    )
    fields["metrics"] = metrics

    fields["stability"] = (
        f"{minutes:.1f} minutes played; {stats['hitches']} hitches; {stats['gpu_errors']} GPU errors. "
        f"Peak RAM, thermal and power: {NOT_RECORDED}."
    )

    out_res = mk.get("out", "")
    up = UPSAMPLE_RE.match(mk.get("up", ""))
    up_text = NOT_RECORDED
    if up:
        name, mode = up.groups()
        up_text = f"{name} ({mode})" if mode else name
    inner = NOT_RECORDED
    if out_res:
        visuals = f"output {out_res}; inner resolution {inner}; upscaler {up_text}"
    else:
        visuals = f"output resolution {NOT_RECORDED}; inner resolution {inner}; upscaler {up_text}"
    fields["visuals"] = visuals

    fields["notes"] = (
        "Measured with HAYT_METAL_STATS=1 from Hayt's Metal frame summaries. "
        f"Custom flags, peak memory and visual issues: {NOT_RECORDED}."
    )

    order = [
        "project", "source_url", "build_type", "hardware", "track", "profile", "scene",
        "ray_tracing", "fg_mode", "metrics", "stability", "visuals", "notes",
    ]
    fields = {k: redact(fields.get(k, NOT_RECORDED)) for k in order}
    lines = [f"{k}: {fields[k]}" for k in order]
    return {"ok": True, "fields": fields, "manual": MANUAL_FIELDS, "text": "\n".join(lines) + "\n"}


def _fmt_duration(seconds: int) -> str:
    m, s = divmod(seconds, 60)
    if m and s:
        return f"{m} min {s} s"
    if m:
        return f"{m} min"
    return f"{s} s"


def field_lines(result: dict[str, Any]) -> str:
    return result.get("text", "")


def prefilled_url(base: str, values: dict[str, str]) -> str:
    """Form URL with the fields the form accepts in the address (inputs and textareas only)."""
    query = {"template": "benchmark_report.yml"}
    for key in ("project", "source_url", "hardware", "metrics", "stability", "visuals", "notes"):
        if key in values:
            query[key] = values[key]
    return base + "?" + urllib.parse.urlencode(query)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Export a Hayt session log as a text report for the benchmark form.")
    ap.add_argument("log", type=Path, help="Session log from `hayt run` with HAYT_METAL_STATS=1")
    ap.add_argument("--json", action="store_true", help="Emit JSON {ok, fields, manual, text}")
    args = ap.parse_args(argv)

    if not args.log.is_file():
        msg = "No log file there."
        if args.json:
            print(json.dumps({"ok": False, "error": msg}))
        else:
            print(f"hayt bench export: {msg}", file=sys.stderr)
        return 2
    result = analyze(args.log)
    if args.json:
        print(json.dumps(result, indent=2))
    elif result["ok"]:
        print(field_lines(result), end="")
    else:
        print(f"hayt bench export: {result['error']}", file=sys.stderr)
    return 0 if result["ok"] else 2


if __name__ == "__main__":
    raise SystemExit(main())
