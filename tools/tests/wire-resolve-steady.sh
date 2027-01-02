#!/bin/sh
# Standalone GPU bit-exactness test for bridge/metal/wire-overlay.h steady 2x2 gather path.
# Skips cleanly (exit 0) when no Metal GPU device is available (e.g., virtualized CI runners).
set -eu
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

cat > "$TMP/test_wire_steady.mm" <<'OBJCPP'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <set>
#include <utility>

typedef uint64_t u64;
static id<MTLDevice> device = nil;
static inline void apply_mesh_req_tpg(id d, u64 x, u64 y, u64 z) {
    (void)d; (void)x; (void)y; (void)z;
}

#include "wire-overlay.h"

struct WireListCPU {
    uint32_t groups;
    uint32_t one[2];
    uint32_t count;
    uint32_t at[131072 * 2];
};

static uint32_t f32_bits(float v) { uint32_t b; memcpy(&b, &v, 4); return b; }
static uint16_t f32_to_f16(float f) { __fp16 h = (__fp16)f; uint16_t b; memcpy(&b, &h, 2); return b; }

static int run_case(id<MTLCommandQueue> queue, int w, int h, int packed, int listed, int reversed, int edge, float knee)
{
    int rw = (w + 1) / 2, rh = (h + 1) / 2;
    MTLTextureDescriptor *covDesc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatR16Float width:w height:h mipmapped:NO];
    covDesc.usage = MTLTextureUsageShaderRead;
    MTLTextureDescriptor *wireDesc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatR32Float width:w height:h mipmapped:NO];
    wireDesc.usage = MTLTextureUsageShaderRead;
    MTLTextureDescriptor *depthDesc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:rw height:rh mipmapped:NO];
    depthDesc.usage = MTLTextureUsageShaderRead;
    MTLTextureDescriptor *dstDesc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:(packed ? MTLPixelFormatR32Uint : MTLPixelFormatRGBA32Float) width:w height:h mipmapped:NO];
    dstDesc.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;

    id<MTLTexture> cov = [device newTextureWithDescriptor:covDesc];
    id<MTLTexture> wire = [device newTextureWithDescriptor:wireDesc];
    id<MTLTexture> depth = [device newTextureWithDescriptor:depthDesc];
    id<MTLTexture> dstRef = [device newTextureWithDescriptor:dstDesc];
    id<MTLTexture> dstFast = [device newTextureWithDescriptor:dstDesc];
    assert(cov && wire && depth && dstRef && dstFast);

    uint16_t *covData = (uint16_t *)calloc((size_t)w * h, 2);
    float *wireData = (float *)calloc((size_t)w * h, 4);
    float *depthData = (float *)calloc((size_t)rw * rh, 4);
    size_t dstBpp = packed ? 4 : 16;
    uint8_t *dstInit = (uint8_t *)calloc((size_t)w * h, dstBpp);

    for (int y = 0; y < h; y++) {
        for (int x = 0; x < w; x++) {
            int idx = y * w + x;
            float cv = 0.0f;
            if ((x == w - 1 || y == h - 1 || (x + y * 3) % 11 == 0) && (x % 2 == 0 || y % 3 == 0)) {
                cv = 0.1f + 0.08f * ((x + y) % 10);
            }
            if (x == 7 && y == 9) cv = NAN;
            if (x == 8 && y == 9) cv = -0.25f;
            if (x == w - 1 && y == h - 1) cv = 0.75f;
            covData[idx] = f32_to_f16(cv);
            wireData[idx] = (x == 11 && y == 13) ? -0.5f : (0.15f + 0.005f * ((x * 5 + y * 7) % 120));
            if (packed) {
                // Simple bright RGB9E5 seed (exponent 17 -> 2^-7 scale, bright sky-like value).
                uint32_t r = (uint32_t)(100 + (x * 3) % 300);
                uint32_t g = (uint32_t)(120 + (y * 5) % 300);
                uint32_t b = (uint32_t)(140 + ((x + y) * 7) % 300);
                uint32_t exp = (x % 5 == 0) ? 20u : 17u;
                uint32_t v = r | (g << 9) | (b << 18) | (exp << 27);
                memcpy(dstInit + idx * 4, &v, 4);
            } else {
                float px[4] = { 0.8f + 0.05f * (x % 20), 1.2f + 0.08f * (y % 15), 2.5f + 0.1f * ((x + y) % 10), 1.0f };
                memcpy(dstInit + idx * 16, px, 16);
            }
        }
    }
    for (int y = 0; y < rh; y++) {
        for (int x = 0; x < rw; x++) {
            depthData[y * rw + x] = 0.25f + 0.01f * ((x + y) % 50);
        }
    }

    MTLRegion reg = MTLRegionMake2D(0, 0, w, h);
    MTLRegion dreg = MTLRegionMake2D(0, 0, rw, rh);
    [cov replaceRegion:reg mipmapLevel:0 withBytes:covData bytesPerRow:(size_t)w * 2];
    [wire replaceRegion:reg mipmapLevel:0 withBytes:wireData bytesPerRow:(size_t)w * 4];
    [depth replaceRegion:dreg mipmapLevel:0 withBytes:depthData bytesPerRow:(size_t)rw * 4];
    [dstRef replaceRegion:reg mipmapLevel:0 withBytes:dstInit bytesPerRow:(size_t)w * dstBpp];
    [dstFast replaceRegion:reg mipmapLevel:0 withBytes:dstInit bytesPerRow:(size_t)w * dstBpp];

    struct wire_resolve_params wp = {};
    wp.size[0] = (uint32_t)w;
    wp.size[1] = (uint32_t)h;
    wp.gain = 0.85f;
    wp.k = reversed ? 1.01f : 0.0002f;
    wp.color[0] = 0.05f; wp.color[1] = 0.05f; wp.color[2] = 0.05f;
    wp.reversed = (uint32_t)reversed;
    wp.shift[0] = 0.0f; wp.shift[1] = 0.0f;
    wp.scale[0] = (float)rw / (float)w; wp.scale[1] = (float)rh / (float)h;
    wp.depth = depth.gpuResourceID._impl;
    wp.look[0] = 0.0f; wp.look[1] = 0.0f;
    wp.dark = 0.2f;
    wp.knee = knee;
    wp.edge = (uint32_t)edge;

    id<MTLBuffer> wRef = listed ? [device newBufferWithLength:sizeof(WireListCPU) options:MTLResourceStorageModeShared] : nil;
    id<MTLBuffer> wFast = listed ? [device newBufferWithLength:sizeof(WireListCPU) options:MTLResourceStorageModeShared] : nil;
    id<MTLComputePipelineState> begin = listed ? wire_resolve_program(WIRES_BEGIN) : nil;
    id<MTLComputePipelineState> pRef = wire_resolve_pipeline_of(packed, listed);
    id<MTLComputePipelineState> pFast = wire_resolve_steady_pipeline_of(packed, listed);
    assert(pRef && pFast && (!listed || begin));

    id<MTLCommandBuffer> cb = [queue commandBuffer];
    id<MTLComputeCommandEncoder> ce = [cb computeCommandEncoder];
    [ce useResource:depth usage:MTLResourceUsageRead];

    if (listed) {
        [ce setComputePipelineState:begin];
        [ce setBuffer:wRef offset:0 atIndex:1];
        [ce dispatchThreads:MTLSizeMake(4, 1, 1) threadsPerThreadgroup:MTLSizeMake(4, 1, 1)];
        [ce memoryBarrierWithScope:MTLBarrierScopeBuffers];
    }
    [ce setComputePipelineState:pRef];
    [ce setTexture:cov atIndex:0];
    [ce setTexture:dstRef atIndex:1];
    [ce setTexture:wire atIndex:2];
    [ce setBytes:&wp length:sizeof(wp) atIndex:0];
    if (listed) [ce setBuffer:wRef offset:0 atIndex:1];
    MTLSize gRef, tRef;
    wire_resolve_dispatch_size(pRef, &wp, 0, &gRef, &tRef);
    [ce dispatchThreadgroups:gRef threadsPerThreadgroup:tRef];
    [ce memoryBarrierWithScope:MTLBarrierScopeTextures | MTLBarrierScopeBuffers];

    if (listed) {
        [ce setComputePipelineState:begin];
        [ce setBuffer:wFast offset:0 atIndex:1];
        [ce dispatchThreads:MTLSizeMake(4, 1, 1) threadsPerThreadgroup:MTLSizeMake(4, 1, 1)];
        [ce memoryBarrierWithScope:MTLBarrierScopeBuffers];
    }
    [ce setComputePipelineState:pFast];
    [ce setTexture:cov atIndex:0];
    [ce setTexture:dstFast atIndex:1];
    [ce setTexture:wire atIndex:2];
    [ce setBytes:&wp length:sizeof(wp) atIndex:0];
    if (listed) [ce setBuffer:wFast offset:0 atIndex:1];
    MTLSize gFast, tFast;
    wire_resolve_dispatch_size(pFast, &wp, 1, &gFast, &tFast);
    [ce dispatchThreadgroups:gFast threadsPerThreadgroup:tFast];
    [ce endEncoding];
    [cb commit];
    [cb waitUntilCompleted];
    assert(cb.status == MTLCommandBufferStatusCompleted);

    uint8_t *outRef = (uint8_t *)malloc((size_t)w * h * dstBpp);
    uint8_t *outFast = (uint8_t *)malloc((size_t)w * h * dstBpp);
    [dstRef getBytes:outRef bytesPerRow:(size_t)w * dstBpp fromRegion:reg mipmapLevel:0];
    [dstFast getBytes:outFast bytesPerRow:(size_t)w * dstBpp fromRegion:reg mipmapLevel:0];
    int diffs = 0;
    for (int i = 0; i < w * h; i++) {
        if (memcmp(outRef + i * dstBpp, outFast + i * dstBpp, dstBpp) != 0) diffs++;
    }
    int listDiff = 0;
    if (listed) {
        WireListCPU *lr = (WireListCPU *)wRef.contents;
        WireListCPU *lf = (WireListCPU *)wFast.contents;
        if (lr->count != lf->count) listDiff = 1;
        else {
            std::set<std::pair<uint32_t, uint32_t>> sr, sf;
            for (uint32_t i = 0; i < lr->count; i++) {
                sr.insert({ lr->at[i * 2], lr->at[i * 2 + 1] });
                sf.insert({ lf->at[i * 2], lf->at[i * 2 + 1] });
            }
            if (sr != sf) listDiff = 1;
        }
    }
    free(covData); free(wireData); free(depthData); free(dstInit); free(outRef); free(outFast);
    if (diffs || listDiff) {
        fprintf(stderr, "FAIL %dx%d packed=%d listed=%d rev=%d edge=%d knee=%.1f -> diffs=%d listDiff=%d\n",
                w, h, packed, listed, reversed, edge, knee, diffs, listDiff);
        return 1;
    }
    return 0;
}

int main(void)
{
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        if (!device) {
            puts("wire-resolve-steady: SKIP (no Metal device)");
            return 0;
        }
        id<MTLCommandQueue> queue = [device newCommandQueue];
        assert(queue);
        int fail = 0;
        int cases = 0;
        for (int packed = 0; packed <= 1; packed++) {
            for (int listed = 0; listed <= 1; listed++) {
                for (int rev = 0; rev <= 1; rev++) {
                    for (int edge = 0; edge <= 1; edge++) {
                        float knee = (cases & 1) ? 4.0f : 1.0f;
                        fail |= run_case(queue, 101, 77, packed, listed, rev, edge, knee);
                        cases++;
                    }
                }
            }
        }
        if (fail) return 1;
        printf("wire-resolve-steady: PASS (%d bit-exact cases on %s)\n", cases, device.name.UTF8String);
        return 0;
    }
}
OBJCPP

/usr/bin/clang++ -fobjc-arc -O2 -Wall -Werror -Wno-unused-function -I"$ROOT/bridge/metal" \
    "$TMP/test_wire_steady.mm" -framework Foundation -framework Metal -o "$TMP/test_wire_steady"
"$TMP/test_wire_steady"
