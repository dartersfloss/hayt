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
MAIN_REPO = "https://github.com/dartersfloss/hayt"
WARMUP_SECONDS = 120.0
MIN_MEASURED_SECONDS = 180.0
NOT_RECORDED = "not recorded"

# The start of each form option; the names the form lists after it are left out here.
STACK_MAST = "Pure ARM64 + Direct Metal - Zero Wine, Zero Rosetta"
STACK_WINE = "Hybrid - Wine (Native ARM64 CrossArch or Rosetta 2) + Direct Metal"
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
MANUAL_FIELDS = ["build_type", "track", "profile", "scene", "ray_tracing"]

RAY_LABELS = {
    "1": "Hardware Metal RT (M3+ ray queries - Full or Indoors)",
    "compute": "Software / Compute BVH RT (default translated compute RT)",
    "0": "RT / BVH Disabled (RT Off / BVH_BUILDER=0)",
}

CONSOLE_LABEL = {"series-x": "Xbox Series X", "series-s": "Xbox Series S"}

HOME_RE = re.compile(r"(?i)(?:/Users/|/home/|[A-Za-z]:\\Users\\)[^/\s\\]+")
MANIFEST_KV_RE = re.compile(r"([a-z_]+)=([^\s|]+)")
HOST_RE = re.compile(r"^apple(\d+)/(\d+)g/macos(\d+)/([a-z0-9_-]+)$")
UPSAMPLE_RE = re.compile(r"^([a-z0-9_-]+)(?:/([a-z0-9_-]+))?$")
GPU_FAMILY_CHIP = {"7": "M1", "8": "M2", "9": "M3/M4", "10": "M5"}


def redact(text: str) -> str:
    return HOME_RE.sub("<home>", text)


def chip_family(chip: str) -> int | None:
    """Apple GPU family number of a chip name: M1 = 7, M2 = 8, M3/M4 = 9, M5 and later = 10."""
    m = re.search(r"M([0-9]+)", chip)
    if not m:
        return None
    n = int(m.group(1))
    return 7 if n == 1 else 8 if n == 2 else 9 if n <= 4 else 10


def _run_text(cmd: list[str], env: dict[str, str] | None = None, timeout: float = 20.0) -> str:
    try:
        out = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, check=False, env=env)
    except (OSError, subprocess.SubprocessError):
        return ""
    return out.stdout.strip() if out.returncode == 0 else ""


def local_mac() -> dict[str, str] | None:
    """This Mac's form hardware fields, read from the system when exporting. No serial, no computer name."""
    model = _run_text(["sysctl", "-n", "hw.model"])
    chip = _run_text(["sysctl", "-n", "machdep.cpu.brand_string"])
    env = dict(os.environ)
    env["LC_ALL"] = "C"
    prof = _run_text(["system_profiler", "SPDisplaysDataType"], env=env, timeout=30.0)
    m = re.search(r"Total Number of Cores\s*:\s*([0-9]+)", prof)
    cores = m.group(1) + "c" if m else ""
    mem = _run_text(["sysctl", "-n", "hw.memsize"])
    ram = f"{int(mem) // 1073741824} GB" if mem.isdigit() and int(mem) > 0 else ""
    version = _run_text(["sw_vers", "-productVersion"])
    build = _run_text(["sw_vers", "-buildVersion"])
    if not (model and chip and cores and ram and version and build):
        return None
    return {"model": model, "chip": chip, "cores": cores, "ram": ram, "macos": version, "build": build}


def mac_line(mac: dict[str, str]) -> str:
    return (
        f"Model: {mac['model']} | Chip: {mac['chip']} | GPU: {mac['cores']} | "
        f"RAM: {mac['ram']} | macOS: {mac['macos']} ({mac['build']})"
    )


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


def _is_ancestor(repo: Path, ancestor: str, descendant: str) -> bool:
    try:
        return (
            subprocess.run(
                ["git", "-C", str(repo), "merge-base", "--is-ancestor", ancestor, descendant],
                capture_output=True,
                timeout=10,
                check=False,
            ).returncode
            == 0
        )
    except (OSError, subprocess.SubprocessError):
        return False


def repo_info(repo: Path | None) -> dict[str, str]:
    """Repo address, short commit, and stock vs custom, from git. Never returns paths.

    A commit that is on upstream/main reports the upstream address and the commit. A plain clone
    of the main repository has no `upstream` remote: its origin/main counts then.
    Any other commit (a fork or a local branch) reports the origin address, the branch
    and the commit.
    """
    info = {"url": NOT_RECORDED, "commit": NOT_RECORDED, "build": NOT_RECORDED, "branch": NOT_RECORDED, "on_upstream": ""}
    if repo is None or _git(repo, "rev-parse", "HEAD") is None:
        return info
    upstream_url = github_url(_git(repo, "remote", "get-url", "upstream") or "")
    origin_url = github_url(_git(repo, "remote", "get-url", "origin") or "")
    main_ref = "upstream/main"
    if not upstream_url and origin_url and origin_url.lower() == MAIN_REPO:
        upstream_url = origin_url
        main_ref = "origin/main"
    sha = _git(repo, "rev-parse", "--short", "HEAD")
    if sha:
        info["commit"] = sha
    branch = _git(repo, "rev-parse", "--abbrev-ref", "HEAD")
    if branch:
        info["branch"] = "detached HEAD" if branch == "HEAD" else branch
    has_upstream_main = _git(repo, "rev-parse", "--verify", "--quiet", f"{main_ref}^{{commit}}") is not None
    on_upstream = bool(sha and has_upstream_main and _is_ancestor(repo, "HEAD", main_ref))
    info["on_upstream"] = "1" if on_upstream else "0"
    if on_upstream:
        info["url"] = upstream_url or NOT_RECORDED
    else:
        info["url"] = origin_url or ""
    status = _git(repo, "status", "--porcelain", "--untracked-files=no")
    if sha and has_upstream_main and status is not None:
        info["build"] = BUILD_STOCK if (on_upstream and status == "") else BUILD_CUSTOM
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


def analyze(log_path: Path, scene: str | None = None) -> dict[str, Any]:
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
    if git["commit"] == NOT_RECORDED:
        source = NOT_RECORDED
    elif git["on_upstream"] == "1":
        source = (
            f"{git['url']} (commit {git['commit']})"
            if git["url"] != NOT_RECORDED
            else f"commit {git['commit']}"
        )
    else:
        parts = []
        if git["url"]:
            parts.append(git["url"])
        if git["branch"] != NOT_RECORDED:
            parts.append(f"branch {git['branch']}")
        parts.append(f"commit {git['commit']}")
        source = parts[0] + " (" + ", ".join(parts[1:]) + ")" if git["url"] else ", ".join(parts)
    fields["source_url"] = source
    if git["build"] == BUILD_STOCK:
        fields["build_type"] = BUILD_STOCK
    elif git["build"] == BUILD_CUSTOM:
        fields["build_type"] = BUILD_CUSTOM
    else:
        fields["build_type"] = NOT_RECORDED

    # Mac: the log records GPU family, memory tier and macOS major only. The rest is read from
    # this Mac when exporting, and only when the log's GPU family fits this Mac's chip (so a log
    # from another Mac is not labelled with this one).
    host = HOST_RE.match(mk.get("host", ""))
    chip_name = NOT_RECORDED
    ram_text = NOT_RECORDED
    if host:
        family, ram, _macos_major, runtime = host.groups()
        ram_text = f"{ram} GB"
        mac = local_mac()
        if mac is not None and chip_family(mac["chip"]) == int(family):
            fields["hardware"] = mac_line(mac)
            chip_name = mac["chip"]
            ram_text = mac["ram"]
        else:
            fields["hardware"] = NOT_RECORDED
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

    fields["scene"] = scene if scene else NOT_RECORDED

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
    scene_text = fields["scene"]
    title = redact(
        f"[Mac Test] Hayt on {chip_name} / {ram_text}: {scene_text} / "
        f"{_fixed(stats['fps_med'], 1)} FPS"
    )
    lines = [f"{k}: {fields[k]}" for k in order]
    return {
        "ok": True,
        "fields": fields,
        "manual": MANUAL_FIELDS,
        "title": title,
        "text": "\n".join(lines) + "\n",
    }


def _fmt_duration(seconds: int) -> str:
    m, s = divmod(seconds, 60)
    if m and s:
        return f"{m} min {s} s"
    if m:
        return f"{m} min"
    return f"{s} s"


def field_lines(result: dict[str, Any]) -> str:
    return result.get("text", "")


def prefilled_url(base: str, values: dict[str, str], title: str | None = None) -> str:
    """Form URL with the fields the form accepts in the address (inputs and textareas only)."""
    query = {"template": "benchmark_report.yml"}
    if title:
        query["title"] = title
    for key in ("project", "source_url", "hardware", "metrics", "stability", "visuals", "notes"):
        if key in values:
            query[key] = values[key]
    return base + "?" + urllib.parse.urlencode(query)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Export a Hayt session log as a text report for the benchmark form.")
    ap.add_argument("log", type=Path, help="Session log from `hayt run` with HAYT_METAL_STATS=1")
    ap.add_argument("--json", action="store_true", help="Emit JSON {ok, fields, manual, title, text}")
    ap.add_argument("--scene", default=None, help="Chosen benchmark scene (a form dropdown option)")
    args = ap.parse_args(argv)

    if not args.log.is_file():
        msg = "No log file there."
        if args.json:
            print(json.dumps({"ok": False, "error": msg}))
        else:
            print(f"hayt bench export: {msg}", file=sys.stderr)
        return 2
    result = analyze(args.log, scene=args.scene)
    if args.json:
        print(json.dumps(result, indent=2))
    elif result["ok"]:
        print(field_lines(result), end="")
    else:
        print(f"hayt bench export: {result['error']}", file=sys.stderr)
    return 0 if result["ok"] else 2


if __name__ == "__main__":
    raise SystemExit(main())
