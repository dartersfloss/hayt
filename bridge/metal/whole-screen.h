// HAYT_WHOLE_SCREEN=1: borderless covers all of its display, the strip beside a MacBook's camera included (the window is made in
// crates/hayt-hle/src/modules/lifecycle.rs). Here: what Mast needs for it, a picture of about the screen's shape reaching its
// edges, and the top of the title's interface shown a little lower where the camera would hide it. Adapted from earlier
// GPL-3.0-or-later projects (see NOTICE). Measured on Apple family 10 (M5) only.
#pragma once
#include <stdatomic.h>

static BOOL whole_screen(void)
{
    static int on = -1;
    if (on < 0) { const char *e = getenv("HAYT_WHOLE_SCREEN"); on = e && !strcmp(e, "1"); }
    return on;
}

// Mast gives a window that covers its display macOS's own full screen, which ends below the camera, so there the title's window
// ends one point above the bottom (`cover_height`, crates/hayt-hle/src/display_mode.rs). This black window lies behind it: nobody
// sees the desktop in that row, and macOS, which turns Game Mode on for a covered display only, does so. Main thread.
static void whole_back_main(NSWindow *w, BOOL wanted)
{
    static NSWindow *back;
    if (!wanted || !w || !w.screen) {
        [back.parentWindow removeChildWindow:back];
        [back orderOut:nil];
        return;
    }
    if (!back) {
        back = [[NSWindow alloc] initWithContentRect:w.screen.frame styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
        back.releasedWhenClosed = NO;
        back.backgroundColor = NSColor.blackColor;
        back.hasShadow = NO;
        back.ignoresMouseEvents = YES;
        back.collectionBehavior = NSWindowCollectionBehaviorFullScreenNone | NSWindowCollectionBehaviorIgnoresCycle;
    }
    if (!NSEqualRects(back.frame, w.screen.frame)) [back setFrame:w.screen.frame display:YES];
    if (back.parentWindow != w) {
        [back.parentWindow removeChildWindow:back];
        [w addChildWindow:back ordered:NSWindowBelow]; // and so it moves, hides and minimizes with the title's
    }
    if (back.level != w.level) {
        back.level = w.level;
        [back orderWindow:NSWindowBelow relativeTo:w.windowNumber];
    }
}

// Whether a `pw` x `ph` picture takes all of `width` x `height` although the two shapes differ a little. The MacBooks' panels are
// 1.538 to 1.547 wide for 1 high, and 20:13 (1920x1248) is within about 1 % of each: nobody sees that, but bars of a few pixels.
static BOOL whole_covers(NSUInteger width, NSUInteger height, NSUInteger pw, NSUInteger ph)
{
    const double across = (double)width * ph, down = (double)height * pw;
    return whole_screen() && pw && ph && fabs(across - down) <= down * 0.0105;
}
