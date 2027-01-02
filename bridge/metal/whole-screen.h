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
// The title's window has no shadow meanwhile: macOS draws a light line around the window with it, which would be seen along the
// display's edges.
static void whole_back_main(NSWindow *w, BOOL wanted)
{
    static NSWindow *back;
    if (!wanted || !w || !w.screen) {
        back.parentWindow.hasShadow = YES;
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
    if (w.hasShadow) w.hasShadow = NO;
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

// The highest thing of the title's that matters is the round mark of its compass, 1.87 % of the height from the top (its menus' words
// begin at 3.17 %), and the camera's strip (`hidden` points of a window `window` high) is higher than that. So many points lower there
// are four between the two; 0 where nothing is hidden.
static double whole_lower_points(double window, double hidden)
{
    return hidden > 0 ? fmin(fmax(hidden + 4 - window * 0.0187, 0), window * 0.03) : 0;
}

// In rows of the drawable, written on the main thread and read by the presenting one: how much of it lies beside the camera, and how
// much lower the top of the interface goes.
static _Atomic int whole_hidden, whole_lower;
// The title has drawn its world: what it shows before that are whole pictures, and they stay where they are. An upscale says so, or, where
// the title upscales by itself, hayt.exe by the draws (crates/hayt-gpu/src/metal/world.rs).
static _Atomic int whole_world;

// On the main thread, when the layer gets its size. Under Mast there is no `view`, and the layer fills the window.
static void whole_look(NSWindow *window, NSView *view, CGSize points, CGSize pixels)
{
    if (!whole_screen()) return;
    if (![view isKindOfClass:[NSView class]] || view.window != window) view = window.contentView;
    NSScreen *screen = window.screen;
    double hidden = 0;
    if (view && screen && screen.safeAreaInsets.top > 0) {
        const double strip = screen.safeAreaInsets.top;
        const double top = NSMaxY([window convertRectToScreen:[view convertRect:view.bounds toView:nil]]);
        hidden = fmin(fmax(top - (NSMaxY(screen.frame) - strip), 0), strip);
    }
    const double scale = points.height >= 1 ? pixels.height / points.height : 0;
    const int rows = (int)lround(whole_lower_points(points.height, hidden) * scale);
    atomic_store(&whole_hidden, (int)lround(hidden * scale));
    if (atomic_exchange(&whole_lower, rows) != rows)
        fprintf(stderr, "hayt_metal: whole screen: %.0fx%.0f points, %.0f of them beside the camera, interface %d rows lower\n",
                points.width, points.height, hidden, rows);
}

// How many rows lower than the picture at `v` the interface goes. A picture with bars above it is clear of the camera.
static int whole_rows(MTLViewport v)
{
    const int rows = atomic_load_explicit(&whole_lower, memory_order_relaxed);
    return rows > 0 && v.originY < 1 && rows * 8 < v.height && atomic_load_explicit(&whole_world, memory_order_relaxed) ? rows : 0;
}

// How far from the picture's top one of Hayt's own panels goes: `inset` is its usual distance. The one in the middle of the top
// (`place` 2) would be behind the camera.
static float whole_panel_top(uint64_t place, float inset, MTLViewport v)
{
    return place == 2 && v.originY < 1 ? inset + (float)atomic_load_explicit(&whole_hidden, memory_order_relaxed) : inset;
}

// Where a row of the interface is shown, both as shares of the picture's height, `lower` the share it goes down at the top. As far as
// WHOLE_HEAD (the compass, the bar of a menu) everything goes down as it is. From there to WHOLE_STILL it comes closer together by
// about 5 %, and below that it stays where the title put it: the sight is where the shots go, and nothing is lost at the bottom.
#define WHOLE_HEAD 0.082
#define WHOLE_STILL 0.45
static double whole_shown(double at, double lower)
{
    if (at <= WHOLE_HEAD) return at + lower;
    return at >= WHOLE_STILL ? at : WHOLE_STILL - (WHOLE_STILL - at) * (WHOLE_STILL - WHOLE_HEAD - lower) / (WHOLE_STILL - WHOLE_HEAD);
}

// Draws the interface (`draw`) over a picture at `v`; `place` sets the encoder's viewport and scissor. The rows that get free at
// the top show what the interface has above its compass, so the back of a menu still goes up to the edge. Every picture on the screen
// goes through here, the title's own and the made ones: the interface would tremble between them otherwise.
static void whole_interface(MTLViewport v, void (^place)(MTLViewport view, MTLScissorRect cut), void (^draw)(void))
{
    const NSUInteger rows = whole_rows(v), x = v.originX, y = v.originY, w = v.width, h = v.height;
    if (!rows) { draw(); return; }
    const double lower = (double)rows / v.height;
    const NSUInteger head = lround(whole_shown(WHOLE_HEAD, lower) * v.height), still = lround(WHOLE_STILL * v.height);
    const double free = fmin(rows, v.height * 0.016), closer = (WHOLE_STILL - WHOLE_HEAD - lower) / (WHOLE_STILL - WHOLE_HEAD);
    const struct { NSUInteger from, to; double origin, scale; } parts[] = {
        { 0, rows, 0, rows / free },
        { rows, head, rows, 1 },
        { head, still, WHOLE_STILL * v.height * (1 - closer), closer },
        { still, h, 0, 1 },
    };
    for (size_t i = 0; i < sizeof parts / sizeof parts[0]; i++) {
        place((MTLViewport){ v.originX, v.originY + parts[i].origin, v.width, v.height * parts[i].scale, 0, 1 },
              (MTLScissorRect){ x, y + parts[i].from, w, parts[i].to - parts[i].from });
        draw();
    }
    place(v, (MTLScissorRect){ x, y, w, h });
}
