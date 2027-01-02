#!/bin/sh
# Standalone unit test for bridge/metal/fg-pacing.h (no Metal device or title files needed).
set -eu
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

cat > "$TMP/test_pacing.c" <<'C'
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include "fg-pacing.h"

static void run_scenario(double least, double fine, double fps, int most, int expect_row_gt1, int expect_blind_test)
{
    FGPlan s = { .least = least, .fine = fine, .own = 1, .any = 1, .most = most };
    double t = 10.0;
    double dt = 1.0 / fps;
    int saw_multi = 0;
    int sum_made = 0;
    int measured = 0;
    double prev_real = 0.0;

    for (int i = 0; i < 120; i++) {
        double called = t;
        int ask = plan_many(&s, called);
        FGPair p = { .many = ask };
        int planned = plan_pair(&s, &p, called, 0.0, 0, i == 0);
        p.given = called + 0.002;
        p.begun = called + 0.003;
        p.ready = called + 0.010;
        plan_done(&s, &p);

        if (planned && p.row) {
            double last = 0.0;
            for (int k = 0; k < p.n; k++) {
                assert(p.part[k] >= 0.079 && p.part[k] <= 0.921);
                if (k > 0) assert(p.at[k] >= last - 1e-9);
                last = p.at[k];
                p.got[k] = p.ready;
                p.was[k] = p.at[k];
            }
            if (p.n > 1) saw_multi = 1;
            p.got[PLAN_MOST] = p.ready;
            p.shown_real = p.real;
            p.shown_made = p.n ? p.was[0] : p.real;
            if (i >= 60) { sum_made += p.n; measured++; }
        } else if (planned) {
            p.got[0] = p.ready;
            p.shown_made = p.made;
            p.shown_real = p.real;
            if (expect_blind_test && i == 25) {
                // Simulate a display that presents before the GPU finished.
                p.shown_made = p.ready - 0.001;
                plan_shown(&s, &p);
                assert(s.blind == 1);
                assert(s.way >= PLAN_SPARE - 1e-9);
                return;
            }
            if (i >= 60) { sum_made += 1; measured++; }
        } else {
            p.shown_made = called + 0.012;
            p.shown_real = fmax(prev_real + least, called + 0.016);
        }
        prev_real = p.shown_real;
        plan_shown(&s, &p);
        assert(isfinite(s.way) && s.way >= 0.0 && s.way < 0.1);
        t += dt;
    }

    if (expect_row_gt1) {
        assert(saw_multi && measured > 0);
        double avg = (double)sum_made / (double)measured;
        assert(avg >= 1.5 && avg <= (double)most + 0.01);
        printf("fg-pacing: %.0fHz(fine=%.1fms) @ %.0ffps most=%d -> avg_made=%.2f way=%.2fms ok\n",
               1.0 / least, fine * 1e3, fps, most, avg, s.way * 1e3);
    } else {
        printf("fg-pacing: %.0fHz @ %.0ffps most=%d -> avg_made=%.2f blind=%d way=%.2fms ok\n",
               1.0 / least, fps, most, measured ? (double)sum_made / (double)measured : 0.0, s.blind, s.way * 1e3);
    }
}

static void run_ane_jitter_scenario(void)
{
    // 240 Hz VRR display (least = 4.167 ms, fine = 2.083 ms) at 30 FPS with ANE p50=14.1 ms, p95=16.8 ms jitter.
    const double least = 1.0 / 240.0, fine = 1.0 / 480.0, dt = 1.0 / 30.0;
    FGPlan s = { .least = least, .fine = fine, .own = 1, .any = 1, .most = 3 };
    double t = 10.0;
    int first_4x = -1, known_resets = 0, prev_known = 0;
    for (int i = 0; i < 300; i++) {
        double called = t;
        // Simulate realistic ANE jitter: mostly 13.5..14.8 ms, with periodic 16.5..17.0 ms p95 tail.
        double lat = (i % 13 == 0) ? 0.0168 : (i % 7 == 0) ? 0.0156 : (0.0138 + 0.0003 * (i % 4));
        if (i >= 2) {
            s.sure = called + 0.0180; // rt_done p95 + 1 ms compose
            s.sure_took = dt;
        }
        int ask = plan_many(&s, called);
        if (ask == 3 && first_4x < 0) first_4x = i;
        FGPair p = { .many = ask };
        int planned = plan_pair(&s, &p, called, 0.0, 0, i == 0);
        p.given = called;
        p.begun = called + lat - 0.0004;
        p.ready = called + lat;
        plan_done(&s, &p);

        if (planned && p.row) {
            for (int k = 0; k < p.n; k++) {
                p.got[k] = p.ready;
                p.was[k] = fmax(p.at[k], p.ready + 0.001);
            }
            p.got[PLAN_MOST] = p.ready;
            p.shown_real = fmax(p.real, (p.n ? p.was[p.n - 1] : p.ready) + least);
            p.shown_made = p.n ? p.was[0] : p.shown_real;
        } else if (planned) {
            p.got[0] = p.ready;
            p.shown_made = fmax(p.made, p.ready + 0.001);
            p.shown_real = fmax(p.real, p.shown_made + least);
        } else {
            p.shown_made = p.ready + 0.001;
            p.shown_real = p.shown_made + least;
        }
        plan_shown(&s, &p);
        if (prev_known >= PLAN_KNOWN && s.known < PLAN_KNOWN) known_resets++;
        prev_known = s.known;
        t += dt;
    }
    assert(first_4x >= 0 && first_4x <= 30);
    assert(known_resets == 0);
    assert(s.many == 3);
    printf("fg-pacing: 240Hz VRR ANE jitter (p50=14.1ms p95=16.8ms) -> 4x at frame %d, resets=%d ok\n",
           first_4x, known_resets);
}

static void run_vrr_composited_switch_scenario(void)
{
    // 240 Hz VRR display toggling between Direct-to-Display VRR (shown = plan_ask - 1.2 ms, shift=0)
    // and temporary WindowServer compositing (+1 vblank = +4.167 ms shift on a fixed 240 Hz grid).
    const double least = 1.0 / 240.0, fine = 1.0 / 480.0, dt = 1.0 / 30.0;
    FGPlan s = { .least = least, .fine = fine, .own = 1, .any = 1, .most = 3 };
    double t = 10.0;
    double grid_base = 10.0;
    int locked_phase1 = 0, saw_composited_reset = 0, shift_cleared_at = -1, recovered_at = -1;

    for (int i = 0; i < 260; i++) {
        double called = t;
        s.sure = called + 0.022;
        s.sure_took = dt;
        int ask = plan_many(&s, called);
        FGPair p = { .many = ask };
        int planned = plan_pair(&s, &p, called, 0.0, 0, i == 0);
        p.given = called;
        p.begun = called + 0.0145;
        p.ready = called + 0.0150;
        plan_done(&s, &p);

        const int composited = (i >= 80 && i < 140);
        if (i == 80) grid_base = s.seen;

        if (planned && p.row) {
            double prev_t = p.ready + 0.001;
            for (int k = 0; k < p.n; k++) {
                p.got[k] = p.ready;
                double req = plan_ask(&p, p.at[k]);
                double shown;
                if (composited) {
                    double target = req + least;
                    shown = grid_base + ceil((target - grid_base) / least - 1e-6) * least;
                } else {
                    shown = req - 0.0012;
                }
                if (shown < prev_t) shown = prev_t;
                p.was[k] = shown;
                prev_t = shown + least;
            }
            p.got[PLAN_MOST] = p.ready;
            double req_r = plan_ask(&p, p.real);
            double shown_r = composited
                ? (grid_base + ceil((req_r + least - grid_base) / least - 1e-6) * least)
                : (req_r - 0.0012);
            if (shown_r < prev_t) shown_r = prev_t;
            p.shown_real = shown_r;
            p.shown_made = p.n ? p.was[0] : p.shown_real;
        } else if (planned) {
            p.got[0] = p.ready;
            double req_m = plan_ask(&p, p.made);
            double req_r = plan_ask(&p, p.real);
            double shown_m = composited
                ? (grid_base + ceil((req_m + least - grid_base) / least - 1e-6) * least)
                : (req_m - 0.0012);
            if (shown_m < p.ready + 0.001) shown_m = p.ready + 0.001;
            double shown_r = composited
                ? (grid_base + ceil((req_r + least - grid_base) / least - 1e-6) * least)
                : (req_r - 0.0012);
            if (shown_r < shown_m + least) shown_r = shown_m + least;
            p.shown_made = shown_m;
            p.shown_real = shown_r;
        } else {
            p.shown_made = p.ready + 0.001;
            p.shown_real = p.shown_made + least;
        }

        int prev_known = s.known;
        plan_shown(&s, &p);
        if (i < 80 && s.many == 3) locked_phase1 = 1;
        if (composited && prev_known >= PLAN_KNOWN && s.known == 0) {
            saw_composited_reset = 1;
            assert(s.way <= least + 1e-6);
        }
        if (i >= 140 && shift_cleared_at < 0 && s.shift < 0.0005) shift_cleared_at = i - 140;
        if (i >= 140 && recovered_at < 0 && s.many == 3 && s.known >= PLAN_KNOWN) recovered_at = i - 140;
        t += dt;
    }

    assert(locked_phase1);
    assert(saw_composited_reset);
    assert(shift_cleared_at >= 0 && shift_cleared_at <= 10);
    assert(recovered_at >= 0 && recovered_at <= 90);
    assert(s.many == 3);
    printf("fg-pacing: 240Hz VRR composited<->direct switch -> shift cleared in %d frames, 4x recovered in %d frames ok\n",
           shift_cleared_at, recovered_at);
}

static void run_fps_cap_scenario(double least, double fine, double native_fps, double cap_fps, int most, double want_min_avg, double want_max_avg, const char *label)
{
    FGPlan s = {
        .least = least,
        .fine = fine,
        .limit = 1.0 / native_fps,
        .cap = 1.0 / cap_fps,
        .own = 1,
        .any = 1,
        .most = most,
    };
    double t = 10.0;
    double dt = 1.0 / native_fps;
    int sum_made = 0;
    int measured = 0;
    int max_made = 0;

    for (int i = 0; i < 140; i++) {
        double called = t;
        int ask = plan_many(&s, called);
        FGPair p = { .many = ask };
        int planned = plan_pair(&s, &p, called, 0.0, 0, i == 0);
        p.given = called + 0.002;
        p.begun = called + 0.003;
        p.ready = called + 0.010;
        plan_done(&s, &p);

        if (planned && p.row) {
            for (int k = 0; k < p.n; k++) {
                p.got[k] = p.ready;
                p.was[k] = p.at[k];
            }
            p.got[PLAN_MOST] = p.ready;
            p.shown_real = p.real;
            p.shown_made = p.n ? p.was[0] : p.real;
            if (i >= 60) {
                sum_made += p.n;
                if (p.n > max_made) max_made = p.n;
                measured++;
            }
        } else if (planned) {
            p.got[0] = p.ready;
            p.shown_made = p.made;
            p.shown_real = p.real;
            if (i >= 60) {
                sum_made += 1;
                if (max_made < 1) max_made = 1;
                measured++;
            }
        } else {
            p.shown_made = called + 0.012;
            p.shown_real = fmax(s.seen + least, called + 0.016);
        }
        plan_shown(&s, &p);
        t += dt;
    }

    assert(measured > 0);
    double avg = (double)sum_made / (double)measured;
    assert(avg >= want_min_avg && avg <= want_max_avg);
    printf("fg-pacing: %s -> avg_made=%.2f max_made=%d ok\n", label, avg, max_made);
}

static void run_adaptive_scenario(double least, double fine, double native_fps, double want_min_avg, double want_max_avg, const char *label)
{
    FGPlan s = { .least = least, .fine = fine, .own = 1, .any = 1, .most = 3, .adaptive = 1 };
    double dt = 1.0 / native_fps;
    double gpu_work = 0.012;
    double t = 1.0;
    double last_real = t;
    long sum_made = 0;
    int measured = 0, max_made = 0;

    for (int i = 0; i < 360; i++) {
        int ask = plan_many(&s, t);
        FGPair p = { .many = ask };
        int planned = plan_pair(&s, &p, t, 0.0, 0, i == 0);
        p.given = t + 0.001;
        p.begun = t + 0.002;
        p.ready = t + gpu_work;
        plan_done(&s, &p);

        int count = planned && p.row ? p.n : (planned ? 1 : 0);
        double real_at = planned ? p.real : (p.ready + 0.004);
        double real_shown = fmax(real_at, p.ready + 0.004);
        if (fine > 0.0) real_shown = ceil(real_shown / fine) * fine;
        if (planned && p.row) {
            for (int k = 0; k < p.n; k++) {
                p.got[k] = p.ready + 0.001;
                double w = fmax(p.at[k], p.ready + 0.002);
                if (fine > 0.0) w = ceil(w / fine) * fine;
                p.was[k] = (w <= real_shown - least * 0.8) ? w : 0.0;
            }
            p.got[PLAN_MOST] = p.ready + 0.001;
        } else {
            p.got[0] = p.ready + 0.001;
            p.shown_made = fmax(planned ? p.made : p.ready + 0.002, p.ready + 0.002);
        }
        p.shown_real = real_shown;
        if (i >= 120) {
            sum_made += count;
            if (count > max_made) max_made = count;
            measured++;
            assert(real_shown - last_real < 3.0 * dt);
        }
        last_real = real_shown;
        plan_shown(&s, &p);
        t += dt;
    }

    assert(measured > 0);
    double avg = (double)sum_made / (double)measured;
    if (!(avg >= want_min_avg && avg <= want_max_avg)) {
        fprintf(stderr, "fg-pacing FAIL %s: avg_made=%.2f (want [%.2f, %.2f]) max_made=%d\n", label, avg, want_min_avg, want_max_avg, max_made);
        assert(0);
    }
    printf("fg-pacing: %s -> avg_made=%.2f max_made=%d ok\n", label, avg, max_made);
}

static void run_low_power_mismatch_scenario(void)
{
    // ProMotion 120 Hz nominal (least=8.33ms, fine=4.17ms) starting at 120 Hz, dropping into Low Power Mode
    // (60 Hz / 16.67ms panel steps), then restoring back to 120 Hz. Verifies obs_least adapts cleanly to 60 Hz,
    // stays smooth at 2x, and recovers back to 120 Hz / 4x via the periodic re-probe.
    const double nom_least = 1.0 / 120.0, nom_fine = 1.0 / 240.0, dt = 1.0 / 30.0;
    FGPlan s = { .least = nom_least, .fine = nom_fine, .own = 1, .any = 1, .most = 3 };
    double t = 10.0;
    int adapted_60 = 0, restored_120 = 0;
    int phase_60_mades = 0, phase_60_n = 0;
    int phase_120_mades = 0, phase_120_n = 0;
    double last_shown = 10.0;

    for (int i = 0; i < 760; i++) {
        const double panel_step = (i >= 60 && i < 320) ? (1.0 / 60.0) : nom_least;
        int ask = plan_many(&s, t);
        FGPair p = { .many = ask };
        int planned = plan_pair(&s, &p, t, 0.0, 0, i == 0);
        p.given = t + 0.001;
        p.begun = t + 0.002;
        p.ready = t + 0.006;
        plan_done(&s, &p);

        if (planned && p.row) {
            double prev_t = fmax(last_shown + panel_step, p.ready + 0.002);
            for (int k = 0; k < p.n; k++) {
                p.got[k] = p.ready;
                double w = ceil(fmax(p.at[k], prev_t) / panel_step - 1e-6) * panel_step;
                p.was[k] = w;
                prev_t = w + panel_step;
            }
            p.got[PLAN_MOST] = p.ready;
            double wr = ceil(fmax(p.real, prev_t) / panel_step - 1e-6) * panel_step;
            p.shown_real = wr;
            p.shown_made = p.n ? p.was[0] : wr;
            if (i >= 160 && i < 320) { phase_60_mades += p.n; phase_60_n++; }
            if (i >= 640) { phase_120_mades += p.n; phase_120_n++; }
        } else if (planned) {
            p.got[0] = p.ready;
            p.got[1] = p.ready;
            double wm = ceil(fmax(p.made, fmax(last_shown + panel_step, p.ready + 0.002)) / panel_step - 1e-6) * panel_step;
            double wr = ceil(fmax(p.real, wm + panel_step) / panel_step - 1e-6) * panel_step;
            p.shown_made = wm;
            p.shown_real = wr;
            if (i >= 160 && i < 320) { phase_60_mades += 1; phase_60_n++; }
            if (i >= 640) { phase_120_mades += 1; phase_120_n++; }
        } else {
            p.shown_made = p.ready + 0.002;
            p.shown_real = ceil(fmax(last_shown + panel_step, p.ready + 0.002) / panel_step - 1e-6) * panel_step;
            if (i >= 160 && i < 320) { phase_60_mades += (ask > 0 ? 1 : 0); phase_60_n++; }
            if (i >= 640) { phase_120_mades += (ask > 0 ? 1 : 0); phase_120_n++; }
        }
        last_shown = p.shown_real;
        plan_shown(&s, &p);
        if (i >= 60 && i < 320 && s.obs_least > 0.015 && s.obs_least < 0.0185) adapted_60 = 1;
        if (i >= 600 && s.obs_least == 0.0 && s.many >= 2) restored_120 = 1;
        t += dt;
    }

    assert(adapted_60);
    assert(restored_120);
    assert(phase_60_n > 0 && phase_120_n > 0);
    double avg_60 = (double)phase_60_mades / (double)phase_60_n;
    double avg_120 = (double)phase_120_mades / (double)phase_120_n;
    assert(avg_60 >= 0.8 && avg_60 <= 1.25);
    assert(avg_120 >= 2.0);
    printf("fg-pacing: LPM 120Hz->60Hz->120Hz mismatch -> avg_60=%.2f avg_120=%.2f ok\n", avg_60, avg_120);
}

static void run_external_vrr_step_mismatch_scenario(void)
{
    // External VRR display reporting 120 Hz nominal (least=8.33ms, fine=0.0) while enforcing 100 Hz (10 ms) minimum spacing.
    // Requesting 4x at 30 fps (8.33 ms spacing) hits the 10 ms panel floor; obs_least adapts and settles at 3x.
    const double nom_least = 1.0 / 120.0, actual_step = 1.0 / 100.0, dt = 1.0 / 30.0;
    FGPlan s = { .least = nom_least, .fine = 0.0, .own = 1, .any = 1, .most = 3 };
    double t = 10.0, last_shown = 10.0;
    int adapted = 0, sum_made = 0, measured = 0;

    for (int i = 0; i < 240; i++) {
        int ask = plan_many(&s, t);
        FGPair p = { .many = ask };
        int planned = plan_pair(&s, &p, t, 0.0, 0, i == 0);
        p.given = t + 0.001;
        p.begun = t + 0.002;
        p.ready = t + 0.005;
        plan_done(&s, &p);

        if (planned && p.row) {
            double prev_t = fmax(last_shown + actual_step, p.ready + 0.001);
            for (int k = 0; k < p.n; k++) {
                p.got[k] = p.ready;
                double w = fmax(p.at[k], prev_t);
                p.was[k] = w;
                prev_t = w + actual_step;
            }
            p.got[PLAN_MOST] = p.ready;
            p.shown_real = fmax(p.real, prev_t);
            p.shown_made = p.n ? p.was[0] : p.shown_real;
            if (i >= 140) { sum_made += p.n; measured++; }
        } else if (planned) {
            p.got[0] = p.ready;
            p.got[1] = p.ready;
            p.shown_made = fmax(p.made, fmax(last_shown + actual_step, p.ready + 0.001));
            p.shown_real = fmax(p.real, p.shown_made + actual_step);
            if (i >= 140) { sum_made += 1; measured++; }
        } else {
            p.shown_made = p.ready + 0.001;
            p.shown_real = fmax(last_shown + actual_step, p.ready + 0.002);
        }
        last_shown = p.shown_real;
        plan_shown(&s, &p);
        if (s.obs_least > 0.0096 && s.obs_least < 0.0110) adapted = 1;
        t += dt;
    }

    assert(adapted && measured > 0);
    double avg = (double)sum_made / (double)measured;
    assert(avg >= 1.9);
    printf("fg-pacing: external VRR 120Hz->100Hz mismatch -> obs_hz=%.1f avg_made=%.2f ok\n", 1.0 / s.obs_least, avg);
}

static void run_vrr_late_spike_scenario(int adaptive, double fps, int most, const char *label)
{
    const double least = 1.0 / 120.0, dt = 1.0 / fps;
    FGPlan s = { .least = least, .fine = 0.0, .own = 1, .any = 1, .most = most, .adaptive = adaptive };
    double t = 10.0;
    int sum_post = 0, n_post = 0, known_after_spike = 0;

    for (int i = 0; i < 200; i++) {
        int ask = plan_many(&s, t);
        FGPair p = { .many = ask };
        int planned = plan_pair(&s, &p, t, 0.0, 0, i == 0);
        p.given = t + 0.001;
        p.begun = t + 0.002;
        p.ready = t + 0.008;
        plan_done(&s, &p);

        const double spike = (i == 120) ? 0.010 : 0.0;
        if (planned && p.row) {
            for (int k = 0; k < p.n; k++) {
                p.got[k] = p.ready;
                p.was[k] = p.at[k];
            }
            p.got[PLAN_MOST] = p.ready;
            p.shown_real = p.real + spike;
            p.shown_made = p.n ? p.was[0] : p.shown_real;
            if (i >= 122) { sum_post += p.n; n_post++; }
        } else if (planned) {
            p.got[0] = p.ready;
            p.got[1] = p.ready;
            p.shown_made = p.made;
            p.shown_real = p.real + spike;
            if (i >= 122) { sum_post += 1; n_post++; }
        } else {
            p.shown_made = p.ready + 0.001;
            p.shown_real = p.ready + 0.004 + spike;
        }
        plan_shown(&s, &p);
        if (i == 120) known_after_spike = s.known;
        t += dt;
    }

    assert(s.vrr_resets > 0);
    assert(known_after_spike >= PLAN_KNOWN);
    assert(n_post > 0);
    double avg_post = (double)sum_post / (double)n_post;
    assert(avg_post >= 1.6);
    printf("fg-pacing: %s -> vrr_resets=%d known_after=%d avg_post=%.2f ok\n",
           label, s.vrr_resets, known_after_spike, avg_post);
}

int main(void)
{
    // 60 Hz fixed: 30 fps (2x), 35 fps (2x row-of-one fractional-t), 40 fps (no multi-frame pileup).
    run_scenario(1.0 / 60.0, 1.0 / 60.0, 30.0, 1, 0, 0);
    run_scenario(1.0 / 60.0, 1.0 / 60.0, 35.0, 1, 0, 0);
    run_scenario(1.0 / 60.0, 1.0 / 60.0, 40.0, 2, 0, 0);

    // 120 Hz fixed and ProMotion (fine = 1/240) across 28..42 fps.
    run_scenario(1.0 / 120.0, 1.0 / 120.0, 28.0, 3, 1, 0);
    run_scenario(1.0 / 120.0, 1.0 / 120.0, 32.0, 3, 1, 0);
    run_scenario(1.0 / 120.0, 1.0 / 120.0, 38.0, 2, 1, 0);
    run_scenario(1.0 / 120.0, 1.0 / 120.0, 42.0, 3, 1, 0);
    run_scenario(1.0 / 120.0, 1.0 / 240.0, 32.0, 3, 1, 0);
    run_scenario(1.0 / 120.0, 1.0 / 240.0, 38.0, 2, 1, 0);

    // Blind display detection.
    run_scenario(1.0 / 120.0, 1.0 / 120.0, 30.0, 1, 0, 1);

    // 240 Hz VRR with ANE p50->p95 jitter via FGPlan.sure.
    run_ane_jitter_scenario();
    // 240 Hz VRR composited (+1 vblank shift) <-> Direct-to-Display VRR recovery.
    run_vrr_composited_switch_scenario();

    // Displayed FPS cap + native frame-rate limit coordination on 120 Hz ProMotion.
    run_fps_cap_scenario(1.0 / 120.0, 1.0 / 240.0, 30.0, 60.0, 3, 0.99, 1.01, "120Hz cap=60 limit=30 most=3 (stays 2x)");
    run_fps_cap_scenario(1.0 / 120.0, 1.0 / 240.0, 30.0, 90.0, 3, 1.99, 2.01, "120Hz cap=90 limit=30 most=3 (stays 3x)");
    run_fps_cap_scenario(1.0 / 120.0, 1.0 / 240.0, 40.0, 120.0, 2, 1.90, 2.05, "120Hz cap=120 limit=40 most=2 (steady 3x)");

    // Target-Hz adaptive fractional Redstone FG (HAYT_FG_MULTIPLIER=auto) across ProMotion, VRR, and fixed 60 Hz.
    run_adaptive_scenario(1.0 / 120.0, 1.0 / 240.0, 35.0, 1.80, 2.70, "adaptive 120Hz ProMotion @ 35fps");
    run_adaptive_scenario(1.0 / 120.0, 1.0 / 240.0, 40.0, 1.60, 2.30, "adaptive 120Hz ProMotion @ 40fps");
    run_adaptive_scenario(1.0 / 120.0, 1.0 / 240.0, 48.0, 1.00, 1.80, "adaptive 120Hz ProMotion @ 48fps");
    run_adaptive_scenario(1.0 / 120.0, 0.0,         37.0, 1.60, 2.60, "adaptive 120Hz VRR @ 37fps");
    run_adaptive_scenario(1.0 / 120.0, 0.0,         48.0, 0.95, 1.70, "adaptive 120Hz VRR @ 48fps");
    run_adaptive_scenario(1.0 / 144.0, 0.0,         40.0, 2.00, 2.95, "adaptive 144Hz VRR @ 40fps");
    run_adaptive_scenario(1.0 / 60.0,  1.0 / 60.0,  25.0, 0.95, 1.45, "adaptive 60Hz fixed @ 25fps");
    run_adaptive_scenario(1.0 / 60.0,  1.0 / 60.0,  35.0, 0.50, 1.05, "adaptive 60Hz fixed @ 35fps");

    // Observed display cadence adaptation and VRR late-frame phase re-anchoring.
    run_low_power_mismatch_scenario();
    run_external_vrr_step_mismatch_scenario();
    run_vrr_late_spike_scenario(0, 30.0, 3, "VRR late spike 120Hz @ 30fps 4x");
    run_vrr_late_spike_scenario(1, 37.0, 3, "VRR late spike 120Hz @ 37fps auto");
    puts("fg-pacing: PASS");
    return 0;
}
C

/usr/bin/clang -O2 -Wall -Werror -Wno-unused-function -I"$ROOT/bridge/metal" "$TMP/test_pacing.c" -lm -o "$TMP/test_pacing"
"$TMP/test_pacing"
