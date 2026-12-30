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

int main(void)
{
    // 60 Hz fixed: 30 fps (2x), 40 fps (no multi-frame pileup).
    run_scenario(1.0 / 60.0, 1.0 / 60.0, 30.0, 1, 0, 0);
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
    puts("fg-pacing: PASS");
    return 0;
}
C

/usr/bin/clang -O2 -Wall -Werror -Wno-unused-function -I"$ROOT/bridge/metal" "$TMP/test_pacing.c" -lm -o "$TMP/test_pacing"
"$TMP/test_pacing"
