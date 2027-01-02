// Offline fixture test for DualSense Bluetooth speaker framing, jack-detect,
// Game Mode rate gating, silence hangover gating, and hayt-bt-opus encoding.
#import <Foundation/Foundation.h>
#include <assert.h>
#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

enum { DS_FRAME = 256, DS_RING = 2048 };
#define WM_BT_SPEAKER_FIXTURE
#define WM_SPEAKER_FIXTURE
#include "dualsense-speaker.h"
#include "dualsense-bt-speaker.h"

static uint32_t crc32_ref(const uint8_t *data, size_t len)
{
    uint32_t crc = 0xFFFFFFFFu;
    crc ^= 0xA2u;
    for (int b = 0; b < 8; b++)
        crc = (crc >> 1) ^ (0xEDB88320u & (uint32_t)(-(int32_t)(crc & 1u)));
    for (size_t i = 0; i < len; i++) {
        crc ^= data[i];
        for (int b = 0; b < 8; b++)
            crc = (crc >> 1) ^ (0xEDB88320u & (uint32_t)(-(int32_t)(crc & 1u)));
    }
    return ~crc;
}

static uint32_t read_le32(const uint8_t *p)
{
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

int main(void)
{
    // 1. CRC-32 seed 0xA2 check.
    const uint8_t vec[] = {0x32, 0x00, 0x91, 0x06, 0x7E};
    assert(bt_crc32(vec, 0) == 0xEADA2D49u);
    assert(bt_crc32(vec, sizeof(vec)) == crc32_ref(vec, sizeof(vec)));

    // 2. Packet builders: 0x31, 0x32 state, 0x32 60B audio, 0x33 80B audio.
    uint8_t seq = 0, pkt = 0;
    uint8_t r31[BT_REPORT_LEN_31];
    bt_build_report_31(r31, &seq, true);
    assert(r31[0] == 0x31 && r31[1] == 0x00 && r31[2] == 0x10);
    assert(r31[3] == 0xB0 && r31[4] == 0x82 && r31[8] == 0x64 && r31[10] == 0x30 && r31[12] == 0x10);
    assert(read_le32(r31 + 74) == crc32_ref(r31, 74));

    uint8_t r32s[BT_REPORT_LEN_32];
    bt_build_report_32_state(r32s, &seq, false);
    assert(r32s[0] == 0x32 && r32s[1] == 0x10 && r32s[2] == 0x90 && r32s[3] == 0x3F);
    assert(r32s[9] == 0x00 && r32s[11] == 0x00 && r32s[13] == 0x30);
    assert(read_le32(r32s + 138) == crc32_ref(r32s, 138));

    // 3. Opus CBR encode via hayt-bt-opus staticlib + speaker_pull_mono.
    SpeakerQueue q = {0};
    configure_speaker(&q, 1, 8, 1);
    assert(speaker_test(&q, 1, 10.0));

    HaytBtOpus *enc60 = hayt_bt_opus_new(BT_OPUS_BYTES_48K);
    assert(enc60 != NULL);
    float pcm0[BT_OPUS_FRAME_SAMPLES], pcm1[BT_OPUS_FRAME_SAMPLES];
    bool a0 = false, a1 = false;
    unsigned r0 = speaker_pull_mono(&q, pcm0, BT_OPUS_FRAME_SAMPLES, 10.0, &a0);
    unsigned r1 = speaker_pull_mono(&q, pcm1, BT_OPUS_FRAME_SAMPLES, 10.01, &a1);
    assert(r0 == BT_OPUS_FRAME_SAMPLES && r1 == BT_OPUS_FRAME_SAMPLES && a0 && a1);

    uint8_t opus120[120];
    assert(hayt_bt_opus_encode_mono(enc60, pcm0, opus120, 60) == 60);
    assert(hayt_bt_opus_encode_mono(enc60, pcm1, opus120 + 60, 60) == 60);
    hayt_bt_opus_free(enc60);

    uint8_t r32a[BT_REPORT_LEN_32];
    bt_build_report_audio(r32a, BT_REPORT_ID_32, BT_REPORT_LEN_32, &seq, &pkt, 60, opus120);
    assert(r32a[0] == 0x32 && r32a[1] == 0x20 && r32a[2] == 0x91 && r32a[3] == 6 && r32a[4] == 0x7E);
    assert(r32a[9] == 2 && r32a[10] == 0xD3 && r32a[11] == 60);
    assert(memcmp(r32a + 12, opus120, 120) == 0);
    assert(read_le32(r32a + 138) == crc32_ref(r32a, 138));

    uint8_t opus160[160];
    memset(opus160, 0x5A, sizeof(opus160));
    uint8_t r33a[BT_REPORT_LEN_33];
    bt_build_report_audio(r33a, BT_REPORT_ID_33, BT_REPORT_LEN_33, &seq, &pkt, 80, opus160);
    assert(r33a[0] == 0x33 && r33a[1] == 0x30 && r33a[9] == 4 && r33a[10] == 0xD3 && r33a[11] == 80);
    assert(memcmp(r33a + 12, opus160, 160) == 0);
    assert(read_le32(r33a + 202) == crc32_ref(r33a, 202));

    // 4. Transport matching & BT jack-detect (ignores mic reports).
    assert(bt_pad_matches(0x054C, 0x0CE6, 1, 5, @"Bluetooth"));
    assert(bt_pad_matches(0x054C, 0x0DF2, 1, 5, @"Bluetooth"));
    assert(!bt_pad_matches(0x054C, 0x0CE6, 1, 5, @"USB"));

    uint8_t in[78] = {0};
    in[0] = 0x31;
    assert(no_headphones_bt(in, sizeof(in)));
    in[55] = 1; // headphones plugged in
    assert(!no_headphones_bt(in, sizeof(in)));
    in[55] = 0;
    in[1] = 0x02; // mic report
    assert(!no_headphones_bt(in, sizeof(in)));

    // 5. Game Mode rate gate, silence hangover gate, 21.3333 ms cadence, & burst wait.
    assert(BT_INTERVAL_NS == 21333333ULL);
    assert(BT_DRAIN_INTERVAL_NS == 5333333ULL);
    assert(BT_HOST_PACKET_SAMPLES == 1024);
    assert(!bt_rate_ready(66.0, false));
    assert(bt_rate_ready(66.0, true));
    assert(bt_rate_ready(132.0, false));

    double last_active = 0.0;
    assert(!bt_hangover_active(false, 1.0, &last_active));
    assert(bt_hangover_active(true, 2.0, &last_active));
    assert(bt_hangover_active(false, 3.0, &last_active));
    assert(!bt_hangover_active(false, 3.6, &last_active));

    // All-zero game blocks must report inactive and return exact sample count (256);
    // non-zero game blocks must report active.
    SpeakerQueue q2 = {0};
    configure_speaker(&q2, 1, 5, 1);
    float zeros[DS_FRAME] = {0};
    speaker_push(&q2, DS_PAD_VOICE, zeros, 1, 20.0);
    float out_sil[BT_OPUS_FRAME_SAMPLES];
    bool act = true;
    unsigned got = speaker_pull_mono(&q2, out_sil, BT_OPUS_FRAME_SAMPLES, 20.005, &act);
    assert(got == DS_FRAME && !act);

    float tone[DS_FRAME];
    for (unsigned i = 0; i < DS_FRAME; i++) tone[i] = 0.25f;
    speaker_push(&q2, DS_PAD_VOICE, tone, 1, 20.01);
    got = speaker_pull_mono(&q2, out_sil, BT_OPUS_FRAME_SAMPLES, 20.015, &act);
    assert(got == DS_FRAME && act);

    // 6. Rate-gate hysteresis (enter >= 95 Hz, exit < 75 Hz for 3 windows).
    unsigned low_streak = 0;
    assert(!bt_rate_gate_update(false, 66.0, false, &low_streak));
    assert(bt_rate_gate_update(false, 95.0, false, &low_streak));
    assert(bt_rate_gate_update(true, 80.0, false, &low_streak));
    assert(bt_rate_gate_update(true, 70.0, false, &low_streak) && low_streak == 1);
    assert(bt_rate_gate_update(true, 70.0, false, &low_streak) && low_streak == 2);
    assert(!bt_rate_gate_update(true, 70.0, false, &low_streak) && low_streak == 3);
    assert(bt_rate_gate_update(true, 85.0, false, &low_streak) && low_streak == 0);
    assert(bt_rate_gate_update(false, 60.0, true, &low_streak));

    // 7. Linear 2.5x BT makeup gain with smooth soft limiter above 0.70.
    assert(fabsf(bt_makeup_gain(0.10f) - 0.25f) < 1e-5f);
    assert(fabsf(bt_makeup_gain(-0.10f) + 0.25f) < 1e-5f);
    assert(bt_makeup_gain(1.0f) > 0.70f && bt_makeup_gain(1.0f) <= 0.85f);
    assert(bt_makeup_gain(-1.0f) < -0.70f && bt_makeup_gain(-1.0f) >= -0.85f);

    // 8. BT jitter ring: early start at 10.67 ms (512 samples), short-click timeout,
    // 100-pkt continuous radio with 64 ms lead-in at 21.3333 ms (0 underruns/overflows), overflow trim.
    BtPcmRing ring = {0};
    unsigned underruns = 0, overflows = 0;
    float click[DS_FRAME];
    for (unsigned i = 0; i < DS_FRAME; i++) click[i] = 0.05f;
    bt_pcm_push(&ring, click, DS_FRAME, true, 1.000, &overflows);
    assert(!bt_pcm_ready_to_start(&ring, false, 1.010));
    assert(bt_pcm_ready_to_start(&ring, false, 1.016)); // short click starts at 15 ms
    assert(!bt_pcm_ready_to_pop(&ring, false, false, 1.010));
    assert(bt_pcm_ready_to_pop(&ring, false, false, 1.026)); // short click flushes at 25 ms
    float popped[BT_HOST_PACKET_SAMPLES];
    bt_pcm_pop(&ring, popped, false, &underruns);
    assert(ring.count == 0 && underruns == 0);
    bt_pcm_push(&ring, click, DS_FRAME, true, 2.000, &overflows);
    bt_pcm_push(&ring, click, DS_FRAME, true, 2.005, &overflows);
    assert(ring.count >= BT_HOST_FRAME_SAMPLES && bt_pcm_ready_to_start(&ring, false, 2.005));

    // Simulate ~2.13 seconds of continuous 48 kHz 256-sample game radio drained into the BT ring:
    // start at 10.67 ms (512 samples), send BT_LEAD_SILENCE_PKTS silent lead-in packets (64 ms),
    // then pop 1024-sample host packets every 21.3333 ms with zero underruns and zero overflows.
    bt_pcm_reset(&ring);
    const double pace_s = (double)BT_HOST_PACKET_SAMPLES / 48000.0;
    double t = 0.0;
    double next_push = 0.0;
    double next_pop = 0.0;
    bool streaming = false;
    unsigned lead_left = 0;
    unsigned pkts_popped = 0;
    while (pkts_popped < 100) {
        if (t >= next_push) {
            bt_pcm_push(&ring, click, DS_FRAME, true, t, &overflows);
            next_push += (double)DS_FRAME / 48000.0;
        }
        if (t >= next_pop) {
            if (!streaming) {
                if (bt_pcm_ready_to_start(&ring, false, t)) {
                    streaming = true;
                    lead_left = BT_LEAD_SILENCE_PKTS;
                    next_pop = t + pace_s;
                    lead_left--; // first silent lead-in packet sent immediately
                }
            } else if (lead_left > 0) {
                lead_left--;
                next_pop += pace_s;
            } else {
                bt_pcm_pop(&ring, popped, true, &underruns);
                pkts_popped++;
                next_pop += pace_s;
            }
        }
        t += 0.00025;
    }
    assert(underruns == 0 && overflows == 0);

    // Backlog cap trims oldest 512 samples cleanly.
    bt_pcm_reset(&ring);
    float bulk[BT_MAX_BACKLOG_SAMPLES + 10];
    memset(bulk, 0, sizeof(bulk));
    bt_pcm_push(&ring, bulk, BT_MAX_BACKLOG_SAMPLES + 10, true, 5.0, &overflows);
    assert(overflows == 1 && ring.count == BT_MAX_BACKLOG_SAMPLES + 10 - BT_HOST_FRAME_SAMPLES);

    // 9. F10 two-tone cue drained via bt_cue_pull_budget every 5.3333 ms completes cleanly with zero overflows/underruns.
    assert(bt_cue_pull_budget(0) == 256u);
    assert(bt_cue_pull_budget(3584u - 100u) == 100u);
    assert(bt_cue_pull_budget(3584u) == 0u);
    SpeakerQueue q_cue = {0};
    configure_speaker(&q_cue, 1, 5, 2);
    assert(speaker_test(&q_cue, 1, 0.0));
    bt_pcm_reset(&ring);
    underruns = 0;
    overflows = 0;
    const double drain_s = (double)DS_FRAME / 48000.0;
    double ct = 0.0, c_drain = 0.0, c_send = 0.0;
    bool c_stream = false;
    unsigned c_lead = 0;
    while (ct <= 1.2) {
        if (ct >= c_drain) {
            float drain[1024];
            bool act = false;
            bool was_cue = (q_cue.cue_left != 0);
            unsigned want = was_cue ? bt_cue_pull_budget(ring.count) : 1024u;
            unsigned got = want ? speaker_pull_mono(&q_cue, drain, want, ct, &act) : 0u;
            bool cue_act = was_cue || (q_cue.cue_left != 0);
            if (got > 0 && (act || cue_act || ring.count > 0)) {
                bt_pcm_push(&ring, drain, got, act || cue_act, ct, &overflows);
            }
            c_drain += drain_s;
        }
        if (ct >= c_send) {
            bool cue_act = (q_cue.cue_left != 0);
            if (!c_stream) {
                if (bt_pcm_ready_to_start(&ring, cue_act, ct)) {
                    c_stream = true;
                    c_lead = BT_LEAD_SILENCE_PKTS;
                    c_send = ct;
                } else {
                    ct += 0.00025;
                    continue;
                }
            }
            if (c_lead > 0) {
                c_lead--;
            } else if (bt_pcm_ready_to_pop(&ring, true, cue_act, ct)) {
                bt_pcm_pop(&ring, popped, ring.count < BT_HOST_PACKET_SAMPLES && cue_act, &underruns);
            }
            c_send += pace_s;
        }
        ct += 0.00025;
    }
    assert(q_cue.cue_left == 0 && q_cue.stats.completed == 1 && q_cue.stats.expired == 0);
    assert(underruns == 0 && overflows == 0);

    // 10. 16:15 polyphase Kaiser-sinc resampler: DC unity & seamless 660 Hz sine @ 45 kHz playback (>55 dB SNR).
    BtResampler16to15 rs;
    bt_rs_reset(&rs);
    float dc_in[BT_HOST_PACKET_SAMPLES], dc_out[BT_OPUS_PACKET_SAMPLES];
    for (unsigned i = 0; i < BT_HOST_PACKET_SAMPLES; i++) dc_in[i] = 0.5f;
    bt_resample_1024_to_960(&rs, dc_in, dc_out);
    bt_resample_1024_to_960(&rs, dc_in, dc_out);
    for (unsigned i = 0; i < BT_OPUS_PACKET_SAMPLES; i++) {
        assert(fabsf(dc_out[i] - 0.5f) < 1e-5f);
    }

    bt_rs_reset(&rs);
    enum { N_PKTS = 10 };
    float rs_all[N_PKTS * BT_OPUS_PACKET_SAMPLES];
    for (unsigned p = 0; p < N_PKTS; p++) {
        float s_in[BT_HOST_PACKET_SAMPLES];
        for (unsigned i = 0; i < BT_HOST_PACKET_SAMPLES; i++) {
            double idx = (double)(p * BT_HOST_PACKET_SAMPLES + i);
            s_in[i] = 0.5f * (float)sin(2.0 * M_PI * 660.0 * idx / 48000.0);
        }
        bt_resample_1024_to_960(&rs, s_in, rs_all + p * BT_OPUS_PACKET_SAMPLES);
    }
    // Check steady-state packets 1..9 against exact 660 Hz @ 45000 Hz (with 8 host-sample filter delay = 7.5 output samples).
    double sig_e = 0.0, err_e = 0.0;
    for (unsigned k = BT_OPUS_PACKET_SAMPLES; k < (N_PKTS - 1) * BT_OPUS_PACKET_SAMPLES; k++) {
        double t_sec = ((double)k - 7.5) / 45000.0;
        double ref = 0.5 * sin(2.0 * M_PI * 660.0 * t_sec);
        double d = (double)rs_all[k] - ref;
        sig_e += ref * ref;
        err_e += d * d;
    }
    double rs_snr = 10.0 * log10(sig_e / (err_e + 1e-30));
    assert(rs_snr > 55.0);

    // 11. RFC 6716 Code 3 padded frames (60 B & 80 B -> 200 B HW decode buffer) inside 0x32/0x33 reports.
    {
        const struct { uint8_t report_id; size_t report_len; uint8_t frame_bytes; uint8_t expected_pad; } cases[] = {
            { BT_REPORT_ID_32, BT_REPORT_LEN_32, BT_OPUS_BYTES_48K, 140 },
            { BT_REPORT_ID_33, BT_REPORT_LEN_33, BT_OPUS_BYTES_64K, 120 },
        };
        float sil[BT_OPUS_FRAME_SAMPLES] = {0};
        float tone[BT_OPUS_FRAME_SAMPLES];
        for (unsigned i = 0; i < BT_OPUS_FRAME_SAMPLES; i++) {
            tone[i] = 0.25f * sinf(2.0f * (float)M_PI * 660.0f * (float)i / 48000.0f);
        }
        for (size_t c = 0; c < sizeof(cases) / sizeof(cases[0]); c++) {
            HaytBtOpus *penc = hayt_bt_opus_new_padded(cases[c].frame_bytes, BT_OPUS_HW_DECODE_BYTES);
            assert(penc != NULL);
            uint8_t two[2 * BT_MAX_OPUS_BYTES] = {0};
            assert(hayt_bt_opus_encode_mono(penc, sil, two, cases[c].frame_bytes) == (int32_t)cases[c].frame_bytes);
            assert(two[0] == 0xF3 && two[1] == 0x41 && two[2] == cases[c].expected_pad);
            assert(hayt_bt_opus_encode_mono(penc, tone, two + cases[c].frame_bytes, cases[c].frame_bytes) == (int32_t)cases[c].frame_bytes);
            assert(two[cases[c].frame_bytes] == 0xF3 && two[cases[c].frame_bytes + 1] == 0x41 && two[cases[c].frame_bytes + 2] == cases[c].expected_pad);
            uint8_t rep[BT_REPORT_LEN_33] = {0};
            uint8_t rseq = 3, rcnt = 10;
            bt_build_report_audio(rep, cases[c].report_id, cases[c].report_len, &rseq, &rcnt, cases[c].frame_bytes, two);
            assert(rep[0] == cases[c].report_id && rep[10] == 0xD3 && rep[11] == cases[c].frame_bytes);
            assert(rep[12] == 0xF3 && rep[13] == 0x41 && rep[14] == cases[c].expected_pad);
            assert(rep[12 + cases[c].frame_bytes] == 0xF3 && rep[13 + cases[c].frame_bytes] == 0x41 &&
                   rep[14 + cases[c].frame_bytes] == cases[c].expected_pad);
            uint32_t got_crc = (uint32_t)rep[cases[c].report_len - 4] |
                               ((uint32_t)rep[cases[c].report_len - 3] << 8) |
                               ((uint32_t)rep[cases[c].report_len - 2] << 16) |
                               ((uint32_t)rep[cases[c].report_len - 1] << 24);
            assert(got_crc == bt_crc32(rep, cases[c].report_len - 4));
            hayt_bt_opus_free(penc);
        }
    }

    puts("test-dualsense-bt-speaker: ALL PASS");
    return 0;
}
