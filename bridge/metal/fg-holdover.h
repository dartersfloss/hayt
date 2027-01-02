// SPDX-License-Identifier: GPL-3.0-or-later
// Bounded hitch-resilient holdover frame policy for the async Metal 4 FG presenter.
//
// When a real frame stalls beyond ~1.5x EMA (at least 50 ms), lets the serial presenter
// emit up to 2 short extrapolated holdover frames (t = 0.5, 1.0) capped at 100 ms total
// so brief shader/streaming hitches stay smooth without letting hard freezes drift.
#pragma once
#include <math.h>
#include <stdint.h>

enum { FG_HOLDOVER_MAX_FRAMES = 2 };
static const double FG_HOLDOVER_MIN_STALL_S = 0.050;
static const double FG_HOLDOVER_MAX_SPAN_S = 0.100;
static const float FG_HOLDOVER_MIN_SHARE = 0.45f;

static inline double fg_holdover_deadline_s(double ema_dt)
{
    double base = (isfinite(ema_dt) && ema_dt > 0.008 && ema_dt < 0.125) ? ema_dt : (1.0 / 30.0);
    double target = base * 1.5;
    if (target < FG_HOLDOVER_MIN_STALL_S) target = FG_HOLDOVER_MIN_STALL_S;
    if (target > FG_HOLDOVER_MAX_SPAN_S) target = FG_HOLDOVER_MAX_SPAN_S;
    return target;
}

static inline int fg_holdover_can_fire(
    int enabled,
    float share,
    int active,
    int fired_count,
    double elapsed_s,
    double ema_dt,
    float *t_extra_out)
{
    if (t_extra_out) *t_extra_out = 0.0f;
    if (!enabled || !active) return 0;
    if (share < FG_HOLDOVER_MIN_SHARE) return 0;
    if (fired_count < 0 || fired_count >= FG_HOLDOVER_MAX_FRAMES) return 0;
    if (!isfinite(elapsed_s) || elapsed_s < fg_holdover_deadline_s(ema_dt)) return 0;
    if (elapsed_s > FG_HOLDOVER_MAX_SPAN_S) return 0;
    if (t_extra_out) *t_extra_out = (fired_count == 0) ? 0.5f : 1.0f;
    return 1;
}
