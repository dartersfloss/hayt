#!/bin/sh
# Unit + Metal GPU smoke tests for live input-sampled late-warp (`redstone-late-warp.h`, `redstone-camera.h`).
set -eu

root="$(cd "$(dirname "$0")/../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/hayt-late-warp.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

# 1. Pure CPU math & self-calibration tests
cat > "$tmp/test_cpu.cpp" <<'CPP'
#include <cassert>
#include <cmath>
#include <cstdio>
#include <algorithm>
using std::min; using std::max; using std::clamp;
typedef unsigned uint;
#define thread
#define constant static constexpr
#define RS_CODE(...) __VA_ARGS__
#include "redstone-camera.h"
#undef thread
#undef constant
#include "redstone-late-warp.h"

static RsPose make_yaw_pitch(float yaw, float pitch)
{
    // Forward rotation (before -> now) = Ry(yaw) * Rx(pitch); stored pose is now -> before (inverse).
    float cy = cosf(yaw), sy = sinf(yaw);
    float cp = cosf(pitch), sp = sinf(pitch);
    RsPose fwd = rs_rest();
    fwd.r[0] = cy;       fwd.r[1] = sy * sp; fwd.r[2] = sy * cp;
    fwd.r[3] = 0.0f;     fwd.r[4] = cp;      fwd.r[5] = -sp;
    fwd.r[6] = -sy;      fwd.r[7] = cy * sp; fwd.r[8] = cy * cp;
    return rs_back(fwd);
}

int main()
{
    // Zero-delta identity check
    RsPose p0 = make_yaw_pitch(0.05f, -0.02f);
    RsPose e0 = rs_extrap_pose(p0, 0.5f);
    RsPose e1 = rs_extrap_pose_delta(p0, 0.5f, 0.0f, 0.0f);
    for (int i = 0; i < 9; i++) assert(fabsf(e0.r[i] - e1.r[i]) < 1e-6f);
    for (int i = 0; i < 3; i++) assert(fabsf(e0.t[i] - e1.t[i]) < 1e-6f);

    // Non-zero delta changes rotation strictly
    RsPose ed = rs_extrap_pose_delta(p0, 0.5f, 0.0f, 0.03f);
    assert(fabsf(ed.r[2] - e0.r[2]) > 0.02f);

    // Self-calibration: normal-Y convergence + forward lead + sudden release cancel
    RsLateWarp lw;
    rs_late_warp_init(&lw);
    const float true_yaw = 0.08f, true_pitch = 0.05f;
    for (int f = 0; f < 10; f++) {
        RsPose p = make_yaw_pitch(true_yaw * 0.8f, true_pitch * 0.6f);
        float wx = 0, wy = 0, wz = 0;
        rs_pose_omega(p, &wx, &wy, &wz);
        rs_late_warp_update(&lw, wx, wy, 0.8f, 0, 0.8f, 0.6f);
    }
    assert(lw.n_yaw >= 6 && lw.n_pitch >= 6);
    assert(fabsf(lw.gain_yaw - true_yaw) < 0.01f);
    assert(fabsf(lw.gain_pitch - true_pitch) < 0.01f);

    // Low share suppresses output (cutscene safety)
    float out_wx = 0, out_wy = 0;
    assert(rs_late_warp_compute(&lw, 0.20f, 1.0f, 1.0f, 0.5f, &out_wx, &out_wy) == 0);
    assert(out_wx == 0.0f && out_wy == 0.0f);

    // Sudden push forward leads in right direction
    assert(rs_late_warp_compute(&lw, 0.8f, 1.0f, 0.6f, 0.5f, &out_wx, &out_wy) == 1);
    assert(out_wy > 0.005f && out_wx == 0.0f);

    // Sudden release cancels overshoot (negative delta)
    assert(rs_late_warp_compute(&lw, 0.8f, 0.0f, 0.6f, 0.5f, &out_wx, &out_wy) == 1);
    assert(out_wy < -0.02f);

    // Strict +/-0.08 rad clamp
    lw.gain_yaw = 0.5f;
    assert(rs_late_warp_compute(&lw, 0.8f, -1.0f, 0.6f, 1.0f, &out_wx, &out_wy) == 1);
    assert(fabsf(out_wy + 0.08f) < 1e-6f);
    assert(lw.clamped >= 1);

    // Inverted-Y auto-sign learning
    RsLateWarp inv;
    rs_late_warp_init(&inv);
    for (int f = 0; f < 10; f++) {
        RsPose p = make_yaw_pitch(0.0f, -0.04f * 0.7f);
        float wx = 0, wy = 0, wz = 0;
        rs_pose_omega(p, &wx, &wy, &wz);
        rs_late_warp_update(&inv, wx, wy, 0.85f, 0, 0.0f, 0.7f);
    }
    assert(inv.gain_pitch < -0.03f);

    // Exact frame-by-frame sequence regression (update_gain -> compute -> commit_frame)
    RsLateWarp seq;
    rs_late_warp_init(&seq);
    seq.gain_yaw = 0.08f;
    seq.n_yaw = 10;
    rs_late_warp_commit_frame(&seq, 0.0f, 0.0f, 0);
    // Stick push 0.0 -> 0.8 must produce positive extra_wy
    float swx = 0, swy = 0;
    rs_late_warp_update_gain(&seq, 0.0f, 0.0f, 0.8f, 0);
    assert(rs_late_warp_compute(&seq, 0.8f, 0.8f, 0.0f, 0.5f, &swx, &swy) == 1);
    assert(swy > 0.025f && swx == 0.0f);
    rs_late_warp_commit_frame(&seq, 0.8f, 0.0f, 0);
    // Stick release 0.8 -> 0.0 must produce negative extra_wy (overshoot cancel)
    rs_late_warp_update_gain(&seq, 0.0f, 0.064f, 0.8f, 0);
    assert(rs_late_warp_compute(&seq, 0.8f, 0.0f, 0.0f, 0.5f, &swx, &swy) == 1);
    assert(swy < -0.025f && swx == 0.0f);
    rs_late_warp_commit_frame(&seq, 0.0f, 0.0f, 0);

    printf("redstone-late-warp CPU tests OK (gain_yaw=%.4f gain_pitch=%.4f inv_pitch=%.4f)\n",
           lw.gain_yaw, lw.gain_pitch, inv.gain_pitch);
    return 0;
}
CPP
/usr/bin/clang++ -std=c++17 -O2 -Wall -Werror -I"$root/bridge/metal" "$tmp/test_cpu.cpp" -o "$tmp/test_cpu"
"$tmp/test_cpu"

# 2. Metal GPU shader compile + dispatch smoke test
cat > "$tmp/test_gpu.mm" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <cstdio>
#include <cmath>
#include <cstring>
#include <vector>
#include <string>
#include <fstream>
#include <sstream>

static std::string read_file(const char *path) {
    std::ifstream f(path);
    std::stringstream ss;
    ss << f.rdbuf();
    return ss.str();
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc < 2) return 2;
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) { printf("no Metal device; skipping GPU test\n"); return 0; }
        std::string cam = read_file(argv[1]);
        std::string src =
            "#include <metal_stdlib>\nusing namespace metal;\n#define RS_CODE(...) __VA_ARGS__\n"
            + cam +
            "\nstruct ExtrapArgs { uint rw; uint rh; uint gw; uint gh; uint w; uint h; float tx; float ty; float t_extra; float extra_wx; float extra_wy; uint pad; };\n"
            "struct StateEx { float to_current[16]; float to_older[16]; uint shown[4]; float last[16]; float share; uint pictures; float cam_r[9]; float cam_t[3]; float scale; };\n"
            "constexpr sampler ex_soft(coord::normalized, address::clamp_to_edge, filter::linear);\n"
            "kernel void rs_extrap_splat(texture2d<float, access::read> depth [[texture(0)]], texture2d<float, access::read> motion [[texture(1)]], device const StateEx &st [[buffer(0)]], device atomic_ulong *splat [[buffer(1)]], constant ExtrapArgs &a [[buffer(2)]], uint2 at [[thread_position_in_grid]]) {\n"
            "  if (at.x >= a.rw || at.y >= a.rh) return;\n"
            "  const float2 rsize = float2(a.rw, a.rh); const float2 uv = (float2(at) + 0.5f) / rsize;\n"
            "  const float d = max(depth.read(at).x, 0.0f); float2 v_fwd = float2(0.0f);\n"
            "  if (st.share >= 0.3f && st.scale > 0.0f && d > 0.0f) {\n"
            "    RsPose c; for (int i = 0; i < 9; i++) c.r[i] = st.cam_r[i]; for (int i = 0; i < 3; i++) c.t[i] = st.cam_t[i];\n"
            "    const RsPose ext = rs_extrap_pose_delta(c, a.t_extra, a.extra_wx, a.extra_wy);\n"
            "    float M[16]; rs_matrix(ext, st.scale, a.tx, a.ty, a.tx, a.ty, M);\n"
            "    const float2 ndc = uv * float2(2.0f, -2.0f) + float2(-1.0f, 1.0f);\n"
            "    const float w = M[3]*ndc.x + M[7]*ndc.y + M[11]*d + M[15];\n"
            "    if (w > 1e-4f) { const float2 to_ndc = float2(M[0]*ndc.x + M[4]*ndc.y + M[8]*d + M[12], M[1]*ndc.x + M[5]*ndc.y + M[9]*d + M[13]) / w; v_fwd = (to_ndc - ndc) * float2(0.5f, -0.5f); }\n"
            "  }\n"
            "  const float2 dst_uv = uv + v_fwd; if (any(dst_uv < 0.0f) || any(dst_uv >= 1.0f)) return;\n"
            "  const uint2 q = min(uint2(dst_uv * float2(a.gw, a.gh)), uint2(a.gw - 1u, a.gh - 1u));\n"
            "  atomic_max_explicit(&splat[q.y * a.gw + q.x], (ulong(as_type<uint>(d) + 1u) << 32) | ulong(as_type<uint>(half2(v_fwd))), memory_order_relaxed);\n"
            "}\n"
            "kernel void rs_extrap_warp(texture2d<half> now [[texture(0)]], texture2d<half, access::write> out [[texture(1)]], device const ulong *splat [[buffer(0)]], constant ExtrapArgs &a [[buffer(1)]], uint2 p [[thread_position_in_grid]]) {\n"
            "  if (p.x >= a.w || p.y >= a.h) return;\n"
            "  const float2 size = float2(a.w, a.h); const float2 gsize = float2(a.gw, a.gh); const float2 uv = (float2(p) + 0.5f) / size;\n"
            "  const int2 c = clamp(int2(uv * gsize), int2(0), int2(int(a.gw) - 1, int(a.gh) - 1));\n"
            "  ulong best = 0u; for (int dy = -1; dy <= 1; dy++) for (int dx = -1; dx <= 1; dx++) { int2 q = clamp(c + int2(dx, dy), int2(0), int2(int(a.gw) - 1, int(a.gh) - 1)); ulong v = splat[uint(q.y)*a.gw + uint(q.x)]; if ((v >> 32) > (best >> 32)) best = v; }\n"
            "  const float2 v_fwd = (best != 0u) ? float2(as_type<half2>(uint(best & 0xFFFFFFFFu))) : float2(0.0f);\n"
            "  out.write(half4(now.sample(ex_soft, clamp(uv - v_fwd, 0.0f, 1.0f), level(0)).xyz, 1.0h), p);\n"
            "}\n";
        NSError *err = nil;
        id<MTLLibrary> lib = [dev newLibraryWithSource:@(src.c_str()) options:nil error:&err];
        if (!lib) { fprintf(stderr, "Metal compile failed: %s\n", err.localizedDescription.UTF8String ?: "?"); return 1; }
        id<MTLComputePipelineState> ps = [dev newComputePipelineStateWithFunction:[lib newFunctionWithName:@"rs_extrap_splat"] error:&err];
        id<MTLComputePipelineState> pw = [dev newComputePipelineStateWithFunction:[lib newFunctionWithName:@"rs_extrap_warp"] error:&err];
        if (!ps || !pw) return 1;
        const uint32_t W = 64, H = 64, GW = 22, GH = 22;
        MTLTextureDescriptor *fd = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatR32Float width:W height:H mipmapped:NO];
        fd.usage = MTLTextureUsageShaderRead;
        MTLTextureDescriptor *md = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRG16Float width:W height:H mipmapped:NO];
        md.usage = MTLTextureUsageShaderRead;
        MTLTextureDescriptor *cd = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA16Float width:W height:H mipmapped:NO];
        cd.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
        id<MTLTexture> depth = [dev newTextureWithDescriptor:fd];
        id<MTLTexture> motion = [dev newTextureWithDescriptor:md];
        id<MTLTexture> now_t = [dev newTextureWithDescriptor:cd];
        id<MTLTexture> out0 = [dev newTextureWithDescriptor:cd];
        id<MTLTexture> out1 = [dev newTextureWithDescriptor:cd];
        std::vector<float> dbuf(W * H, 0.5f);
        [depth replaceRegion:MTLRegionMake2D(0,0,W,H) mipmapLevel:0 withBytes:dbuf.data() bytesPerRow:W*4];
        std::vector<__fp16> cbuf(W * H * 4, (__fp16)0.0f);
        for (uint32_t y = 0; y < H; y++) for (uint32_t x = 0; x < W; x++) {
            float v = float(x) / float(W - 1);
            cbuf[(y * W + x) * 4 + 0] = (__fp16)v;
            cbuf[(y * W + x) * 4 + 3] = (__fp16)1.0f;
        }
        [now_t replaceRegion:MTLRegionMake2D(0,0,W,H) mipmapLevel:0 withBytes:cbuf.data() bytesPerRow:W*8];
        struct StateEx { float to_current[16]; float to_older[16]; uint32_t shown[4]; float last[16]; float share; uint32_t pictures; float cam_r[9]; float cam_t[3]; float scale; };
        StateEx st = {};
        st.share = 0.9f; st.scale = 1.0f;
        st.cam_r[0] = st.cam_r[4] = st.cam_r[8] = 1.0f;
        id<MTLBuffer> stbuf = [dev newBufferWithBytes:&st length:sizeof st options:MTLResourceStorageModeShared];
        id<MTLBuffer> splat = [dev newBufferWithLength:GW*GH*8 options:MTLResourceStorageModePrivate];
        struct ExtrapArgs { uint32_t rw, rh, gw, gh, w, h; float tx, ty, t_extra, extra_wx, extra_wy, pad; };
        id<MTLCommandQueue> q = [dev newCommandQueue];
        auto run_one = [&](float wy, id<MTLTexture> dst) {
            id<MTLCommandBuffer> cb = [q commandBuffer];
            id<MTLBlitCommandEncoder> bl = [cb blitCommandEncoder];
            [bl fillBuffer:splat range:NSMakeRange(0, GW*GH*8) value:0];
            [bl endEncoding];
            ExtrapArgs ex = { W, H, GW, GH, W, H, 0.577f, 0.577f, 0.5f, 0.0f, wy, 0u };
            id<MTLComputeCommandEncoder> ce = [cb computeCommandEncoder];
            [ce setComputePipelineState:ps];
            [ce setTexture:depth atIndex:0]; [ce setTexture:motion atIndex:1];
            [ce setBuffer:stbuf offset:0 atIndex:0]; [ce setBuffer:splat offset:0 atIndex:1];
            [ce setBytes:&ex length:sizeof ex atIndex:2];
            [ce dispatchThreadgroups:MTLSizeMake(W/8, H/8, 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
            [ce memoryBarrierWithScope:MTLBarrierScopeBuffers];
            [ce setComputePipelineState:pw];
            [ce setTexture:now_t atIndex:0]; [ce setTexture:dst atIndex:1];
            [ce setBuffer:splat offset:0 atIndex:0]; [ce setBytes:&ex length:sizeof ex atIndex:1];
            [ce dispatchThreadgroups:MTLSizeMake(W/8, H/8, 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
            [ce endEncoding];
            [cb commit]; [cb waitUntilCompleted];
            return cb.status == MTLCommandBufferStatusCompleted;
        };
        if (!run_one(0.0f, out0) || !run_one(0.06f, out1)) return 1;
        std::vector<__fp16> r0(W*H*4), r1(W*H*4);
        [out0 getBytes:r0.data() bytesPerRow:W*8 fromRegion:MTLRegionMake2D(0,0,W,H) mipmapLevel:0];
        [out1 getBytes:r1.data() bytesPerRow:W*8 fromRegion:MTLRegionMake2D(0,0,W,H) mipmapLevel:0];
        float max_diff = 0.0f;
        for (uint32_t x = 8; x < W - 8; x++) {
            float d = fabsf(float(r1[(32*W + x)*4]) - float(r0[(32*W + x)*4]));
            if (d > max_diff) max_diff = d;
        }
        if (max_diff < 0.02f) { fprintf(stderr, "expected horizontal shift, got max_diff=%f\n", max_diff); return 1; }
        printf("redstone-late-warp GPU test OK (max_shift_diff=%.4f)\n", max_diff);
        return 0;
    }
}
OBJC
/usr/bin/clang++ -arch arm64 -std=c++17 -O2 -fobjc-arc -Wall -Werror "$tmp/test_gpu.mm" -framework Foundation -framework Metal -o "$tmp/test_gpu"
"$tmp/test_gpu" "$root/bridge/metal/redstone-camera.h"
