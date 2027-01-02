#!/bin/sh
# Check the Metal bridge's presentation rectangle without launching a game.
set -eu
root="$(cd "$(dirname "$0")/../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/hayt-viewport.XXXXXX")"
trap 'rm -f "$tmp/check.m" "$tmp/check"; rmdir "$tmp"' EXIT

{
    printf '%s\n' '#import <AppKit/AppKit.h>' '#import <Metal/Metal.h>' '#include <assert.h>' '#include <math.h>' \
        '#include "whole-screen.h"'
    # The Objective-C source is embedded in the bridge's build script.
    sed -n '/^static BOOL picture_fit_enabled(/,/^}/p; /^static MTLViewport picture_viewport(/,/^}/p' "$root/bridge/metal/bridge-present.h"
    cat <<'OBJC'
static void check_shape(NSUInteger width, NSUInteger height, BOOL fit, NSUInteger pw, NSUInteger ph, MTLViewport expected)
{
    MTLViewport actual = picture_viewport(width, height, fit, pw, ph);
    assert(actual.originX == expected.originX);
    assert(actual.originY == expected.originY);
    assert(actual.width == expected.width);
    assert(actual.height == expected.height);
}

static void check(NSUInteger width, NSUInteger height, BOOL fit, MTLViewport expected)
{
    check_shape(width, height, fit, 1920, 1080, expected);
    check_shape(width, height, fit, 0, 0, expected);
}

// HAYT_WHOLE_SCREEN=1: a picture of a MacBook panel's shape, the strip beside the camera included, reaches every edge.
static void check_whole(BOOL on)
{
    static const struct { NSUInteger w, h; } panels[] = {
        {2560, 1664}, {2880, 1864}, {3024, 1964}, {3456, 2234}, // Air 13", Air 15", Pro 14", Pro 16"
        {1470, 956}, {1710, 1107}, {1512, 982}, {1728, 1117},   // the same in points
        {3024, 1962}, {1512, 981},                              // one point less, as under Mast
    };
    for (size_t i = 0; i < sizeof panels / sizeof panels[0]; i++) {
        const NSUInteger w = panels[i].w, h = panels[i].h;
        const MTLViewport all = {0, 0, w, h, 0, 1}, got = picture_viewport(w, h, YES, 1920, 1248);
        assert(picture_viewport(w, h, YES, 2560, 1664).originX == got.originX);
        if (on) check_shape(w, h, YES, 1920, 1248, all);
        else assert(w * 1248 == h * 1920 || got.width < w || got.height < h);
        assert(picture_viewport(w, h, YES, 1920, 1200).height < h); // 16:10 and 16:9 keep their shape
        assert(picture_viewport(w, h, YES, 1920, 1080).height < h);
    }
    check_shape(1920, 1080, YES, 1920, 1248, (MTLViewport){129, 0, 1661, 1080, 0, 1}); // and 20:13 does on another screen
}

int main(void)
{
    const char *switched = getenv("HAYT_WHOLE_SCREEN");
    const BOOL whole = switched && !strcmp(switched, "1");
    check_whole(whole);
    if (whole) return 0; // what follows is without it
    const char *key = "HAYT_METAL_ASPECT_16_9";
    unsetenv(key);
    check(3024, 1898, picture_fit_enabled(), (MTLViewport){0, 98, 3024, 1701, 0, 1});
    setenv(key, "0", 1);
    check(3024, 1898, picture_fit_enabled(), (MTLViewport){0, 0, 3024, 1898, 0, 1});
    setenv(key, "1", 1);
    check(3024, 1898, picture_fit_enabled(), (MTLViewport){0, 98, 3024, 1701, 0, 1});
    check(2560, 1600, YES, (MTLViewport){0, 80, 2560, 1440, 0, 1});
    check(2560, 1080, YES, (MTLViewport){320, 0, 1920, 1080, 0, 1});
    check(1920, 1080, YES, (MTLViewport){0, 0, 1920, 1080, 0, 1});
    check(1512, 983, YES, (MTLViewport){0, 66, 1512, 850, 0, 1});
    check(2560, 1600, NO,  (MTLViewport){0, 0, 2560, 1600, 0, 1});
    check(1, 1, YES, (MTLViewport){0, 0, 1, 1, 0, 1});
    // A 16:10 picture fills a 16:10 screen, and keeps its shape on another.
    check_shape(1920, 1200, YES, 1920, 1200, (MTLViewport){0, 0, 1920, 1200, 0, 1});
    check_shape(2560, 1600, YES, 3840, 2400, (MTLViewport){0, 0, 2560, 1600, 0, 1});
    // The 13-inch Air's own shape (1470x956 points, a 2560x1664 panel) on a 16:10 mode, and on its own panel.
    check_shape(1920, 1200, YES, 1470, 956, (MTLViewport){37, 0, 1845, 1200, 0, 1});
    check_shape(2560, 1664, YES, 1470, 956, (MTLViewport){1, 0, 2558, 1664, 0, 1});
    check_shape(1470, 956, YES, 1470, 956, (MTLViewport){0, 0, 1470, 956, 0, 1});
    check_shape(1920, 1080, YES, 1920, 1200, (MTLViewport){96, 0, 1728, 1080, 0, 1});
    check_shape(3440, 1440, YES, 1920, 1200, (MTLViewport){568, 0, 2304, 1440, 0, 1});
    // Every M1 to M5 Mac's full screen (below the camera on notched MacBooks), in points and in pixels:
    // a 16:9 picture keeps bars above and below, a 16:10 one fills the MacBooks, and the 16:9 iMac is filled by 16:9.
    static const struct { NSUInteger w, h; MTLViewport wide, tall; } macs[] = {
        {1440,  900, {0,  45, 1440,  810, 0, 1}, {0, 0, 1440,  900, 0, 1}}, // Air 13" M1, Pro 13" M1/M2
        {2880, 1800, {0,  90, 2880, 1620, 0, 1}, {0, 0, 2880, 1800, 0, 1}},
        {1470,  918, {0,  46, 1470,  826, 0, 1}, {1, 0, 1468,  918, 0, 1}}, // Air 13" M2 to M5
        {2940, 1836, {0,  91, 2940, 1653, 0, 1}, {1, 0, 2937, 1836, 0, 1}},
        {2560, 1600, {0,  80, 2560, 1440, 0, 1}, {0, 0, 2560, 1600, 0, 1}},
        {1710, 1074, {0,  56, 1710,  961, 0, 1}, {0, 3, 1710, 1068, 0, 1}}, // Air 13" at 1710x1112 (measured)
        {1710, 1069, {0,  54, 1710,  961, 0, 1}, {0, 0, 1710, 1068, 0, 1}}, // Air 15" M2 to M5
        {2880, 1800, {0,  90, 2880, 1620, 0, 1}, {0, 0, 2880, 1800, 0, 1}},
        {1512,  945, {0,  47, 1512,  850, 0, 1}, {0, 0, 1512,  945, 0, 1}}, // Pro 14"
        {3024, 1890, {0,  94, 3024, 1701, 0, 1}, {0, 0, 3024, 1890, 0, 1}},
        {1728, 1080, {0,  54, 1728,  972, 0, 1}, {0, 0, 1728, 1080, 0, 1}}, // Pro 16"
        {3456, 2160, {0, 108, 3456, 1944, 0, 1}, {0, 0, 3456, 2160, 0, 1}},
        {2240, 1260, {0,   0, 2240, 1260, 0, 1}, {112, 0, 2016, 1260, 0, 1}}, // iMac 24"
        {4480, 2520, {0,   0, 4480, 2520, 0, 1}, {224, 0, 4032, 2520, 0, 1}},
    };
    for (size_t i = 0; i < sizeof macs / sizeof macs[0]; i++) {
        check_shape(macs[i].w, macs[i].h, YES, 1920, 1080, macs[i].wide);
        check_shape(macs[i].w, macs[i].h, YES, 1920, 1200, macs[i].tall);
        check_shape(macs[i].w, macs[i].h, NO, 1920, 1200, (MTLViewport){0, 0, macs[i].w, macs[i].h, 0, 1});
    }
}
OBJC
} > "$tmp/check.m"

/usr/bin/clang -Wall -Wextra -Werror -isystem "$root/bridge/metal" "$tmp/check.m" -framework AppKit -o "$tmp/check"
env -u HAYT_WHOLE_SCREEN "$tmp/check"
HAYT_WHOLE_SCREEN=0 "$tmp/check"
HAYT_WHOLE_SCREEN=1 "$tmp/check"
echo "Metal picture viewport tests passed"
