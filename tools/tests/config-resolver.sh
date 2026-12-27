#!/bin/sh
# End-to-end Tier 3 verification of `hayt config` and `hayt doctor`.
set -eu

REPO="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO"

CLI_BIN="${CLI_BIN:-$REPO/target/debug/hayt}"
if [ ! -x "$CLI_BIN" ]; then
    CARGO_INCREMENTAL=0 cargo build -p hayt-cli
fi

# 1. List all 9 declarative profiles.
profiles=$("$CLI_BIN" config profiles)
for p in default 16gb-safe series-s-1080p-rt seriesx-1440p-rt seriesx-1440p-high-rt seriesx-1440p-pro-rt seriesx-4k-rt seriesx-4k-pro-rt bench-seriesx-1440p-nofg; do
    printf '%s\n' "$profiles" | grep -qx "$p" || { echo "missing profile: $p" >&2; exit 1; }
done

# 2. Apple 7 / 16 GB safety clamp & macOS 26 fallback JSON verification.
json_a7=$("$CLI_BIN" config --effective --profile 16gb-safe --host gpu=apple7,ram=16,macos=15,runtime=crossarch,fsr4=0 --format json)
python3 - "$json_a7" <<'PY'
import json, sys
data = json.loads(sys.argv[1])
assert "effective_hash" in data and len(data["effective_hash"]) == 8
assert "intent_hash" in data and len(data["intent_hash"]) == 8
assert data["manifest"].startswith("hayt-run: ")
v = data["env"]
assert v.get("HAYT_RAYS") == "0", f"expected HAYT_RAYS=0 on 16gb-safe, got {v.get('HAYT_RAYS')}"
assert v.get("HAYT_METALFX_FG") == "0", f"expected FG=0 on macOS 15, got {v.get('HAYT_METALFX_FG')}"
assert v.get("HAYT_AGX_FAST_VALU") == "0", f"expected AGX_FAST_VALU=0 on apple7, got {v.get('HAYT_AGX_FAST_VALU')}"
assert v.get("HAYT_DSTORAGE_MEMCACHE_MB") == "256", f"expected 256MB memcache on 16GB, got {v.get('HAYT_DSTORAGE_MEMCACHE_MB')}"
PY
json_m26=$("$CLI_BIN" config --effective --profile 16gb-safe --host gpu=apple7,ram=16,macos=26,runtime=crossarch,fsr4=0 --format json)
python3 - "$json_m26" <<'PY'
import json, sys
data = json.loads(sys.argv[1])
assert any(fb.get("key") == "HAYT_METAL_MTL4_COMPILER" for fb in data.get("fallbacks", [])), data.get("fallbacks")
PY

# 3. Apple 9 / 64 GB / macOS 27 Series X 1440p RT & Pro RT env format.
env_a9=$("$CLI_BIN" config --effective --profile seriesx-1440p-rt --host gpu=apple9,ram=64,macos=27,runtime=crossarch,fsr4=1 --format env)
printf '%s\n' "$env_a9" | grep -q "HAYT_OUTPUT='2560x1440'"
printf '%s\n' "$env_a9" | grep -q "HAYT_METALFX_FG_SETTLE='1'"
for pro in seriesx-1440p-pro-rt seriesx-4k-pro-rt; do
    env_pro=$("$CLI_BIN" config --effective --profile "$pro" --host gpu=apple9,ram=64,macos=27,runtime=mast,fsr4=0 --format env)
    printf '%s\n' "$env_pro" | grep -q "HAYT_PRO_LOOK='1'"
    printf '%s\n' "$env_pro" | grep -q "HAYT_FULL_REFLECTIONS='1'"
    env_pro_off=$(HAYT_FULL_REFLECTIONS=0 "$CLI_BIN" config --effective --profile "$pro" --host gpu=apple9,ram=64,macos=27,runtime=mast,fsr4=0 --format env)
    printf '%s\n' "$env_pro_off" | grep -q "HAYT_PRO_LOOK='1'"
    printf '%s\n' "$env_pro_off" | grep -q "HAYT_FULL_REFLECTIONS='0'"
done

# 4. TOML format.
"$CLI_BIN" config --effective --profile default --format toml >/dev/null

# 5. --strict rejects typo with Levenshtein suggestion.
if err=$(HAYT_OUTPUTT=1920x1080 "$CLI_BIN" config --effective --strict 2>&1); then
    echo "expected --strict to fail on HAYT_OUTPUTT" >&2
    exit 1
fi
printf '%s\n' "$err" | grep -q 'HAYT_OUTPUT' || { echo "missing HAYT_OUTPUT suggestion in: $err" >&2; exit 1; }

# 6. --allow-var permits explicit opt-in under --strict.
HAYT_EXPERIMENTAL_FOO=1 "$CLI_BIN" config --effective --strict --allow-var HAYT_EXPERIMENTAL_FOO --format env | grep -q "HAYT_EXPERIMENTAL_FOO='1'"

# 7. `hayt doctor --json` produces valid JSON.
doc_json=$("$CLI_BIN" doctor --json)
python3 - "$doc_json" <<'PY'
import json, sys
d = json.loads(sys.argv[1])
for key in ("host", "gpu_family", "ram_gb", "arm64_wine", "low_power_mode", "chromium_gpu_helpers"):
    assert key in d, f"missing doctor key {key}: {d}"
PY

echo "config-resolver: PASS (9 profiles, Apple 7/9 clamps, Pro RT auto-follow, JSON/TOML/env, --strict, --allow-var, doctor --json)"
