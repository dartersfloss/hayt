#!/bin/sh
# Unit + Metal 4 GPU tests for hitch-resilient holdover presenter (`bridge/metal/fg-holdover.h`).
set -eu

root="$(cd "$(dirname "$0")/../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/hayt-holdover.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

# 1. Pure C/C++ policy tests
cat > "$tmp/test.cpp" <<'CPP'
#include <cassert>
#include <cmath>
#include <cstdio>
#include "fg-holdover.h"

int main()
{
    assert(fabs(fg_holdover_deadline_s(1.0 / 60.0) - 0.050) < 1e-6);
    assert(fabs(fg_holdover_deadline_s(1.0 / 30.0) - 0.050) < 1e-6);
    assert(fabs(fg_holdover_deadline_s(0.040) - 0.060) < 1e-6);
    assert(fabs(fg_holdover_deadline_s(0.090) - 0.100) < 1e-6);

    float t = 0.0f;
    assert(!fg_holdover_can_fire(0, 0.9f, 1, 0, 0.060, 1.0/30.0, &t));
    assert(!fg_holdover_can_fire(1, 0.9f, 0, 0, 0.060, 1.0/30.0, &t));
    assert(!fg_holdover_can_fire(1, 0.2f, 1, 0, 0.060, 1.0/30.0, &t));
    assert(!fg_holdover_can_fire(1, 0.9f, 1, 0, 0.040, 1.0/30.0, &t));
    assert(!fg_holdover_can_fire(1, 0.9f, 1, 0, 0.110, 1.0/30.0, &t));
    assert(fg_holdover_can_fire(1, 0.8f, 1, 0, 0.055, 1.0/30.0, &t) && fabsf(t - 0.5f) < 1e-6f);
    assert(fg_holdover_can_fire(1, 0.8f, 1, 1, 0.085, 1.0/30.0, &t) && fabsf(t - 1.0f) < 1e-6f);
    assert(!fg_holdover_can_fire(1, 0.8f, 1, 2, 0.095, 1.0/30.0, &t));

    printf("fg-holdover policy tests OK\n");
    return 0;
}
CPP
/usr/bin/clang++ -std=c++17 -O2 -Wall -Werror -I"$root/bridge/metal" "$tmp/test.cpp" -o "$tmp/test"
"$tmp/test"

# 2. Metal 4 GPU check (dedicated MTLResidencySet + copy encoder + shared event)
os="$(sw_vers -productVersion)"
sdk="$(xcrun --sdk macosx --show-sdk-version)"
if [ "${os%%.*}" -lt 26 ] || [ "${sdk%%.*}" -lt 26 ]; then
    echo "fg-holdover: Metal 4 requires macOS and SDK 26+; skipping GPU check"
    exit 0
fi

cat > "$tmp/test_m4.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdio.h>

int main(void) {
    @autoreleasepool {
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) { printf("no Metal device; skipping\n"); return 0; }
        id<MTL4CommandQueue> q = [dev newMTL4CommandQueue];
        if (!q) { printf("no MTL4CommandQueue; skipping\n"); return 0; }
        MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
                                                                                      width:64 height:64 mipmapped:NO];
        td.storageMode = MTLStorageModePrivate;
        td.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite | MTLTextureUsageRenderTarget;
        id<MTLTexture> src = [dev newTextureWithDescriptor:td];
        id<MTLTexture> dst = [dev newTextureWithDescriptor:td];
        MTLResidencySetDescriptor *rd = [MTLResidencySetDescriptor new];
        rd.initialCapacity = 2;
        id<MTLResidencySet> rset = [dev newResidencySetWithDescriptor:rd error:nil];
        [rset addAllocation:src];
        [rset addAllocation:dst];
        [rset commit];

        NSError *err = nil;
        id<MTLLibrary> lib = [dev newLibraryWithSource:@
            "#include <metal_stdlib>\nusing namespace metal;\n"
            "vertex float4 vc(uint i [[vertex_id]]) { return float4((i&1)?3:-1,(i&2)?-3:1,0,1); }\n"
            "fragment float4 fc(float4 p [[position]], texture2d<float> im [[texture(0)]]) { return im.read(uint2(p.xy)); }\n"
            options:nil error:&err];
        MTLRenderPipelineDescriptor *pd = [MTLRenderPipelineDescriptor new];
        pd.vertexFunction = [lib newFunctionWithName:@"vc"];
        pd.fragmentFunction = [lib newFunctionWithName:@"fc"];
        pd.colorAttachments[0].pixelFormat = MTLPixelFormatBGRA8Unorm;
        id<MTLRenderPipelineState> pso = [dev newRenderPipelineStateWithDescriptor:pd error:&err];
        id<MTL4CommandAllocator> alloc = [dev newCommandAllocator];
        id<MTL4CommandBuffer> cb = [dev newCommandBuffer];
        MTL4ArgumentTableDescriptor *ad = [MTL4ArgumentTableDescriptor new];
        ad.maxTextureBindCount = 1;
        id<MTL4ArgumentTable> tbl = [dev newArgumentTableWithDescriptor:ad error:&err];
        [tbl setTexture:src.gpuResourceID atIndex:0];
        [cb beginCommandBufferWithAllocator:alloc];
        [cb useResidencySet:rset];
        MTL4RenderPassDescriptor *rp = [MTL4RenderPassDescriptor new];
        rp.colorAttachments[0].texture = dst;
        rp.colorAttachments[0].loadAction = MTLLoadActionDontCare;
        rp.colorAttachments[0].storeAction = MTLStoreActionStore;
        id<MTL4RenderCommandEncoder> enc = [cb renderCommandEncoderWithDescriptor:rp];
        [enc setRenderPipelineState:pso];
        [enc setArgumentTable:tbl atStages:MTLRenderStageFragment];
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
        [enc endEncoding];
        [cb endCommandBuffer];
        id<MTLSharedEvent> ev = [dev newSharedEvent];
        MTL4CommitOptions *opts = [MTL4CommitOptions new];
        __block BOOL got_err = NO;
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        [opts addFeedbackHandler:^(id<MTL4CommitFeedback> fb) {
            if (fb.error) got_err = YES;
            dispatch_semaphore_signal(done);
        }];
        const id<MTL4CommandBuffer> bufs[] = { cb };
        [q commit:bufs count:1 options:opts];
        [q signalEvent:ev value:1];
        dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
        if (got_err || ev.signaledValue != 1) {
            fprintf(stderr, "fg-holdover Metal 4 check failed (err=%d sig=%llu)\n", got_err, (unsigned long long)ev.signaledValue);
            return 1;
        }
        printf("fg-holdover Metal 4 GPU check OK\n");
        return 0;
    }
}
OBJC
/usr/bin/clang -arch arm64 -mmacosx-version-min=26.0 -O2 -fobjc-arc -Wall -Werror \
    "$tmp/test_m4.m" -framework Foundation -framework Metal -o "$tmp/test_m4"
"$tmp/test_m4"
