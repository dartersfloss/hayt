// Clean-room Bluetooth DualSense speaker transport over macOS IOHIDDevice.
//
// Uses proven Game Mode sweet-spot framing (verified on macOS 27.2.1):
//   - Default: report 0x32 (142 B), two 60-byte 48 kbps mono CBR CELT frames (complexity 10, ~6.69 KB/s)
//   - Optional: HAYT_DUALSENSE_BT_KBPS=64 -> report 0x33 (206 B), two 80-byte frames (~9.51 KB/s)
//   - Optional: HAYT_DUALSENSE_BT_PAD_TO (default 200 B RFC 6716 Code 3 padding; 0 disables)
//   - Optional: HAYT_DUALSENSE_BT_PACE_MS (default 21.3333 ms = 1024/48000 s, clamped 18.0..24.0 ms)
//   - Exact 16:15 Kaiser-sinc polyphase FIR resampler (1024 host @ 48 kHz -> 960 Opus @ 45 kHz DAC clock)
//   - Drains game ring every 5.3333 ms (256 samples) into an 8192-sample jitter ring (42.67 ms back-to-back silent lead-in)
//   - Silence hangover gate stops all BT audio packets after 1.5 s of silence
//   - Game Mode input-rate gate with hysteresis (enter >= 95 Hz, exit < 75 Hz for 1.5 s; HAYT_DUALSENSE_BT_FORCE=1)
//
// Protocol Research Credits:
//   Based on public DualSense Bluetooth HID protocol documentation and community research:
//     - SAxense (https://apps.sdore.me/SAxense)
//     - DS5Dongle public protocol notes (0x32 / 0x33 / 0x36 / 0x39 Opus framing & clock)
//     - Linux hid-playstation DualSense 0x31 output report documentation
#pragma once

#include <dispatch/dispatch.h>
#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#ifndef WM_BT_SPEAKER_FIXTURE
#import <IOKit/IOKitLib.h>
#import <IOKit/hid/IOHIDLib.h>
#import <QuartzCore/QuartzCore.h>
#endif

// C-ABI exported by bridge/bt-opus (linked statically into hayt_metal.so).
typedef struct HaytBtOpus HaytBtOpus;
extern HaytBtOpus *hayt_bt_opus_new(uint32_t frame_bytes);
extern HaytBtOpus *hayt_bt_opus_new_padded(uint32_t wire_bytes, uint32_t pad_to_bytes);
extern int32_t hayt_bt_opus_encode_mono(HaytBtOpus *enc, const float *mono480, uint8_t *out, uint32_t out_cap);
extern void hayt_bt_opus_reset(HaytBtOpus *enc);
extern void hayt_bt_opus_free(HaytBtOpus *enc);

enum {
    BT_DS_VID = 0x054C,
    BT_DS_PID = 0x0CE6,
    BT_DS_EDGE_PID = 0x0DF2,

    BT_REPORT_ID_31 = 0x31,
    BT_REPORT_LEN_31 = 78,

    BT_REPORT_ID_32 = 0x32,
    BT_REPORT_LEN_32 = 142,

    BT_REPORT_ID_33 = 0x33,
    BT_REPORT_LEN_33 = 206,

    BT_HOST_FRAME_SAMPLES = 512,   // 2 * 256 @ 48 kHz = 10.6667 ms
    BT_HOST_PACKET_SAMPLES = 1024, // 4 * 256 @ 48 kHz = 21.3333 ms
    BT_OPUS_FRAME_SAMPLES = 480,   // 480 Opus samples played in 10.6667 ms (45 kHz hardware DAC clock)
    BT_OPUS_PACKET_SAMPLES = 960,  // two 480-sample Opus frames per packet
    BT_OPUS_BYTES_48K = 60,
    BT_OPUS_BYTES_64K = 80,
    BT_MAX_OPUS_BYTES = 80,
    BT_OPUS_HW_DECODE_BYTES = 200, // DualSense BT Opus decoder fixed buffer size

    BT_BUF_LEN_HINT = 48,
    BT_POOL_SIZE = 8,
    BT_MAX_IN_FLIGHT = 4,
    BT_DRAIN_INTERVAL_NS = 5333333ULL,  // 256 / 48000 s (5.3333 ms, exact 1/4 packet)
    BT_INTERVAL_NS = 21333333ULL,       // 1024 / 48000 s (exact 21.3333 ms DualSense BT clock)

    BT_PCM_RING = 8192,            // ~170.7 ms @ 48 kHz host rate
    BT_PRIME_SAMPLES = 1536,       // 32 ms prime target (1.5 host packets)
    BT_MAX_BACKLOG_SAMPLES = 4608, // 96 ms max backlog (4.5 host packets)
    BT_LEAD_SILENCE_PKTS = 2,      // 42.67 ms (4 Opus frames) back-to-back silent lead-in (< 48 ms bufLen)
    BT_RATE_LOW_STREAK_LIMIT = 3,  // 3 * 0.5 s = 1.5 s below exit threshold
};

static const uint32_t BT_CRC32_SEED_A2 = 0xEADA2D49u;
static const double BT_HANGOVER_SEC = 1.5;
static const double BT_GAME_MODE_MIN_HZ = 95.0;
static const double BT_GAME_MODE_EXIT_HZ = 75.0;

static uint32_t bt_crc32_table[256];
static bool bt_crc32_ready;

static void bt_crc32_init(void)
{
    if (bt_crc32_ready) return;
    for (uint32_t i = 0; i < 256; i++) {
        uint32_t c = i;
        for (int b = 0; b < 8; b++) {
            c = (c >> 1) ^ (0xEDB88320u & (uint32_t)(-(int32_t)(c & 1u)));
        }
        bt_crc32_table[i] = c;
    }
    bt_crc32_ready = true;
}

static uint32_t bt_crc32(const uint8_t *data, size_t len_without_crc)
{
    bt_crc32_init();
    uint32_t crc = ~BT_CRC32_SEED_A2;
    for (size_t i = 0; i < len_without_crc; i++) {
        crc = (crc >> 8) ^ bt_crc32_table[(crc ^ data[i]) & 0xFFu];
    }
    return ~crc;
}

static void bt_crc32_append(uint8_t *report, size_t total_len)
{
    uint32_t crc = bt_crc32(report, total_len - 4);
    report[total_len - 4] = (uint8_t)((crc >> 0) & 0xFFu);
    report[total_len - 3] = (uint8_t)((crc >> 8) & 0xFFu);
    report[total_len - 2] = (uint8_t)((crc >> 16) & 0xFFu);
    report[total_len - 1] = (uint8_t)((crc >> 24) & 0xFFu);
}

// Fill only audio volume, routing, mute, and preamp fields. Never touch motors, triggers, or LEDs.
static void bt_fill_audio_state(uint8_t *common47, bool enable)
{
    memset(common47, 0, 47);
    common47[0] = 0xB0u; // AllowHeadphoneVolume | AllowSpeakerVolume | AllowAudioControl
    common47[1] = 0x82u; // AllowAudioMute | AllowAudioControl2
    common47[4] = 0x64u; // VolumeHeadphones
    common47[5] = enable ? 0x64u : 0x00u; // VolumeSpeaker
    common47[7] = enable ? 0x30u : 0x00u; // OutputPathSelect: 3 (internal speaker) vs 0
    common47[9] = enable ? 0x10u : 0x30u; // MicMute always set; SpeakerMute when disabled
    common47[37] = 0x02u; // SpeakerCompPreGain
}

static void bt_build_report_31(uint8_t out[BT_REPORT_LEN_31], uint8_t *seq, bool enable)
{
    memset(out, 0, BT_REPORT_LEN_31);
    out[0] = BT_REPORT_ID_31;
    out[1] = (uint8_t)((((*seq)++) & 0x0Fu) << 4);
    out[2] = 0x10u; // DS_OUTPUT_TAG
    bt_fill_audio_state(out + 3, enable);
    bt_crc32_append(out, BT_REPORT_LEN_31);
}

static void bt_build_report_32_state(uint8_t out[BT_REPORT_LEN_32], uint8_t *seq, bool enable)
{
    memset(out, 0, BT_REPORT_LEN_32);
    out[0] = BT_REPORT_ID_32;
    out[1] = (uint8_t)((((*seq)++) & 0x0Fu) << 4);
    out[2] = 0x90u; // length-prefixed SetStateData sub-block
    out[3] = 0x3Fu; // 63 bytes (47 common + 16 reserved)
    bt_fill_audio_state(out + 4, enable);
    bt_crc32_append(out, BT_REPORT_LEN_32);
}

static void bt_build_report_audio(uint8_t *out,
                                  uint8_t report_id,
                                  size_t total_len,
                                  uint8_t *seq,
                                  uint8_t *pkt_counter,
                                  uint8_t frame_bytes,
                                  const uint8_t *two_opus)
{
    memset(out, 0, total_len);
    out[0] = report_id;
    out[1] = (uint8_t)((((*seq)++) & 0x0Fu) << 4);
    out[2] = 0x91u; // audio control sub-block
    out[3] = 6u;
    out[4] = 0x7Eu; // mic disabled, 4 bufLen fields
    out[5] = BT_BUF_LEN_HINT;
    out[6] = BT_BUF_LEN_HINT;
    out[7] = BT_BUF_LEN_HINT;
    out[8] = BT_BUF_LEN_HINT;
    *pkt_counter = (uint8_t)(*pkt_counter + 2u);
    out[9] = *pkt_counter;
    out[10] = 0xD3u; // double internal speaker frame (0x13 | 0x40 | 0x80)
    out[11] = frame_bytes;
    memcpy(out + 12, two_opus, (size_t)frame_bytes * 2u);
    bt_crc32_append(out, total_len);
}

static bool bt_pad_matches(int vendor, int product, int page, int usage, NSString *transport)
{
    return vendor == BT_DS_VID && (product == BT_DS_PID || product == BT_DS_EDGE_PID) &&
        page == 1 && usage == 5 && [transport isEqualToString:@"Bluetooth"];
}

// BT input report 0x31 layout shifts payload by +1 byte vs USB report 0x01.
// Ignore mic-only frames (data[1] bit 1).
static inline bool no_headphones_bt(const uint8_t *data, CFIndex size)
{
    return size >= 56 && data[0] == 0x31 && !(data[1] & 0x02u) && !(data[55] & 1u);
}

static inline bool bt_rate_ready(double hz, bool force)
{
    return force || hz >= BT_GAME_MODE_MIN_HZ;
}

static inline bool bt_hangover_active(bool frame_active, double now, double *last_active)
{
    if (frame_active) {
        *last_active = now;
        return true;
    }
    return *last_active > 0.0 && (now - *last_active) <= BT_HANGOVER_SEC;
}

static inline bool bt_rate_gate_update(bool was_ready, double hz, bool force, unsigned *low_streak)
{
    if (force) {
        if (low_streak) *low_streak = 0;
        return true;
    }
    if (!was_ready) {
        if (hz >= BT_GAME_MODE_MIN_HZ) {
            if (low_streak) *low_streak = 0;
            return true;
        }
        return false;
    }
    if (hz < BT_GAME_MODE_EXIT_HZ) {
        unsigned streak = low_streak ? ++(*low_streak) : BT_RATE_LOW_STREAK_LIMIT;
        return streak < BT_RATE_LOW_STREAK_LIMIT;
    }
    if (low_streak) *low_streak = 0;
    return true;
}

static inline float bt_makeup_gain(float sample)
{
    float s = sample * 2.5f;
    float mag = fabsf(s);
    if (mag <= 0.70f) return s;
    float over = mag - 0.70f;
    float y = 0.70f + 0.15f * (over / (over + 0.15f));
    return copysignf(y, s);
}

// Clean-room 16:15 polyphase Kaiser-windowed sinc FIR resampler (1024 host @ 48 kHz -> 960 Opus @ 45 kHz).
// DualSense BT speaker hardware plays each 480-sample Opus frame over 10.6667 ms (512/48000 s),
// so resampling 16->15 preserves exact pitch and prevents hardware buffer overflow.
static float bt_rs_taps[15][16];
static int bt_rs_base[15];
static bool bt_rs_ready;

static double bt_bessel_i0(double x)
{
    double sum = 1.0, term = 1.0;
    double half = 0.5 * x;
    for (int k = 1; k <= 24; k++) {
        term *= (half / (double)k) * (half / (double)k);
        sum += term;
        if (term < 1e-12 * sum) break;
    }
    return sum;
}

static void bt_rs_init(void)
{
    if (bt_rs_ready) return;
    const double beta = 6.0;
    const double inv_i0 = 1.0 / bt_bessel_i0(beta);
    const double fc = 0.45 * (15.0 / 16.0); // 20.25 kHz @ 48 kHz; flat to 18 kHz, zero alias above 22.5 kHz
    for (int p = 0; p < 15; p++) {
        double t = (double)p * (16.0 / 15.0);
        int base = (int)floor(t);
        double frac = t - (double)base;
        bt_rs_base[p] = base;
        double sum = 0.0;
        double w[16];
        for (int j = 0; j < 16; j++) {
            double x = (double)(j - 7) - frac;
            double sinc = fabs(x) < 1e-9 ? 1.0 : sin(2.0 * M_PI * fc * x) / (2.0 * M_PI * fc * x);
            double u = x / 8.0;
            double arg = 1.0 - u * u;
            double win = arg > 0.0 ? bt_bessel_i0(beta * sqrt(arg)) * inv_i0 : 0.0;
            w[j] = sinc * win;
            sum += w[j];
        }
        for (int j = 0; j < 16; j++) {
            bt_rs_taps[p][j] = (float)(w[j] / sum);
        }
    }
    bt_rs_ready = true;
}

typedef struct {
    float hist[16];
} BtResampler16to15;

static inline void bt_rs_reset(BtResampler16to15 *rs)
{
    memset(rs->hist, 0, sizeof(rs->hist));
}

static inline void bt_resample_1024_to_960(BtResampler16to15 *rs,
                                           const float in[BT_HOST_PACKET_SAMPLES],
                                           float out[BT_OPUS_PACKET_SAMPLES])
{
    bt_rs_init();
    float ext[16 + BT_HOST_PACKET_SAMPLES];
    memcpy(ext, rs->hist, 16 * sizeof(float));
    memcpy(ext + 16, in, BT_HOST_PACKET_SAMPLES * sizeof(float));
    unsigned o = 0;
    for (int b = 0; b < 64; b++) {
        int block_in = 8 + b * 16;
        for (int p = 0; p < 15; p++) {
            const float *src = ext + block_in + bt_rs_base[p] - 7;
            const float *c = bt_rs_taps[p];
            float acc = 0.0f;
            for (int j = 0; j < 16; j++) acc += src[j] * c[j];
            out[o++] = acc;
        }
    }
    memcpy(rs->hist, in + BT_HOST_PACKET_SAMPLES - 16, 16 * sizeof(float));
}

typedef struct {
    float data[BT_PCM_RING];
    unsigned head;
    unsigned count;
    double first_active_time;
} BtPcmRing;

static inline void bt_pcm_reset(BtPcmRing *r)
{
    r->head = 0;
    r->count = 0;
    r->first_active_time = 0.0;
}

static inline void bt_pcm_push(BtPcmRing *r, const float *samples, unsigned n, bool active, double now, unsigned *overflows)
{
    if (active && r->first_active_time == 0.0) r->first_active_time = now;
    for (unsigned i = 0; i < n; i++) {
        if (r->count == BT_PCM_RING) {
            r->head = (r->head + 1u) % BT_PCM_RING;
            r->count--;
            if (overflows) (*overflows)++;
        }
        unsigned at = (r->head + r->count++) % BT_PCM_RING;
        r->data[at] = bt_makeup_gain(samples[i]);
    }
    while (r->count > BT_MAX_BACKLOG_SAMPLES) {
        r->head = (r->head + BT_HOST_FRAME_SAMPLES) % BT_PCM_RING;
        r->count -= BT_HOST_FRAME_SAMPLES;
        if (overflows) (*overflows)++;
    }
}

static inline unsigned bt_cue_pull_budget(unsigned ring_count)
{
    const unsigned target = 3584u; // ~74.7 ms headroom (fits 64 ms silent lead-in with 0 pauses/overflows)
    if (ring_count >= target) return 0u;
    unsigned room = target - ring_count;
    return room > 256u ? 256u : room; // 256 samples / 5.3333 ms tick = exact 1x real-time
}

static inline bool bt_pcm_ready_to_start(const BtPcmRing *r, bool has_cue, double now)
{
    if (r->count >= BT_HOST_FRAME_SAMPLES) return true; // 10.67 ms; 64 ms lead-in fills jitter ring cleanly
    if (has_cue && r->count > 0) return true;
    return r->count > 0 && !has_cue && r->first_active_time > 0.0
        && now >= r->first_active_time && (now - r->first_active_time) >= 0.015;
}

static inline bool bt_pcm_ready_to_pop(const BtPcmRing *r, bool streaming, bool has_cue, double now)
{
    if (r->count >= BT_PRIME_SAMPLES) return true;
    if (streaming && r->count >= BT_HOST_PACKET_SAMPLES) return true;
    if (has_cue && r->count >= BT_HOST_PACKET_SAMPLES) return true;
    return r->count > 0 && !has_cue && r->first_active_time > 0.0
        && now >= r->first_active_time && (now - r->first_active_time) >= 0.025;
}

static inline void bt_pcm_pop(BtPcmRing *r, float out[BT_HOST_PACKET_SAMPLES], bool count_underrun, unsigned *underruns)
{
    if (r->count > 0 && r->count < BT_HOST_PACKET_SAMPLES && count_underrun && underruns) {
        (*underruns)++;
    }
    unsigned take = r->count < BT_HOST_PACKET_SAMPLES ? r->count : BT_HOST_PACKET_SAMPLES;
    for (unsigned i = 0; i < take; i++) {
        out[i] = r->data[r->head];
        r->head = (r->head + 1u) % BT_PCM_RING;
    }
    r->count -= take;
    if (take < BT_HOST_PACKET_SAMPLES) {
        memset(out + take, 0, (BT_HOST_PACKET_SAMPLES - take) * sizeof(float));
    }
    if (r->count == 0) r->first_active_time = 0.0;
}

#ifndef WM_BT_SPEAKER_FIXTURE

typedef struct {
    uint8_t buf[BT_REPORT_LEN_33];
    double submit_time;
    bool in_use;
} BtAsyncSlot;

static dispatch_queue_t bt_hid_queue;
static dispatch_source_t bt_stream_timer;
static IOHIDDeviceRef bt_pad;
static HaytBtOpus *bt_opus;
static uint8_t bt_report_id = BT_REPORT_ID_32;
static size_t bt_report_len = BT_REPORT_LEN_32;
static uint8_t bt_frame_bytes = BT_OPUS_BYTES_48K;
static uint32_t bt_pad_to = BT_OPUS_HW_DECODE_BYTES;
static double bt_pace_sec = 1024.0 / 48000.0;
static uint8_t bt_seq;
static uint8_t bt_pkt_counter;
static bool bt_removed;
static bool bt_routed;
static bool bt_jack_clear;
static bool bt_was_streaming;
static bool bt_force_rate;
static bool bt_rate_ok;
static unsigned bt_rate_low_streak;
static double bt_jack_time;
static double bt_rate_window_start;
static unsigned bt_rate_window_count;
static double bt_in_hz;
static double bt_last_active;
static double bt_next_send_time;
static double bt_retry_after;
static double bt_last_stats_time;
static BtPcmRing bt_pcm;
static BtResampler16to15 bt_resampler;
static BtAsyncSlot bt_slots[BT_POOL_SIZE];
static int bt_in_flight;
static unsigned bt_sent_pkts;
static unsigned bt_dropped_inflight;
static unsigned bt_cb_errors;
static double bt_cb_lat_sum_ms;
static unsigned bt_cb_lat_count;
static double bt_cb_lat_max_ms;
static unsigned bt_underruns;
static unsigned bt_overflows;
static uint64_t bt_active_connection;
static unsigned bt_active_level;
static unsigned bt_active_scanner;
static unsigned bt_last_logged_state;
static bool bt_logged_wait_hz;
static IOReturn bt_last_open_err;
static int bt_last_find_miss = -1;

static dispatch_queue_t bt_queue(void)
{
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        dispatch_queue_attr_t attr = dispatch_queue_attr_make_with_qos_class(
            DISPATCH_QUEUE_SERIAL, QOS_CLASS_USER_INTERACTIVE, 0);
        bt_hid_queue = dispatch_queue_create("hayt.dualsense.bt.speaker", attr);
    });
    return bt_hid_queue;
}

static void bt_select_profile(void)
{
    const char *kbps = getenv("HAYT_DUALSENSE_BT_KBPS");
    if (kbps && !strcmp(kbps, "64")) {
        bt_report_id = BT_REPORT_ID_33;
        bt_report_len = BT_REPORT_LEN_33;
        bt_frame_bytes = BT_OPUS_BYTES_64K;
    } else {
        bt_report_id = BT_REPORT_ID_32;
        bt_report_len = BT_REPORT_LEN_32;
        bt_frame_bytes = BT_OPUS_BYTES_48K;
    }
    const char *force = getenv("HAYT_DUALSENSE_BT_FORCE");
    bt_force_rate = force && !strcmp(force, "1");
    bt_pad_to = BT_OPUS_HW_DECODE_BYTES;
    const char *pad_env = getenv("HAYT_DUALSENSE_BT_PAD_TO");
    if (pad_env && pad_env[0]) {
        char *end = NULL;
        long parsed = strtol(pad_env, &end, 10);
        if (end && end != pad_env) {
            if (parsed == 0 || parsed == (long)bt_frame_bytes) {
                bt_pad_to = 0;
            } else if (parsed > (long)bt_frame_bytes && parsed <= (long)bt_frame_bytes + 253) {
                bt_pad_to = (uint32_t)parsed;
            }
        }
    }
    double pace_ms = 1024000.0 / 48000.0;
    const char *pace_env = getenv("HAYT_DUALSENSE_BT_PACE_MS");
    if (pace_env && pace_env[0]) {
        char *end = NULL;
        double parsed = strtod(pace_env, &end);
        if (end && end != pace_env && isfinite(parsed)) {
            if (parsed < 18.0) parsed = 18.0;
            if (parsed > 24.0) parsed = 24.0;
            pace_ms = parsed;
        }
    }
    bt_pace_sec = pace_ms / 1000.0;
}

static IOHIDDeviceRef bt_pad_find(void)
{
    io_iterator_t devices = 0;
    if (IOServiceGetMatchingServices(kIOMainPortDefault, IOServiceMatching("IOHIDDevice"),
                                     &devices) != KERN_SUCCESS) return NULL;
    IOHIDDeviceRef pad = NULL;
    unsigned count = 0;
    unsigned sony_seen = 0;
    char sony_desc[256] = "";
    size_t sony_pos = 0;
    io_service_t entry;
    while ((entry = IOIteratorNext(devices))) {
        CFMutableDictionaryRef props = NULL;
        if (IORegistryEntryCreateCFProperties(entry, &props, NULL, 0) == KERN_SUCCESS && props) {
            NSDictionary *p = CFBridgingRelease(props);
            int vendor = [p[@"VendorID"] intValue];
            int product = [p[@"ProductID"] intValue];
            int page = [p[@"PrimaryUsagePage"] intValue];
            int usage = [p[@"PrimaryUsage"] intValue];
            NSString *transport = p[@"Transport"];
            if (vendor == BT_DS_VID) {
                sony_seen++;
                if (sony_pos + 1 < sizeof(sony_desc)) {
                    const char *tstr = transport ? [transport UTF8String] : "(null)";
                    int wrote = snprintf(sony_desc + sony_pos, sizeof(sony_desc) - sony_pos,
                                         "%sPID=0x%04X usage=0x%02X:0x%02X transport=%s",
                                         sony_pos ? ", " : "", (unsigned)product,
                                         (unsigned)page, (unsigned)usage, tstr);
                    if (wrote > 0) {
                        size_t avail = sizeof(sony_desc) - sony_pos - 1;
                        sony_pos += (size_t)wrote < avail ? (size_t)wrote : avail;
                    }
                }
            }
            if (bt_pad_matches(vendor, product, page, usage, transport)) {
                if (++count == 1) pad = IOHIDDeviceCreate(NULL, entry);
            }
        }
        IOObjectRelease(entry);
    }
    IOObjectRelease(devices);
    if (count == 1 && pad) {
        bt_last_find_miss = -1;
        return pad;
    }
    if (count > 1 && pad) { CFRelease(pad); pad = NULL; }
    int miss_sig = (int)(count * 100u + sony_seen);
    if (miss_sig != bt_last_find_miss) {
        bt_last_find_miss = miss_sig;
        fprintf(stderr, "hayt_metal: DualSense BT speaker find missed (matches=%u sony_hid=%u%s%s)\n",
                count, sony_seen, sony_pos ? "; " : "", sony_pos ? sony_desc : "");
    }
    return NULL;
}

static bool bt_attached(void)
{
    if (!bt_pad || bt_removed) return false;
    io_service_t service = IOHIDDeviceGetService(bt_pad);
    return service && IORegistryEntryInPlane(service, kIOServicePlane);
}

static bool bt_speaker_select_locked(bool on)
{
    if (!bt_pad || !bt_attached()) {
        if (!on) bt_routed = false;
        return !on;
    }
    uint8_t r31[BT_REPORT_LEN_31];
    bt_build_report_31(r31, &bt_seq, on);
    IOReturn rc31 = IOHIDDeviceSetReport(bt_pad, kIOHIDReportTypeOutput, BT_REPORT_ID_31, r31, sizeof(r31));
    uint8_t r32[BT_REPORT_LEN_32];
    bt_build_report_32_state(r32, &bt_seq, on);
    IOReturn rc32 = IOHIDDeviceSetReport(bt_pad, kIOHIDReportTypeOutput, BT_REPORT_ID_32, r32, sizeof(r32));
    if (!on && (rc31 != kIOReturnSuccess || rc32 != kIOReturnSuccess) && !bt_attached()) {
        bt_routed = false;
        return true;
    }
    bool ok = (rc31 == kIOReturnSuccess);
    if (ok) bt_routed = on;
    fprintf(stderr, "hayt_metal: DualSense BT speaker path=%s r31=0x%08x r32=0x%08x inHz=%.1f\n",
            on ? "speaker" : "jack", (unsigned)rc31, (unsigned)rc32, bt_in_hz);
    return ok;
}

static void bt_async_cb(void *context,
                        IOReturn result,
                        void *sender,
                        IOHIDReportType type,
                        uint32_t reportID,
                        uint8_t *report,
                        CFIndex reportLength)
{
    (void)type; (void)reportID; (void)report; (void)reportLength;
    if (sender != bt_pad) return;
    BtAsyncSlot *slot = (BtAsyncSlot *)context;
    if (!slot) return;
    if (slot->submit_time > 0.0) {
        double lat_ms = (CACurrentMediaTime() - slot->submit_time) * 1000.0;
        if (lat_ms >= 0.0) {
            bt_cb_lat_sum_ms += lat_ms;
            bt_cb_lat_count++;
            if (lat_ms > bt_cb_lat_max_ms) bt_cb_lat_max_ms = lat_ms;
        }
        slot->submit_time = 0.0;
    }
    slot->in_use = false;
    if (bt_in_flight > 0) bt_in_flight--;
    if (result != kIOReturnSuccess) bt_cb_errors++;
}

static void bt_removal_cb(void *context, IOReturn rc, void *sender)
{
    (void)context; (void)rc;
    if (sender != bt_pad) return;
    bt_removed = true;
    bt_jack_clear = false;
    bt_routed = false;
    bt_rate_ok = false;
    bt_rate_low_streak = 0;
    bt_in_hz = 0.0;
    bt_pcm_reset(&bt_pcm);
    bt_rs_reset(&bt_resampler);
    os_unfair_lock_lock(&stream_lock);
    speaker.level = 0;
    speaker_flush(&speaker);
    os_unfair_lock_unlock(&stream_lock);
}

static void bt_input_cb(void *context, IOReturn rc, void *sender, IOHIDReportType type,
                        uint32_t reportID, uint8_t *data, CFIndex size)
{
    (void)context; (void)type; (void)reportID;
    if (sender != bt_pad || bt_removed) return;
    double now = CACurrentMediaTime();
    if (bt_rate_window_start == 0.0) {
        bt_rate_window_start = now;
        bt_rate_window_count = 0;
    }
    bt_rate_window_count++;
    double elapsed = now - bt_rate_window_start;
    if (elapsed >= 0.5) {
        double sample_hz = (double)bt_rate_window_count / elapsed;
        bt_in_hz = bt_in_hz > 0.0 ? (0.4 * bt_in_hz + 0.6 * sample_hz) : sample_hz;
        bt_rate_ok = bt_rate_gate_update(bt_rate_ok, bt_in_hz, bt_force_rate, &bt_rate_low_streak);
        bt_rate_window_start = now;
        bt_rate_window_count = 0;
    }
    if (reportID != 0x31 || (size > 1 && (data[1] & 0x02u))) return;
    bt_jack_time = now;
    bt_jack_clear = !rc && no_headphones_bt(data, size);
    if (!bt_jack_clear && bt_routed) {
        os_unfair_lock_lock(&stream_lock);
        speaker.level = 0;
        speaker_flush(&speaker);
        os_unfair_lock_unlock(&stream_lock);
        bt_speaker_select_locked(false);
    }
}

static void bt_log_stats_locked(double now)
{
    if (!trace || now - bt_last_stats_time < 2.0) return;
    bt_last_stats_time = now;
    if (bt_sent_pkts == 0 && bt_dropped_inflight == 0 && bt_cb_errors == 0 && bt_underruns == 0 && bt_overflows == 0) return;
    double cb_avg = bt_cb_lat_count ? (bt_cb_lat_sum_ms / (double)bt_cb_lat_count) : 0.0;
    fprintf(stderr,
            "DualSense BT stats: sent=%u inFlight=%d dropInflight=%u cbErr=%u cbAvg=%.1fms cbMax=%.1fms "
            "inHz=%.1f rateOk=%d ring=%u underrun=%u overflow=%u pace=%.2fms\n",
            bt_sent_pkts, bt_in_flight, bt_dropped_inflight, bt_cb_errors, cb_avg, bt_cb_lat_max_ms,
            bt_in_hz, (int)(bt_force_rate || bt_rate_ok), bt_pcm.count, bt_underruns, bt_overflows,
            bt_pace_sec * 1000.0);
    bt_sent_pkts = bt_dropped_inflight = bt_cb_errors = 0;
    bt_cb_lat_sum_ms = bt_cb_lat_max_ms = 0.0;
    bt_cb_lat_count = bt_underruns = bt_overflows = 0;
}

static BtAsyncSlot *bt_acquire_slot_locked(void)
{
    if (bt_in_flight >= BT_MAX_IN_FLIGHT) return NULL;
    for (int i = 0; i < BT_POOL_SIZE; i++) {
        if (!bt_slots[i].in_use) return &bt_slots[i];
    }
    return NULL;
}

static bool bt_submit_audio_packet_locked(const float pkt_pcm[BT_OPUS_PACKET_SAMPLES], double now)
{
    BtAsyncSlot *slot = bt_acquire_slot_locked();
    if (!slot) {
        bt_dropped_inflight++;
        return false;
    }

    uint8_t two_opus[2 * BT_MAX_OPUS_BYTES];
    int32_t n0 = hayt_bt_opus_encode_mono(bt_opus, pkt_pcm, two_opus, bt_frame_bytes);
    int32_t n1 = hayt_bt_opus_encode_mono(bt_opus, pkt_pcm + BT_OPUS_FRAME_SAMPLES, two_opus + bt_frame_bytes, bt_frame_bytes);
    if (n0 != (int32_t)bt_frame_bytes || n1 != (int32_t)bt_frame_bytes) return false;

    bt_build_report_audio(slot->buf, bt_report_id, bt_report_len,
                          &bt_seq, &bt_pkt_counter, bt_frame_bytes, two_opus);
    slot->submit_time = now;
    slot->in_use = true;
    bt_in_flight++;
    bt_sent_pkts++;

    IOReturn r = IOHIDDeviceSetReportWithCallback(
        bt_pad, kIOHIDReportTypeOutput, (CFIndex)bt_report_id,
        slot->buf, (CFIndex)bt_report_len, 1.0, bt_async_cb, slot);
    if (r != kIOReturnSuccess) {
        slot->submit_time = 0.0;
        slot->in_use = false;
        if (bt_in_flight > 0) bt_in_flight--;
        bt_cb_errors++;
        return false;
    }
    return true;
}

static void bt_stream_tick(void)
{
    if (!bt_pad || bt_removed || !bt_routed || !bt_opus) return;
    double now = CACurrentMediaTime();
    if (!bt_jack_clear || now - bt_jack_time > 0.5 || !(bt_force_rate || bt_rate_ok)) {
        bt_was_streaming = false;
        bt_next_send_time = 0.0;
        bt_pcm_reset(&bt_pcm);
        bt_rs_reset(&bt_resampler);
        return;
    }

    // 1. Drain exact available game/cue samples into the BT jitter ring every 5.3333 ms.
    float drain_buf[1024];
    bool drain_active = false;
    bool cue_active = false;
    os_unfair_lock_lock(&stream_lock);
    configure_speaker(&speaker, bt_active_connection, bt_active_level, bt_active_scanner);
    bool was_cue = (speaker.cue_left != 0);
    unsigned want = was_cue ? bt_cue_pull_budget(bt_pcm.count) : 1024u;
    unsigned drained = want ? speaker_pull_mono(&speaker, drain_buf, want, now, &drain_active) : 0u;
    cue_active = was_cue || (speaker.cue_left != 0);
    os_unfair_lock_unlock(&stream_lock);

    if (drained > 0 && (drain_active || cue_active || bt_pcm.count > 0)) {
        bt_pcm_push(&bt_pcm, drain_buf, drained, drain_active || cue_active, now, &bt_overflows);
    }
    if (drain_active || cue_active) {
        bt_last_active = now;
    }

    bt_log_stats_locked(now);

    // 2. Send phase paced strictly at bt_pace_sec (default 21.3333 ms = 4 drain ticks).
    if (bt_next_send_time > 0.0 && now + 0.002 < bt_next_send_time) return;

    if (!bt_hangover_active(drain_active || cue_active || bt_pcm.count > 0, now, &bt_last_active)) {
        bt_was_streaming = false;
        bt_next_send_time = 0.0;
        bt_pcm_reset(&bt_pcm);
        bt_rs_reset(&bt_resampler);
        return;
    }

    if (!bt_was_streaming) {
        if (!bt_pcm_ready_to_start(&bt_pcm, cue_active, now)) return;
        if (bt_in_flight + (int)BT_LEAD_SILENCE_PKTS > BT_MAX_IN_FLIGHT) {
            bt_dropped_inflight++;
            return;
        }
        hayt_bt_opus_reset(bt_opus);
        bt_rs_reset(&bt_resampler);
        float silence_pcm[BT_OPUS_PACKET_SAMPLES] = {0};
        for (unsigned k = 0; k < BT_LEAD_SILENCE_PKTS; k++) {
            if (!bt_submit_audio_packet_locked(silence_pcm, now)) break;
        }
        bt_was_streaming = true;
        bt_next_send_time = now + bt_pace_sec;
        return;
    }

    // Check in-flight capacity and slot availability BEFORE consuming buffered samples.
    if (!bt_acquire_slot_locked()) {
        bt_dropped_inflight++;
        return;
    }

    float pkt_pcm[BT_OPUS_PACKET_SAMPLES];
    if (bt_pcm_ready_to_pop(&bt_pcm, true, cue_active, now)) {
        float host_pcm[BT_HOST_PACKET_SAMPLES];
        bt_pcm_pop(&bt_pcm, host_pcm, bt_pcm.count < BT_HOST_PACKET_SAMPLES, &bt_underruns);
        bt_resample_1024_to_960(&bt_resampler, host_pcm, pkt_pcm);
    } else {
        memset(pkt_pcm, 0, sizeof(pkt_pcm));
    }

    if (bt_next_send_time == 0.0 || now - bt_next_send_time > 0.060) {
        bt_next_send_time = now + bt_pace_sec;
    } else {
        bt_next_send_time += bt_pace_sec;
    }

    bt_submit_audio_packet_locked(pkt_pcm, now);
}

static bool bt_speaker_open_locked(void)
{
    if (bt_pad) return false;
    bt_select_profile();
    bt_pad = bt_pad_find();
    if (!bt_pad) return false;
    IOReturn open_rc = IOHIDDeviceOpen(bt_pad, kIOHIDOptionsTypeNone);
    if (open_rc != kIOReturnSuccess) {
        if (open_rc != bt_last_open_err) {
            bt_last_open_err = open_rc;
            fprintf(stderr, "hayt_metal: DualSense BT speaker open failed rc=0x%08x\n", (unsigned)open_rc);
        }
        CFRelease(bt_pad);
        bt_pad = NULL;
        return false;
    }
    bt_last_open_err = kIOReturnSuccess;
    bt_last_find_miss = -1;
    bt_last_logged_state = 0;
    bt_logged_wait_hz = false;
    bt_opus = hayt_bt_opus_new_padded(bt_frame_bytes, bt_pad_to);
    if (!bt_opus) {
        IOHIDDeviceClose(bt_pad, kIOHIDOptionsTypeNone);
        CFRelease(bt_pad);
        bt_pad = NULL;
        return false;
    }
    uint8_t feat05[64];
    memset(feat05, 0, sizeof(feat05));
    CFIndex feat_len = 41;
    (void)IOHIDDeviceGetReport(bt_pad, kIOHIDReportTypeFeature, 0x05, feat05, &feat_len);

    bt_removed = bt_routed = bt_jack_clear = bt_was_streaming = bt_rate_ok = false;
    bt_jack_time = bt_rate_window_start = bt_in_hz = bt_last_active = bt_next_send_time = bt_last_stats_time = 0.0;
    bt_rate_window_count = bt_rate_low_streak = 0;
    bt_sent_pkts = bt_dropped_inflight = bt_cb_errors = bt_cb_lat_count = bt_underruns = bt_overflows = 0;
    bt_cb_lat_sum_ms = bt_cb_lat_max_ms = 0.0;
    bt_in_flight = 0;
    bt_pcm_reset(&bt_pcm);
    bt_rs_reset(&bt_resampler);
    memset(bt_slots, 0, sizeof(bt_slots));

    IOHIDDeviceRef pad = bt_pad;
    uint8_t *input = malloc(128);
    if (!input) {
        hayt_bt_opus_free(bt_opus);
        bt_opus = NULL;
        IOHIDDeviceClose(pad, kIOHIDOptionsTypeNone);
        CFRelease(pad);
        bt_pad = NULL;
        return false;
    }
    IOHIDDeviceSetDispatchQueue(pad, bt_hid_queue);
    IOHIDDeviceSetCancelHandler(pad, ^{
        free(input);
        CFRelease(pad);
    });
    IOHIDDeviceRegisterRemovalCallback(pad, bt_removal_cb, NULL);
    IOHIDDeviceRegisterInputReportCallback(pad, input, 128, bt_input_cb, NULL);
    IOHIDDeviceActivate(pad);

    bt_stream_timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, bt_hid_queue);
    dispatch_source_set_timer(bt_stream_timer, DISPATCH_TIME_NOW, BT_DRAIN_INTERVAL_NS, 250 * NSEC_PER_USEC);
    dispatch_source_set_event_handler(bt_stream_timer, ^{ @autoreleasepool { bt_stream_tick(); } });
    dispatch_resume(bt_stream_timer);
    fprintf(stderr, "hayt_metal: DualSense BT speaker opened report=0x%02X len=%zu frame=%uB padTo=%uB pace=%.2fms force=%d\n",
            bt_report_id, bt_report_len, bt_frame_bytes, bt_pad_to, bt_pace_sec * 1000.0, bt_force_rate);
    return true;
}

static bool bt_speaker_close_locked(void)
{
    if (bt_stream_timer) {
        dispatch_source_cancel(bt_stream_timer);
        bt_stream_timer = NULL;
    }
    os_unfair_lock_lock(&stream_lock);
    speaker.level = 0;
    speaker_flush(&speaker);
    os_unfair_lock_unlock(&stream_lock);
    bool ok = true;
    if (bt_pad) {
        if (bt_routed) ok = bt_speaker_select_locked(false);
        IOHIDDeviceCancel(bt_pad);
        IOHIDDeviceClose(bt_pad, kIOHIDOptionsTypeNone);
        bt_pad = NULL;
    }
    if (bt_opus) {
        hayt_bt_opus_free(bt_opus);
        bt_opus = NULL;
    }
    bt_removed = bt_routed = bt_jack_clear = bt_was_streaming = bt_rate_ok = false;
    bt_rate_low_streak = 0;
    bt_last_logged_state = 0;
    bt_logged_wait_hz = false;
    bt_in_hz = bt_last_active = bt_next_send_time = bt_last_stats_time = 0.0;
    bt_in_flight = 0;
    bt_pcm_reset(&bt_pcm);
    bt_rs_reset(&bt_resampler);
    memset(bt_slots, 0, sizeof(bt_slots));
    return ok;
}

static bool bt_speaker_close(void)
{
    if (!bt_hid_queue) return true;
    __block bool ok = true;
    dispatch_sync(bt_hid_queue, ^{
        @autoreleasepool { ok = bt_speaker_close_locked(); }
    });
    return ok;
}

static unsigned bt_log_state_transition_locked(unsigned state, unsigned level, unsigned scanner)
{
    if (state == 6) {
        if (bt_last_logged_state != 6 || (!bt_logged_wait_hz && bt_in_hz > 0.0)) {
            fprintf(stderr,
                    "hayt_metal: DualSense BT speaker waiting for Game Mode (inHz=%.1f, need >=95 Hz in native fullscreen)\n",
                    bt_in_hz);
            if (bt_in_hz > 0.0) bt_logged_wait_hz = true;
        }
    } else {
        bt_logged_wait_hz = false;
        if (state == 5 && bt_last_logged_state != 5) {
            fprintf(stderr,
                    "hayt_metal: DualSense BT speaker ready (inHz=%.1f, level=%u, mode=%u, pace=%.2fms)\n",
                    bt_in_hz, level, scanner, bt_pace_sec * 1000.0);
        } else if (state == 3 && (bt_last_logged_state == 5 || bt_last_logged_state == 6)) {
            fprintf(stderr,
                    "hayt_metal: DualSense BT speaker paused (jack_clear=%d, inHz=%.1f)\n",
                    (int)bt_jack_clear, bt_in_hz);
        }
    }
    bt_last_logged_state = state;
    return state;
}

static unsigned bt_speaker_update_locked(uint64_t connection, unsigned level, unsigned scanner, double now)
{
    if (!level || !connection) {
        bt_speaker_close_locked();
        bt_retry_after = 0.0;
        return bt_log_state_transition_locked(level ? 2 : 1, level, scanner);
    }
    if (!bt_pad) {
        if (now < bt_retry_after) return bt_log_state_transition_locked(2, level, scanner);
        bt_retry_after = now + 2.0;
        os_unfair_lock_lock(&stream_lock);
        bt_active_connection = connection;
        bt_active_level = level;
        bt_active_scanner = scanner;
        os_unfair_lock_unlock(&stream_lock);
        if (!bt_speaker_open_locked()) return bt_log_state_transition_locked(2, level, scanner);
        return bt_log_state_transition_locked(3, level, scanner);
    }
    if (bt_removed) {
        bt_speaker_close_locked();
        bt_retry_after = now + 2.0;
        return bt_log_state_transition_locked(2, level, scanner);
    }
    if (!bt_jack_clear || now - bt_jack_time > 0.5) {
        if (bt_routed) bt_speaker_select_locked(false);
        return bt_log_state_transition_locked(3, level, scanner);
    }
    if (!(bt_force_rate || bt_rate_ok)) {
        if (bt_routed) bt_speaker_select_locked(false);
        return bt_log_state_transition_locked(6, level, scanner); // Waiting for native fullscreen (Game Mode) to raise BT rate above ~95 Hz
    }
    if (!bt_routed || bt_active_connection != connection || bt_active_level != level || bt_active_scanner != scanner) {
        os_unfair_lock_lock(&stream_lock);
        bt_active_connection = connection;
        bt_active_level = level;
        bt_active_scanner = scanner;
        configure_speaker(&speaker, connection, level, scanner);
        os_unfair_lock_unlock(&stream_lock);
    }
    if (!bt_routed && !bt_speaker_select_locked(true)) {
        bt_speaker_close_locked();
        bt_retry_after = now + 2.0;
        return bt_log_state_transition_locked(3, level, scanner);
    }
    return bt_log_state_transition_locked(5, level, scanner); // Bluetooth speaker ready
}

static unsigned bt_speaker_update(uint64_t connection, unsigned level, unsigned scanner, double now)
{
    if (!level || !connection) {
        if (bt_hid_queue) {
            dispatch_sync(bt_hid_queue, ^{
                @autoreleasepool {
                    bt_speaker_close_locked();
                    bt_retry_after = 0.0;
                }
            });
        }
        return level ? 2 : 1;
    }
    __block unsigned state = 2;
    dispatch_sync(bt_queue(), ^{
        @autoreleasepool {
            state = bt_speaker_update_locked(connection, level, scanner, now);
        }
    });
    return state;
}

#endif // WM_BT_SPEAKER_FIXTURE
