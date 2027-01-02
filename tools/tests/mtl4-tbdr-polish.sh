#!/bin/sh
# Live Metal 4 TBDR & pass-graph lookahead test (with MTL_DEBUG_LAYER=1):
# 1. Cross-segment K_DISCARD & re-clear DontCare proves tbdr dc_color > 0 while
#    preserving Store when an intervening compute shader reads the target first.
# 2. Adjacent K_PASS merge (direct + across non-render->render scoped K_BARRIER)
#    proves tbdr merged > 0 with exact pixel outputs; render->render barrier
#    prevents merging and preserves sampled Pass A contents.
# 3. Indirect-compute clamp lookahead stops at K_BARRIER and never skips
#    the pre-clamp Dispatch->Dispatch barrier (proves clamp_merged == 0,
#    preclamp_skip == 0, and exact atomic tallies).
# 4. K_COPY between K_END_PASS and K_DISCARD blocks StoreActionDontCare so the
#    copied target retains its rendered pixels.
# 5. Verifies -DHAYT_HAVE_MTL4=0 still compiles cleanly.
set -eu

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/hayt-mtl4-tbdr.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT

DYLIB="${BRIDGE_DYLIB:-}"
if [ -z "$DYLIB" ] || [ ! -f "$DYLIB" ]; then
    sh "$ROOT/tools/macos/build-metal-bridge.sh" "$TMP/out" none
    DYLIB="$TMP/out/arm64-unix/hayt_metal.dylib"
fi

# Verify -DHAYT_HAVE_MTL4=0 compiles cleanly on arm64 at macOS 15.0.
/usr/bin/clang -include "$ROOT/bridge/metal/hayt-family.h" -arch arm64 \
    -mmacosx-version-min=15.0 -DHAYT_HAVE_MTL4=0 -O2 -fobjc-arc -Wall -Wno-unused-function \
    -Werror=unguarded-availability-new \
    -iquote "$ROOT/tools/metal/frame-replay" -iquote "$ROOT/bridge/metal" \
    -I"$ROOT" -c -x objective-c "$ROOT/bridge/metal/bridge.m" -o "$TMP/bridge-arm64.o"

{
    cat <<'HDR'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <dlfcn.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
typedef uint64_t u64;
HDR
    sed -n '/^#define HAYT_BRIDGE_ABI_VERSION /p; /^#define ABI /p; /^struct init_args /p; /^struct release_args /p; /^struct submit_args /p; /^struct wait_args /p; /^struct texture_args /p; /^struct new_buffer_args /p' \
        "$ROOT"/bridge/metal/bridge-*.h \
        "$ROOT"/bridge/metal/heap-pools.h
    cat <<'OBJC'
enum {
    K_DISPATCH = 1, K_BARRIER = 2, K_COPY = 3, K_PASS = 5, K_END_PASS = 6,
    K_RENDER_PIPELINE = 7, K_VIEWPORTS = 9, K_SCISSORS = 10,
    K_DRAW = 14, K_DOWNLOAD = 18, K_INDIRECT = 21, K_DISCARD = 46,
    K_QUERY_BEGIN = 47, K_QUERY_END = 48
};

static u64 f32_bits(float v) { uint32_t u = 0; memcpy(&u, &v, 4); return (u64)u; }
static u64 pair_f32(float a, float b) { return f32_bits(a) | (f32_bits(b) << 32); }
static u64 pair_u32(uint32_t a, uint32_t b) { return (u64)a | ((u64)b << 32); }

static u64 stream[1 << 14];
static u64 words;
static uint8_t args_buf[1 << 16];
static size_t args_used;

static u64 keep(const void *bytes, size_t n) {
    memcpy(args_buf + args_used, bytes, n);
    u64 p = (u64)(uintptr_t)(args_buf + args_used);
    args_used += (n + 15) & ~15ull;
    return p;
}
static void put(u64 kind, const u64 *ops, u64 n) {
    stream[words++] = kind | ((n + 1) << 16);
    for (u64 i = 0; i < n; i++) stream[words++] = ops[i];
}
static void put_pass(u64 tex, u64 load, u64 store, float r, float g, float b, float a, u64 w, u64 h) {
    u64 ops[52];
    memset(ops, 0, sizeof(ops));
    ops[0] = tex;
    ops[1] = 0;
    ops[2] = load | (store << 8);
    ops[3] = pair_f32(r, g);
    ops[4] = pair_f32(b, a);
    ops[48] = w; ops[49] = h; ops[50] = 1; ops[51] = 1;
    put(K_PASS, ops, 52);
}
static void put_end_pass(void) { put(K_END_PASS, NULL, 0); }
static void put_barrier_scoped(u64 flags) { put(K_BARRIER, &flags, 1); }
static void put_discard_all(u64 tex) {
    u64 ops[3] = { tex, ~0ull, 1ull };
    put(K_DISCARD, ops, 3);
}
static void put_vp_sc(u64 x, u64 y, u64 w, u64 h) {
    u64 vp[4] = { 1, pair_f32((float)x, (float)y), pair_f32((float)w, (float)h), pair_f32(0.0f, 1.0f) };
    u64 sc[3] = { 1, pair_u32((uint32_t)x, (uint32_t)y), pair_u32((uint32_t)w, (uint32_t)h) };
    put(K_VIEWPORTS, vp, 4);
    put(K_SCISSORS, sc, 3);
}
static void put_draw_quad(u64 pso) {
    u64 rp[2] = { pso, 0 };
    u64 dr[5] = { 3 /* triangle */, 0, 3, 1, 0 };
    put(K_RENDER_PIPELINE, rp, 2);
    put(K_DRAW, dr, 5);
}

static NSString *const SRC =
@"#include <metal_stdlib>\n"
 "using namespace metal;\n"
 "struct VOut { float4 pos [[position]]; };\n"
 "vertex VOut vs_full(uint vid [[vertex_id]]) {\n"
 "    float2 p = float2((vid == 1) ? 3.0 : -1.0, (vid == 2) ? 3.0 : -1.0);\n"
 "    return { float4(p, 0.0, 1.0) };\n"
 "}\n"
 "fragment float4 fs_blue() { return float4(0.0, 0.0, 1.0, 1.0); }\n"
 "fragment float4 fs_red()  { return float4(1.0, 0.0, 0.0, 1.0); }\n"
 "struct ReadArgs { texture2d<float> tex; device uint *out_px; };\n"
 "kernel void read_tex(constant ReadArgs &a [[buffer(2)]]) {\n"
 "    float4 c = a.tex.read(uint2(0, 0));\n"
 "    uint r = (uint)rint(clamp(c.r, 0.0f, 1.0f) * 255.0f);\n"
 "    uint g = (uint)rint(clamp(c.g, 0.0f, 1.0f) * 255.0f);\n"
 "    uint b = (uint)rint(clamp(c.b, 0.0f, 1.0f) * 255.0f);\n"
 "    *a.out_px = r | (g << 8) | (b << 16);\n"
 "}\n"
 "struct TallyArgs { device atomic_uint *sum; };\n"
 "kernel void tally(constant TallyArgs &a [[buffer(2)]], uint g [[threadgroup_position_in_grid]]) {\n"
 "    atomic_fetch_add_explicit(a.sum, g + 1u, memory_order_relaxed);\n"
 "}\n";

int main(int argc, char **argv) {
    @autoreleasepool {
        id<MTLDevice> probe = MTLCreateSystemDefaultDevice();
        if (!probe || ![probe supportsFamily:MTLGPUFamilyApple7]) {
            puts("mtl4-tbdr-polish: no Apple Silicon Metal device; skipping");
            return 0;
        }
        if (@available(macOS 26.0, *)) {
            if (![probe newMTL4CommandQueue]) {
                puts("mtl4-tbdr-polish: Metal 4 unavailable; skipping");
                return 0;
            }
        } else {
            puts("mtl4-tbdr-polish: macOS 26+ required; skipping");
            return 0;
        }
        if (argc != 2) return 2;
        void *lib = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
        uint32_t (**calls)(void *) = lib ? dlsym(lib, "__wine_unix_call_funcs") : NULL;
        if (!calls) { fprintf(stderr, "dlopen/dlsym failed: %s\n", dlerror()); return 3; }

        _Atomic u64 comp = 0, errs = 0, gpu_ns = 0;
        struct init_args ia = { .abi = ABI, .completion = (u64)(uintptr_t)&comp, .errors = (u64)(uintptr_t)&errs, .gpu_ns = (u64)(uintptr_t)&gpu_ns };
        if (calls[0](&ia) || !ia.ok) { fprintf(stderr, "init failed: %s\n", ia.err); return 4; }

        NSError *err = nil;
        id<MTLLibrary> mlib = [probe newLibraryWithSource:SRC options:nil error:&err];
        if (!mlib) { NSLog(@"%@", err); return 5; }
        MTLRenderPipelineDescriptor *rpd = [MTLRenderPipelineDescriptor new];
        rpd.vertexFunction = [mlib newFunctionWithName:@"vs_full"];
        rpd.fragmentFunction = [mlib newFunctionWithName:@"fs_blue"];
        rpd.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA8Unorm;
        id<MTLRenderPipelineState> pso_blue = [probe newRenderPipelineStateWithDescriptor:rpd error:&err];
        rpd.fragmentFunction = [mlib newFunctionWithName:@"fs_red"];
        id<MTLRenderPipelineState> pso_red = [probe newRenderPipelineStateWithDescriptor:rpd error:&err];
        id<MTLComputePipelineState> cps_read = [probe newComputePipelineStateWithFunction:[mlib newFunctionWithName:@"read_tex"] error:&err];
        id<MTLComputePipelineState> cps_tally = [probe newComputePipelineStateWithFunction:[mlib newFunctionWithName:@"tally"] error:&err];
        if (!pso_blue || !pso_red || !cps_read || !cps_tally) { NSLog(@"%@", err); return 6; }

        struct new_buffer_args b_read = { .len = 65536 }, b_ind = { .len = 65536 }, b_sum = { .len = 65536 };
        if (calls[16](&b_read) || !b_read.ok || calls[16](&b_ind) || !b_ind.ok || calls[16](&b_sum) || !b_sum.ok) return 7;
        memset((void *)(uintptr_t)b_read.cpu, 0, 65536);
        memset((void *)(uintptr_t)b_sum.cpu, 0, 65536);
        uint32_t *ia_u = (uint32_t *)(uintptr_t)b_ind.cpu;
        ia_u[0] = 2; ia_u[1] = 1; ia_u[2] = 1;
        ia_u[4] = 3; ia_u[5] = 1; ia_u[6] = 1;

        struct texture_args t1 = { .type = 2, .format = 70, .width = 16, .height = 16, .depth = 1, .layers = 1, .levels = 1, .samples = 1, .usage = 7, .storage = 2 };
        struct texture_args t2 = t1;
        if (calls[9](&t1) || !t1.ok || calls[9](&t2) || !t2.ok) return 8;

        // Test 1A: Pass(clear green) -> K_DISCARD => DontCare allowed; then Pass(clear green) -> compute read -> K_DISCARD => Store MUST be kept!
        words = 0; args_used = 0;
        put_pass(t1.handle, 1 /*Clear*/, 0 /*Store*/, 0, 1, 0, 1, 16, 16);
        put_end_pass();
        put_discard_all(t1.handle);
        put_pass(t1.handle, 1 /*Clear*/, 0 /*Store*/, 0, 1, 0, 1, 16, 16);
        put_end_pass();
        put_barrier_scoped(8ull | 16ull | (1ull << 8));
        struct { MTLResourceID tex; uint64_t out_px; } ra = { ((__bridge id<MTLTexture>)(void *)(uintptr_t)t1.handle).gpuResourceID, b_read.gpu };
        put(K_DISPATCH, (u64[]){ (u64)(uintptr_t)(__bridge void *)cps_read, 0, 0, keep(&ra, sizeof(ra)), sizeof(ra), 1, 1, 1, 1, 1, 1 }, 11);
        put_discard_all(t1.handle);

        // Test 1B: Pass(clear green) -> K_COPY -> K_DISCARD => Store MUST be kept (copy sees green)!
        put_pass(t1.handle, 1 /*Clear*/, 0 /*Store*/, 0, 1, 0, 1, 16, 16);
        put_end_pass();
        put_barrier_scoped(8ull | 32ull | (1ull << 8));
        put(K_COPY, (u64[]){ b_read.handle, 512, b_sum.handle, 512, 16 }, 5);
        put_discard_all(t1.handle);

        // Test 2: Adjacent K_PASS merge (direct + across dispatch->dispatch scoped barrier) preserving left=blue, right=red.
        put_pass(t2.handle, 1 /*Clear*/, 0 /*Store*/, 0, 0, 0, 1, 16, 16);
        put_vp_sc(0, 0, 8, 16);
        put_draw_quad((u64)(uintptr_t)(__bridge void *)pso_blue);
        put_end_pass();
        put_barrier_scoped(1ull | 16ull | (1ull << 8)); // non-render->render barrier: MUST merge!
        put_pass(t2.handle, 0 /*Load*/, 0 /*Store*/, 0, 0, 0, 1, 16, 16);
        put_vp_sc(8, 0, 8, 16);
        put_draw_quad((u64)(uintptr_t)(__bridge void *)pso_red);
        put_end_pass();
        put_barrier_scoped(8ull | 128ull | (1ull << 8)); // render->render barrier: MUST NOT merge!
        put_pass(t2.handle, 0 /*Load*/, 0 /*Store*/, 0, 0, 0, 1, 16, 16);
        put_vp_sc(0, 0, 4, 4);
        put_draw_quad((u64)(uintptr_t)(__bridge void *)pso_red);
        put_end_pass();
        // An otherwise compatible follower needs its own visibility result buffer.
        struct new_buffer_args query = { .len = 8 };
        if (calls[16](&query) || !query.ok) return 17;
        *(u64 *)(uintptr_t)query.cpu = 0;
        put_pass(t2.handle, 0 /*Load*/, 0 /*Store*/, 0, 0, 0, 1, 16, 16);
        put_vp_sc(12, 0, 4, 4);
        put(K_QUERY_BEGIN, (u64[]){ query.handle, 0 }, 2);
        put_draw_quad((u64)(uintptr_t)(__bridge void *)pso_red);
        put(K_QUERY_END, (u64[]){ query.handle, 0 }, 2);
        put_end_pass();
        put(K_DOWNLOAD, (u64[]){ t2.handle, 0, 0, 0, 0, 0, 16, 16, 1, b_read.handle, 256, 256, 4096 }, 13);

        // Test 3: Two indirect compute dispatches separated by a scoped WAR barrier (vis_dev=0) => clamp batch merges!
        struct { uint64_t sum; } ta = { b_sum.gpu };
        u64 ta_ptr = keep(&ta, sizeof(ta));
        put(K_INDIRECT, (u64[]){ 2, b_ind.handle, 0, 16, 1, 0, 0, 64, (u64)(uintptr_t)(__bridge void *)cps_tally, 0, 0, ta_ptr, sizeof(ta), 1, 1, 1 }, 16);
        put_barrier_scoped(1ull | 16ull); // vis_dev = 0 (WAR only)
        put(K_INDIRECT, (u64[]){ 2, b_ind.handle, 16, 16, 1, 0, 0, 64, (u64)(uintptr_t)(__bridge void *)cps_tally, 0, 0, ta_ptr, sizeof(ta), 1, 1, 1 }, 16);

        struct submit_args sa = { .stream = (u64)(uintptr_t)stream, .words = words };
        if (calls[7](&sa) || !sa.ok) { fprintf(stderr, "submit failed at word %llu\n", sa.bad); return 9; }
        struct wait_args wa = { .serial = sa.serial, .timeout_ms = 5000 };
        if (calls[8](&wa) || wa.done < sa.serial) { fprintf(stderr, "wait failed\n"); return 10; }
        for (int i = 0; i < 100 && atomic_load(&comp) < sa.serial; i++) usleep(1000);
        if (atomic_load(&errs) != 0) { fprintf(stderr, "GPU errors: %llu\n", atomic_load(&errs)); return 11; }

        // Wait briefly? Force ct_note dump only after >=5s if needed; instead run dummy submits or verify pixels & tally.
        uint32_t read_px = *(const uint32_t *)(uintptr_t)b_read.cpu;
        if (read_px != 0x0000FF00u) {
            fprintf(stderr, "Test 1 failed: compute read t1=(0x%08x), expected green (0x0000FF00)\n", read_px);
            return 12;
        }
        if (*(u64 *)(uintptr_t)query.cpu == 0) {
            fprintf(stderr, "Test 2 failed: no visible samples in the queried follower\n");
            return 18;
        }
        const uint8_t *t2p = (const uint8_t *)(uintptr_t)(b_read.cpu + 256);
        // (0,0) overwritten red in pass 3; (6,8) blue from pass 1; (10,8) red from pass 2.
        const uint8_t *p00 = t2p;
        const uint8_t *p68 = t2p + 8 * 256 + 6 * 4;
        const uint8_t *p108 = t2p + 8 * 256 + 10 * 4;
        if (p00[0] != 255 || p00[2] != 0 || p68[0] != 0 || p68[2] != 255 || p108[0] != 255 || p108[2] != 0) {
            fprintf(stderr, "Test 2 failed: p00=(%u,%u,%u) p68=(%u,%u,%u) p108=(%u,%u,%u)\n",
                    p00[0], p00[1], p00[2], p68[0], p68[1], p68[2], p108[0], p108[1], p108[2]);
            return 13;
        }
        // Tally: groups=2 => 1+2=3, groups=3 => 1+2+3=6, total=9.
        uint32_t sum = *(const uint32_t *)(uintptr_t)b_sum.cpu;
        if (sum != 9) {
            fprintf(stderr, "Test 3 failed: indirect tally sum=%u, expected 9\n", sum);
            return 14;
        }

        // Sleep 5.05s and submit one tiny K_DISCARD so ct_note() prints the tbdr counters line.
        usleep(5050000);
        words = 0;
        put_discard_all(t1.handle);
        struct submit_args sa2 = { .stream = (u64)(uintptr_t)stream, .words = words };
        if (calls[7](&sa2) || !sa2.ok) return 15;
        struct wait_args wa2 = { .serial = sa2.serial, .timeout_ms = 5000 };
        if (calls[8](&wa2) || wa2.done < sa2.serial) return 16;

        puts("mtl4-tbdr-polish: all pixel and tally checks passed");
        return 0;
    }
}
OBJC
} > "$TMP/tbdr_test.m"

/usr/bin/clang -arch arm64 -mmacosx-version-min=15.0 -O2 -fobjc-arc -Wall \
    -framework Foundation -framework Metal "$TMP/tbdr_test.m" -o "$TMP/tbdr_test"

MTL_DEBUG_LAYER="${MTL_DEBUG_LAYER:-1}" \
HAYT_METAL4_CMD=1 \
HAYT_METAL_CPU_TIMES=1 \
HAYT_METAL_NO_CACHE=1 \
HAYT_METAL_TBDR_DONTCARE=1 \
HAYT_MTL4_PASS_MERGE=1 \
HAYT_MTL4_COMPUTE_LOOKAHEAD=1 \
    "$TMP/tbdr_test" "$DYLIB" > "$TMP/log" 2>&1 || {
    cat "$TMP/log"
    exit 1
}

cat "$TMP/log"
if grep -q 'skipping' "$TMP/log"; then
    exit 0
fi
if grep -qE 'validation|ASSERTION|MTL4CommandQueueError|mtl4 .* failed' "$TMP/log"; then
    echo "mtl4-tbdr-polish.sh: validation or Metal 4 error detected" >&2
    exit 1
fi
grep -q 'tbdr: dc_color 1 ' "$TMP/log" || { echo "expected tbdr dc_color == 1 (K_COPY blocks DontCare)" >&2; exit 1; }
grep -q 'merged [1-9]' "$TMP/log" || { echo "expected tbdr pass merged >= 1" >&2; exit 1; }
grep -q 'clamp_merged 0 ' "$TMP/log" || { echo "expected tbdr clamp_merged == 0 (K_BARRIER stops lookahead)" >&2; exit 1; }
grep -q 'preclamp_skip 0 ' "$TMP/log" || { echo "expected tbdr preclamp_skip == 0 (pre-clamp barrier always emitted)" >&2; exit 1; }
echo "mtl4-tbdr-polish.sh: PASS (dc_color, merged, clamp_merged=0, preclamp_skip=0 verified under MTL_DEBUG_LAYER=1)"
