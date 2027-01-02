#!/bin/sh
# HAYT_WHOLE_SCREEN (bridge/metal/whole-screen.h): the title's interface goes below a MacBook's camera in every picture alike, once the
# world has been drawn. Draws into a texture; shows no window. The picture's own rectangle is in picture-viewport.sh.
set -eu
root="$(cd "$(dirname "$0")/../.." && pwd)"
bridge="$root/bridge/metal"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/hayt-whole.XXXXXX")"
trap 'rm -f "$tmp/check.m" "$tmp/check"; rmdir "$tmp"' EXIT
fail() { echo "whole-screen: $*" >&2; exit 1; }
count() { grep -cE -- "$1" "$bridge/$2" || true; }

# Every place that draws the interface's plane on the screen lowers it: three of the Metal 3 presenter, two of the Metal 4 one. The
# third there (`isenc`) is a picture file of HAYT_VISUAL_SHOT_DIR, which has no camera.
for file in bridge-present.h:3 mtl4-fx.h:2; do
    want=${file#*:} file=${file%:*}
    places=$(grep -E 'setRenderPipelineState:overlay_pipeline\]' "$bridge/$file" | grep -vc '\[isenc ')
    lowered=$(count '^ *whole_interface\(i?viewport, ' "$file")
    [ "$places" = "$want" ] && [ "$lowered" = "$want" ] || fail "$file: $places places draw the interface, $lowered of them lower it, not $want"
    [ "$(count 'whole_panel_top\(place, inset, viewport\)' "$file")" = 1 ] || fail "$file: a panel at the top can be behind the camera"
done
# The world has come with the first upscale, on both queues, or when hayt.exe says so: the title may upscale by itself.
grep -q 'if (a->refit & 2) atomic_store_explicit(&whole_world, 1' "$bridge/bridge-present.h" || fail "a present does not tell of the world"
grep -q 'if ((a->refit & 1) | atomic_exchange(&refit_now, 0)) fit_layer();' "$bridge/bridge-present.h" \
    || fail "the window's size is not looked at by its bit"
for file in bridge-submit.h mtl4-cmd-submit.h; do
    [ "$(count 'atomic_store_explicit\(&whole_world, 1' "$file")" = 2 ] || fail "$file: an upscale does not tell of the world"
done
# The title's draws are counted before the present waits for anything, and go with it on both ways.
awk '/^pub\(crate\) fn present\(/ { in_it = 1 } in_it && /title_draws\(\)/ { counted = NR } in_it && /flush_submits|PRESENT_CV/ { if (!counted) bad = 1 }
     in_it && /^}/ { exit } END { exit !(counted && !bad) }' "$root/crates/hayt-gpu/src/metal/queue.rs" || fail "queue.rs: the draws are counted after a wait"

{
    printf '%s\n' '#import <AppKit/AppKit.h>' '#import <Metal/Metal.h>' '#include <math.h>' '#include "whole-screen.h"' \
        'static CGSize hud_window_points;'
    sed -n '/^static MTLViewport picture_viewport(/,/^}/p; /^static void set_picture_viewport(/,/^}/p' "$bridge/bridge-present.h"
    sed -n '/^static float hud_compute_scale(/,/^}/p' "$bridge/layer-hud.h"
    cat <<'OBJC'
#define CHECK(c) do { if (!(c)) { fprintf(stderr, "whole-screen: line %d: %s\n", __LINE__, #c); exit(1); } } while (0)

static const NSUInteger W = 302, H = 196;
// The interface: each row has its number as its colour, and all of it covers. Under it blue.
static void picture(id<MTLDevice> device, uint8_t *out)
{
    NSError *e = nil;
    id<MTLLibrary> library = [device newLibraryWithSource:
        @"#include <metal_stdlib>\nusing namespace metal;\nstruct V { float4 at [[position]]; float2 uv; };\n"
         "vertex V v(uint i [[vertex_id]]) { float2 p = float2((i << 1) & 2, i & 2); return { float4(p * float2(2, -2) + float2(-1, 1), 0, 1), p }; }\n"
         "fragment float4 f(V in [[stage_in]], texture2d<float> t [[texture(0)]]) { constexpr sampler s(filter::nearest); return t.sample(s, in.uv); }\n" options:nil error:&e];
    CHECK(library);
    MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
    d.vertexFunction = [library newFunctionWithName:@"v"]; d.fragmentFunction = [library newFunctionWithName:@"f"];
    d.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA8Unorm;
    id<MTLRenderPipelineState> pipeline = [device newRenderPipelineStateWithDescriptor:d error:&e];
    CHECK(pipeline);
    MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:W height:H mipmapped:NO];
    td.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget;
    id<MTLTexture> plane = [device newTextureWithDescriptor:td], target = [device newTextureWithDescriptor:td];
    uint8_t rows[196][302][4];
    for (NSUInteger y = 0; y < H; y++) for (NSUInteger x = 0; x < W; x++) { rows[y][x][0] = y; rows[y][x][1] = x & 255; rows[y][x][2] = 0; rows[y][x][3] = 255; }
    [plane replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:rows bytesPerRow:W * 4];
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor new];
    pass.colorAttachments[0].texture = target;
    pass.colorAttachments[0].loadAction = MTLLoadActionClear;
    pass.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 1, 1);
    pass.colorAttachments[0].storeAction = MTLStoreActionStore;
    id<MTLCommandBuffer> commands = [[device newCommandQueue] commandBuffer];
    id<MTLRenderCommandEncoder> encoder = [commands renderCommandEncoderWithDescriptor:pass];
    MTLViewport viewport = picture_viewport(W, H, YES, 1920, 1248);
    set_picture_viewport(encoder, viewport);
    [encoder setRenderPipelineState:pipeline];
    [encoder setFragmentTexture:plane atIndex:0];
    __block int draws = 0;
    whole_interface(viewport, ^(MTLViewport view, MTLScissorRect cut) { [encoder setViewport:view]; [encoder setScissorRect:cut]; },
                    ^{ draws++; [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3]; });
    CHECK(draws == (whole_rows(viewport) ? 4 : 1));
    [encoder endEncoding];
    [commands commit];
    [commands waitUntilCompleted];
    CHECK(commands.status == MTLCommandBufferStatusCompleted);
    [target getBytes:out bytesPerRow:W * 4 fromRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0];
}

int main(int argc, char **argv)
{
    (void)argv;
    const BOOL on = argc > 1;
    if (on) setenv("HAYT_WHOLE_SCREEN", "1", 1); else unsetenv("HAYT_WHOLE_SCREEN");
    // Four points between the camera's strip and the compass, never more than 3 % lower, and nothing where nothing is hidden.
    CHECK(whole_lower_points(982, 0) == 0);
    CHECK(whole_lower_points(981, 32) > 17.6 && whole_lower_points(981, 32) < 17.7); // one point less, as under Mast
    CHECK(whole_lower_points(600, 60) == 18 && whole_lower_points(2400, 32) == 0);
    // Every MacBook with a camera, in its usual size: the window's height and the strip's.
    static const double books[][2] = { {956, 32}, {1107, 32}, {982, 32}, {1117, 32}, {956, 37}, {1107, 37}, {1117, 37}, {1169, 38}, {665, 22} };
    for (size_t i = 0; i < sizeof books / sizeof books[0]; i++) {
        const double high = books[i][0], strip = books[i][1], lower = whole_lower_points(high, strip) / high;
        CHECK(whole_shown(0.0187, lower) * high >= strip + 3.9 && whole_shown(0.0317, lower) * high >= strip + 3.9);
        CHECK(whole_shown(0.5, lower) == 0.5 && whole_shown(1, lower) == 1); // the sight and the bottom stay
        for (int at = 1; at <= 1000; at++) { // in order, without a jump, and never closer together than by 7 %
            const double step = whole_shown(at / 1000.0, lower) - whole_shown((at - 1) / 1000.0, lower);
            CHECK(step > 0.00093 && step < 0.0010001);
        }
    }

    // The FPS counter at its smallest, in the corner of a Retina display: the panel's round corner cuts what is nearer than 8 points.
    setenv("HAYT_METAL_HUD_SCALE", "1", 1);
    hud_window_points = CGSizeMake(1512, 982);
    CHECK(floorf(12.0f * hud_compute_scale(3024)) / 2 >= 8);

    // Hayt's own panels: only the one in the middle of the top is behind the camera, and only if the picture goes up there.
    const MTLViewport all = { 0, 0, 3024, 1964, 0, 1 }, barred = { 0, 131, 3024, 1701, 0, 1 };
    atomic_store(&whole_hidden, 64);
    CHECK(whole_panel_top(2, 22, all) == 86 && whole_panel_top(1, 22, all) == 22 && whole_panel_top(2, 22, barred) == 22);

    id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    if (!device) { puts("whole-screen: Metal unavailable, drawing not checked"); return 0; }
    static uint8_t got[196][302][4];
    const MTLViewport v = picture_viewport(W, H, YES, 1920, 1248);
    whole_look(nil, nil, CGSizeMake(W, H), CGSizeMake(W, H));
    CHECK(atomic_load(&whole_lower) == 0); // without a window nothing is hidden
    atomic_store(&whole_lower, 5);
    picture(device, &got[0][0][0]); // before the world: as it is
    for (NSUInteger y = v.originY; y < v.originY + v.height; y++) CHECK(abs(got[y][150][0] - (int)(y - v.originY)) <= 1);
    atomic_store(&whole_world, 1);
    const int rows = whole_rows(v);
    CHECK(rows == 5);
    picture(device, &got[0][0][0]);
    for (int from = 0; from < (int)v.height; from++) { // each row of the interface is where whole_shown says
        const double to = whole_shown((from + 0.5) / v.height, rows / v.height) * v.height;
        CHECK(abs(got[(int)to + (int)v.originY][150][0] - from) <= 1);
    }
    for (int y = 0; y < (int)v.height; y++) {
        const uint8_t *at = got[y + (int)v.originY][150];
        CHECK(y >= rows || at[0] <= v.height * 0.0187); // above the compass, not a second one
        CHECK(at[2] == 0 && abs(at[1] - 150) <= 1);     // no gap, and no shift to the side
    }
    CHECK(whole_rows((MTLViewport){ 0, 8, W, 180, 0, 1 }) == 0); // bars above keep it clear of the camera
    CHECK(whole_rows((MTLViewport){ 0, 0, W, 30, 0, 1 }) == 0);  // too small a picture to lower anything in
    return 0;
}
OBJC
} > "$tmp/check.m"
/usr/bin/clang -fobjc-arc -Wall -Wextra -Werror -isystem "$bridge" "$tmp/check.m" -o "$tmp/check" -framework AppKit -framework Metal
"$tmp/check"
"$tmp/check" on
echo "whole screen: ok"
