// SPDX-License-Identifier: GPL-3.0-or-later
// Self-calibrating live right-stick late-warp estimator for 6-DOF frame extrapolation.
//
// Learns per-axis camera angular gain (radians per unit stick deflection per frame)
// directly from Redstone's measured `RsPose` (now -> before) and the previous frame's
// stick deflection, then predicts the small rotational lead/cancel delta for the
// freshest right-stick reading sampled right before extrapolation.
#pragma once
#include <math.h>
#include <stdint.h>

struct RsLateWarp {
    float gain_yaw;      // rad/frame per unit right-stick X (+rx -> +wy)
    float gain_pitch;    // rad/frame per unit right-stick Y (+ry -> +wx; learns invert-Y automatically)
    uint32_t n_yaw;
    uint32_t n_pitch;
    float prev_rx;
    float prev_ry;
    int prev_valid;
    uint64_t applied;
    uint64_t clamped;
};

static inline void rs_late_warp_reset(struct RsLateWarp *st)
{
    if (!st) return;
    st->prev_rx = 0.0f;
    st->prev_ry = 0.0f;
    st->prev_valid = 0;
}

static inline void rs_late_warp_init(struct RsLateWarp *st)
{
    if (!st) return;
    st->gain_yaw = 0.0f;
    st->gain_pitch = 0.0f;
    st->n_yaw = 0;
    st->n_pitch = 0;
    st->prev_rx = 0.0f;
    st->prev_ry = 0.0f;
    st->prev_valid = 0;
    st->applied = 0;
    st->clamped = 0;
}

static inline void rs_late_warp_update_axis(float *gain, uint32_t *n, float stick_prev, float omega_rad)
{
    const float abs_s = fabsf(stick_prev);
    const float abs_w = fabsf(omega_rad);
    if (abs_s < 0.25f || abs_w < 0.002f || abs_w > 0.35f) return;
    const float est = omega_rad / stick_prev;
    if (!isfinite(est) || fabsf(est) > 0.6f) return;
    if (*n == 0) {
        *gain = est;
    } else {
        const float alpha = (*n < 16u) ? 0.25f : 0.08f;
        *gain = (1.0f - alpha) * (*gain) + alpha * est;
    }
    if (*n < 1000000u) (*n)++;
}

// Extracts the SO(3) axis-angle rotation vector (radians) for the forward step
// (before -> now) from a 3x3 row-major matrix `r` representing now -> before.
static inline void rs_late_warp_omega(const float r[9], float *wx, float *wy, float *wz)
{
    // home = r^T (before -> now).
    const float tr = r[0] + r[4] + r[8];
    float cos_t = (tr - 1.0f) * 0.5f;
    if (cos_t < -1.0f) cos_t = -1.0f;
    if (cos_t > 1.0f) cos_t = 1.0f;
    const float theta = acosf(cos_t);
    // skew(home): home[7]-home[5] = r[5]-r[7], home[2]-home[6] = r[6]-r[2], home[3]-home[1] = r[1]-r[3]
    const float s0 = r[5] - r[7];
    const float s1 = r[6] - r[2];
    const float s2 = r[1] - r[3];
    const float denom = sinf(theta);
    const float k = (theta < 1e-4f) ? 0.5f : (theta / (2.0f * (denom > 1e-6f ? denom : 1e-6f)));
    if (wx) *wx = s0 * k;
    if (wy) *wy = s1 * k;
    if (wz) *wz = s2 * k;
}

// Step 1 of frame sequence: updates online yaw/pitch gain estimates from the
// just-completed camera solve using the PREVIOUS frame's stick reading (`st->prev_rx`, `st->prev_ry`).
static inline void rs_late_warp_update_gain(
    struct RsLateWarp *st,
    float omega_x,
    float omega_y,
    float share,
    int reset)
{
    if (!st) return;
    if (reset) {
        rs_late_warp_reset(st);
        return;
    }
    if (st->prev_valid && share >= 0.45f) {
        rs_late_warp_update_axis(&st->gain_pitch, &st->n_pitch, st->prev_ry, omega_x);
        rs_late_warp_update_axis(&st->gain_yaw, &st->n_yaw, st->prev_rx, omega_y);
    }
}

// Step 3 of frame sequence: commits the stick reading used for this frame so
// the next frame can compute `d_stick = stick_now - prev_stick` and calibrate gain.
static inline void rs_late_warp_commit_frame(
    struct RsLateWarp *st,
    float rx_frame,
    float ry_frame,
    int reset)
{
    if (!st) return;
    if (reset) {
        rs_late_warp_reset(st);
        return;
    }
    st->prev_rx = rx_frame;
    st->prev_ry = ry_frame;
    st->prev_valid = 1;
}

// Convenience wrapper matching the combined update step for tests/callers that do not
// call `rs_late_warp_compute` in between.
static inline void rs_late_warp_update(
    struct RsLateWarp *st,
    float omega_x,
    float omega_y,
    float share,
    int reset,
    float rx_frame,
    float ry_frame)
{
    rs_late_warp_update_gain(st, omega_x, omega_y, share, reset);
    rs_late_warp_commit_frame(st, rx_frame, ry_frame, reset);
}

// Computes a bounded incremental rotational adjustment `(extra_wx, extra_wy)` in
// radians for the extrapolation warp from the delta between the freshest live
// right-stick reading and the previous frame's stick reading.
static inline int rs_late_warp_compute(
    struct RsLateWarp *st,
    float share,
    float rx_now,
    float ry_now,
    float t_extra,
    float *out_wx,
    float *out_wy)
{
    if (out_wx) *out_wx = 0.0f;
    if (out_wy) *out_wy = 0.0f;
    if (!st || !st->prev_valid || share < 0.45f || t_extra <= 0.0f) return 0;

    static const float DEADZONE = 0.04f;
    static const float MAX_RAD = 0.08f; // ~4.5 degrees hard cap
    static const uint32_t MIN_SAMPLES = 6u;

    float d_rx = rx_now - st->prev_rx;
    float d_ry = ry_now - st->prev_ry;
    if (fabsf(d_rx) < DEADZONE) d_rx = 0.0f;
    if (fabsf(d_ry) < DEADZONE) d_ry = 0.0f;

    float wx = 0.0f, wy = 0.0f;
    if (st->n_pitch >= MIN_SAMPLES && d_ry != 0.0f) wx = st->gain_pitch * d_ry * t_extra;
    if (st->n_yaw >= MIN_SAMPLES && d_rx != 0.0f) wy = st->gain_yaw * d_rx * t_extra;

    if (!isfinite(wx)) wx = 0.0f;
    if (!isfinite(wy)) wy = 0.0f;
    int did_clamp = 0;
    if (wx > MAX_RAD) { wx = MAX_RAD; did_clamp = 1; }
    else if (wx < -MAX_RAD) { wx = -MAX_RAD; did_clamp = 1; }
    if (wy > MAX_RAD) { wy = MAX_RAD; did_clamp = 1; }
    else if (wy < -MAX_RAD) { wy = -MAX_RAD; did_clamp = 1; }

    if (did_clamp) st->clamped++;
    if (wx == 0.0f && wy == 0.0f) return 0;
    st->applied++;
    if (out_wx) *out_wx = wx;
    if (out_wy) *out_wy = wy;
    return 1;
}
