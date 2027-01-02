#!/bin/sh
# Self-contained Metal GPU validation test for HAYT_METAL_RT_LOSSY
# (MTLTextureCompressionTypeLossy on Apple 8+ / M2-M5).
set -eu
script_dir="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$script_dir/../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/hayt-rt-lossy.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

cat > "$tmp/test_rt_lossy.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "hayt-family.h"

static int format_supports_rt_lossy(MTLPixelFormat fmt) {
    switch (fmt) {
    case MTLPixelFormatRGBA16Float:
    case MTLPixelFormatRGBA8Unorm:
    case MTLPixelFormatRGBA8Unorm_sRGB:
    case MTLPixelFormatBGRA8Unorm:
    case MTLPixelFormatBGRA8Unorm_sRGB:
    case MTLPixelFormatRGB10A2Unorm:
        return 1;
    default:
        return 0;
    }
}

static int texture_eligible_rt_lossy(MTLTextureDescriptor *d) {
    if (!d) return 0;
    if (d.storageMode != MTLStorageModePrivate) return 0;
    if (!(d.usage & MTLTextureUsageRenderTarget)) return 0;
    if (d.usage & (MTLTextureUsageShaderWrite | MTLTextureUsagePixelFormatView | (MTLTextureUsage)0x20)) return 0;
    if (d.sampleCount != 1) return 0;
    switch (d.textureType) {
    case MTLTextureType2D:
    case MTLTextureType2DArray:
    case MTLTextureTypeCube:
    case MTLTextureTypeCubeArray:
        break;
    default:
        return 0;
    }
    return format_supports_rt_lossy(d.pixelFormat);
}

static int check_fmt(id<MTLDevice> dev, const char *name, MTLPixelFormat fmt, MTLPixelFormat srgb_twin) {
    MTLTextureDescriptor *dl = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:fmt width:1024 height:1024 mipmapped:NO];
    dl.storageMode = MTLStorageModePrivate;
    dl.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget;
    dl.hazardTrackingMode = MTLHazardTrackingModeUntracked;
    dl.compressionType = MTLTextureCompressionTypeLossless;

    MTLTextureDescriptor *dc = [dl copy];
    if (!texture_eligible_rt_lossy(dc)) {
        printf("FAIL: %s should be eligible\n", name);
        return 1;
    }
    dc.compressionType = MTLTextureCompressionTypeLossy;

    MTLSizeAndAlign sal = [dev heapTextureSizeAndAlignWithDescriptor:dl];
    MTLSizeAndAlign sac = [dev heapTextureSizeAndAlignWithDescriptor:dc];
    id<MTLTexture> tl = [dev newTextureWithDescriptor:dl];
    id<MTLTexture> tc = [dev newTextureWithDescriptor:dc];
    if (!tl || !tc) {
        printf("FAIL: %s newTexture failed\n", name);
        return 1;
    }
    double ratio = (double)sac.size / (double)sal.size;
    printf("fmt=%-18s lossless=%8lu lossy=%8lu ratio=%.3f comp=%ld\n",
           name, (unsigned long)sal.size, (unsigned long)sac.size, ratio, (long)tc.compressionType);
    if (tc.compressionType != MTLTextureCompressionTypeLossy || ratio > 0.6) {
        printf("FAIL: %s did not compress (~50%%)\n", name);
        return 1;
    }

    // Placement heap check.
    MTLHeapDescriptor *phd = [MTLHeapDescriptor new];
    phd.type = MTLHeapTypePlacement;
    phd.storageMode = MTLStorageModePrivate;
    phd.hazardTrackingMode = MTLHazardTrackingModeUntracked;
    phd.size = sac.size * 2;
    id<MTLHeap> ph = [dev newHeapWithDescriptor:phd];
    id<MTLTexture> pt = [ph newTextureWithDescriptor:dc offset:0];
    if (!pt || pt.compressionType != MTLTextureCompressionTypeLossy) {
        printf("FAIL: %s placement heap lossy failed\n", name);
        return 1;
    }

    // Automatic heap check.
    MTLHeapDescriptor *ahd = [MTLHeapDescriptor new];
    ahd.type = MTLHeapTypeAutomatic;
    ahd.storageMode = MTLStorageModePrivate;
    ahd.hazardTrackingMode = MTLHazardTrackingModeUntracked;
    ahd.size = sac.size * 2;
    id<MTLHeap> ah = [dev newHeapWithDescriptor:ahd];
    id<MTLTexture> at = [ah newTextureWithDescriptor:dc];
    if (!at || at.compressionType != MTLTextureCompressionTypeLossy) {
        printf("FAIL: %s automatic heap lossy failed\n", name);
        return 1;
    }

    // Same-format view and sRGB twin view checks.
    id<MTLTexture> v_same = [tc newTextureViewWithPixelFormat:fmt];
    if (!v_same) {
        printf("FAIL: %s same-format view failed\n", name);
        return 1;
    }
    if (srgb_twin != MTLPixelFormatInvalid) {
        id<MTLTexture> v_twin = [tc newTextureViewWithPixelFormat:srgb_twin];
        if (!v_twin) {
            printf("FAIL: %s sRGB twin view failed\n", name);
            return 1;
        }
    }
    return 0;
}

static void probe_shape(id<MTLDevice> dev, const char *label, MTLTextureDescriptor *d) {
    MTLSizeAndAlign sal = [dev heapTextureSizeAndAlignWithDescriptor:d];
    MTLTextureDescriptor *dc = [d copy];
    dc.compressionType = MTLTextureCompressionTypeLossy;
    MTLSizeAndAlign sac = [dev heapTextureSizeAndAlignWithDescriptor:dc];
    id<MTLTexture> t = [dev newTextureWithDescriptor:dc];
    printf("shape=%-18s ok=%d comp=%ld lossless=%8lu lossy=%8lu ratio=%.3f\n",
           label, t != nil, t ? (long)t.compressionType : -1L,
           (unsigned long)sal.size, (unsigned long)sac.size,
           sal.size ? (double)sac.size / (double)sal.size : 0.0);
}

int main(void) {
    @autoreleasepool {
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) {
            printf("SKIP: no Metal device\n");
            return 0;
        }
        int fam = hayt_family(dev);
        printf("device=%s family=%d\n", dev.name.UTF8String, fam);
        if (fam < 1008) {
            printf("SKIP: Apple 8+ required for lossy compression\n");
            return 0;
        }

        int fail = 0;
        fail |= check_fmt(dev, "RGBA16Float",      MTLPixelFormatRGBA16Float,      MTLPixelFormatInvalid);
        fail |= check_fmt(dev, "RGBA8Unorm",       MTLPixelFormatRGBA8Unorm,       MTLPixelFormatRGBA8Unorm_sRGB);
        fail |= check_fmt(dev, "RGBA8Unorm_sRGB",  MTLPixelFormatRGBA8Unorm_sRGB,  MTLPixelFormatRGBA8Unorm);
        fail |= check_fmt(dev, "BGRA8Unorm",       MTLPixelFormatBGRA8Unorm,       MTLPixelFormatBGRA8Unorm_sRGB);
        fail |= check_fmt(dev, "BGRA8Unorm_sRGB",  MTLPixelFormatBGRA8Unorm_sRGB,  MTLPixelFormatBGRA8Unorm);
        fail |= check_fmt(dev, "RGB10A2Unorm",     MTLPixelFormatRGB10A2Unorm,     MTLPixelFormatInvalid);

        // Guard predicate negative checks.
        {
            MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:512 height:512 mipmapped:NO];
            d.storageMode = MTLStorageModePrivate;
            d.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget | MTLTextureUsageShaderWrite;
            if (texture_eligible_rt_lossy(d)) { printf("FAIL: ShaderWrite allowed\n"); fail = 1; }
            d.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget | MTLTextureUsagePixelFormatView;
            if (texture_eligible_rt_lossy(d)) { printf("FAIL: PixelFormatView allowed\n"); fail = 1; }
            d.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget;
            d.pixelFormat = MTLPixelFormatRG11B10Float;
            if (texture_eligible_rt_lossy(d)) { printf("FAIL: RG11B10Float allowed\n"); fail = 1; }
            d.pixelFormat = MTLPixelFormatRG16Float;
            if (texture_eligible_rt_lossy(d)) { printf("FAIL: RG16Float allowed\n"); fail = 1; }
            printf("negative-guards: %s\n", fail ? "FAIL" : "OK");
        }

        // Shape probes.
        {
            MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:512 height:512 mipmapped:YES];
            d.storageMode = MTLStorageModePrivate;
            d.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget;
            d.mipmapLevelCount = 4;
            probe_shape(dev, "2D_mip4", d);

            MTLTextureDescriptor *da = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:512 height:512 mipmapped:NO];
            da.textureType = MTLTextureType2DArray;
            da.arrayLength = 4;
            da.storageMode = MTLStorageModePrivate;
            da.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget;
            probe_shape(dev, "2DArray_4", da);

            MTLTextureDescriptor *dc = [MTLTextureDescriptor textureCubeDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm size:512 mipmapped:NO];
            dc.storageMode = MTLStorageModePrivate;
            dc.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget;
            probe_shape(dev, "Cube_512", dc);

            MTLTextureDescriptor *dm = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:512 height:512 mipmapped:NO];
            dm.textureType = MTLTextureType2DMultisample;
            dm.sampleCount = 4;
            dm.storageMode = MTLStorageModePrivate;
            dm.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget;
            probe_shape(dev, "2D_MSAA4", dm);

            MTLTextureDescriptor *d3 = [MTLTextureDescriptor new];
            d3.textureType = MTLTextureType3D;
            d3.pixelFormat = MTLPixelFormatRGBA8Unorm;
            d3.width = 64; d3.height = 64; d3.depth = 64;
            d3.storageMode = MTLStorageModePrivate;
            d3.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget;
            probe_shape(dev, "3D_64", d3);
        }

        // Live GPU execution: clear/render, copy tex->tex (lossy<->lossless),
        // copy tex->buf and buf->tex on both classic blit and MTL4 compute.
        {
            MTLTextureDescriptor *dl = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:256 height:256 mipmapped:NO];
            dl.storageMode = MTLStorageModePrivate;
            dl.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget;
            dl.compressionType = MTLTextureCompressionTypeLossless;

            MTLTextureDescriptor *dc = [dl copy];
            dc.compressionType = MTLTextureCompressionTypeLossy;

            id<MTLTexture> tex_lossless = [dev newTextureWithDescriptor:dl];
            id<MTLTexture> tex_lossy = [dev newTextureWithDescriptor:dc];
            id<MTLTexture> tex_sampled = [dev newTextureWithDescriptor:dl];
            id<MTLBuffer> buf_up = [dev newBufferWithLength:256 * 256 * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> buf_down = [dev newBufferWithLength:256 * 256 * 4 options:MTLResourceStorageModeShared];
            uint32_t *up = (uint32_t *)buf_up.contents;
            for (int i = 0; i < 256 * 256; i++) up[i] = 0xFF336699u;

            NSError *err = nil;
            NSString *src =
                @"#include <metal_stdlib>\n"
                @"using namespace metal;\n"
                @"struct V { float4 pos [[position]]; float2 uv; };\n"
                @"vertex V vs(uint id [[vertex_id]]) {\n"
                @"    float2 p = float2((id << 1) & 2, id & 2);\n"
                @"    return { float4(p * 2.0 - 1.0, 0.0, 1.0), p };\n"
                @"}\n"
                @"fragment float4 fs(V in [[stage_in]], texture2d<float> t [[texture(0)]]) {\n"
                @"    constexpr sampler s(filter::nearest);\n"
                @"    return t.sample(s, in.uv);\n"
                @"}\n";
            id<MTLLibrary> lib = [dev newLibraryWithSource:src options:nil error:&err];
            if (!lib) { printf("FAIL: shader compile: %s\n", err.localizedDescription.UTF8String); return 1; }
            MTLRenderPipelineDescriptor *rpd = [MTLRenderPipelineDescriptor new];
            rpd.vertexFunction = [lib newFunctionWithName:@"vs"];
            rpd.fragmentFunction = [lib newFunctionWithName:@"fs"];
            rpd.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA8Unorm;
            id<MTLRenderPipelineState> rps = [dev newRenderPipelineStateWithDescriptor:rpd error:&err];
            if (!rps) { printf("FAIL: rps: %s\n", err.localizedDescription.UTF8String); return 1; }

            id<MTLCommandQueue> q = [dev newCommandQueue];
            id<MTLCommandBuffer> cb = [q commandBuffer];

            // 1. Clear lossy RT
            MTLRenderPassDescriptor *rp1 = [MTLRenderPassDescriptor new];
            rp1.colorAttachments[0].texture = tex_lossy;
            rp1.colorAttachments[0].loadAction = MTLLoadActionClear;
            rp1.colorAttachments[0].storeAction = MTLStoreActionStore;
            rp1.colorAttachments[0].clearColor = MTLClearColorMake(0.25, 0.5, 0.75, 1.0);
            id<MTLRenderCommandEncoder> re1 = [cb renderCommandEncoderWithDescriptor:rp1];
            [re1 endEncoding];

            // 2. Sample lossy RT into lossless RT
            MTLRenderPassDescriptor *rp2 = [MTLRenderPassDescriptor new];
            rp2.colorAttachments[0].texture = tex_sampled;
            rp2.colorAttachments[0].loadAction = MTLLoadActionClear;
            rp2.colorAttachments[0].storeAction = MTLStoreActionStore;
            id<MTLRenderCommandEncoder> re2 = [cb renderCommandEncoderWithDescriptor:rp2];
            [re2 setRenderPipelineState:rps];
            [re2 setFragmentTexture:tex_lossy atIndex:0];
            [re2 drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
            [re2 endEncoding];

            // 3. Blit copies: lossy->lossless, lossless->lossy, buf->lossy, lossy->buf
            id<MTLBlitCommandEncoder> be = [cb blitCommandEncoder];
            [be copyFromTexture:tex_lossy sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0)
                     sourceSize:MTLSizeMake(256,256,1) toTexture:tex_lossless destinationSlice:0 destinationLevel:0
              destinationOrigin:MTLOriginMake(0,0,0)];
            [be copyFromTexture:tex_lossless sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0)
                     sourceSize:MTLSizeMake(256,256,1) toTexture:tex_lossy destinationSlice:0 destinationLevel:0
              destinationOrigin:MTLOriginMake(0,0,0)];
            [be copyFromBuffer:buf_up sourceOffset:0 sourceBytesPerRow:256*4 sourceBytesPerImage:256*256*4
                    sourceSize:MTLSizeMake(256,256,1) toTexture:tex_lossy destinationSlice:0 destinationLevel:0
             destinationOrigin:MTLOriginMake(0,0,0)];
            [be copyFromTexture:tex_lossy sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0)
                     sourceSize:MTLSizeMake(256,256,1) toBuffer:buf_down destinationOffset:0
            destinationBytesPerRow:256*4 destinationBytesPerImage:256*256*4];
            [be endEncoding];

            [cb commit];
            [cb waitUntilCompleted];
            if (cb.status != MTLCommandBufferStatusCompleted || cb.error) {
                printf("FAIL: classic GPU cb status=%lu err=%s\n",
                       (unsigned long)cb.status, cb.error.localizedDescription.UTF8String);
                fail = 1;
            } else {
                uint32_t *dn = (uint32_t *)buf_down.contents;
                printf("classic-gpu-ops: OK sample0=0x%08x\n", dn[0]);
            }

            if (@available(macOS 26.0, *)) {
                memset(buf_down.contents, 0, 256 * 256 * 4);
                id<MTL4CommandQueue> q4 = [dev newMTL4CommandQueue];
                id<MTL4CommandAllocator> ca4 = [dev newCommandAllocator];
                id<MTL4CommandBuffer> cb4 = [dev newCommandBuffer];
                id<MTLResidencySet> rs = [dev newResidencySetWithDescriptor:[MTLResidencySetDescriptor new] error:&err];
                [rs addAllocation:tex_lossy];
                [rs addAllocation:tex_lossless];
                [rs addAllocation:buf_up];
                [rs addAllocation:buf_down];
                [rs commit];
                [q4 addResidencySet:rs];

                [cb4 beginCommandBufferWithAllocator:ca4];
                id<MTL4ComputeCommandEncoder> ce4 = [cb4 computeCommandEncoder];
                [ce4 copyFromTexture:tex_lossy sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0)
                          sourceSize:MTLSizeMake(256,256,1) toTexture:tex_lossless destinationSlice:0 destinationLevel:0
                   destinationOrigin:MTLOriginMake(0,0,0)];
                [ce4 copyFromTexture:tex_lossless sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0)
                          sourceSize:MTLSizeMake(256,256,1) toTexture:tex_lossy destinationSlice:0 destinationLevel:0
                   destinationOrigin:MTLOriginMake(0,0,0)];
                [ce4 copyFromBuffer:buf_up sourceOffset:0 sourceBytesPerRow:256*4 sourceBytesPerImage:256*256*4
                         sourceSize:MTLSizeMake(256,256,1) toTexture:tex_lossy destinationSlice:0 destinationLevel:0
                  destinationOrigin:MTLOriginMake(0,0,0)];
                [ce4 copyFromTexture:tex_lossy sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0)
                          sourceSize:MTLSizeMake(256,256,1) toBuffer:buf_down destinationOffset:0
             destinationBytesPerRow:256*4 destinationBytesPerImage:256*256*4];
                [ce4 endEncoding];
                [cb4 endCommandBuffer];

                id<MTLSharedEvent> ev = [dev newSharedEvent];
                id<MTL4CommandBuffer> cbs[1] = { cb4 };
                [q4 commit:cbs count:1];
                [q4 signalEvent:ev value:1];
                [ev waitUntilSignaledValue:1 timeoutMS:5000];
                if (ev.signaledValue != 1) {
                    printf("FAIL: MTL4 compute copy timeout\n");
                    fail = 1;
                } else {
                    uint32_t *dn = (uint32_t *)buf_down.contents;
                    printf("mtl4-gpu-ops: OK sample0=0x%08x\n", dn[0]);
                }
            }
        }
        return fail ? 1 : 0;
    }
}
OBJC

/usr/bin/clang -arch arm64 -mmacosx-version-min=15.0 -O2 -fobjc-arc \
    -I"$root/bridge/metal" -framework Metal -framework Foundation \
    "$tmp/test_rt_lossy.m" -o "$tmp/test_rt_lossy"

MTL_DEBUG_LAYER=1 MTL_DEBUG_LAYER_VALIDATE_LOAD_ACTIONS=1 "$tmp/test_rt_lossy"
