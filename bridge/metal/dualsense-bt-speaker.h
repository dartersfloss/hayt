// Clean-room Bluetooth DualSense speaker transport over macOS IOHIDDevice.
//
// Uses proven Game Mode sweet-spot framing (verified on macOS 27.2.1):
//   - Default: report 0x32 (142 B), two 60-byte 48 kbps CBR CELT frames (~6.69 KB/s)
//   - Optional: HAYT_DUALSENSE_BT_KBPS=64 -> report 0x33 (206 B), two 80-byte frames (~9.51 KB/s)
//   - Paced at 2 * 480 / 48000 s (20.000 ms) with async IOHIDDeviceSetReportWithCallback
//   - Silence hangover gate stops all BT audio packets after 1.5 s of silence
//   - Game Mode input-rate gate (bt_in_hz >= 95 Hz, overridable via HAYT_DUALSENSE_BT_FORCE=1)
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

    BT_OPUS_FRAME_SAMPLES = 480,
    BT_OPUS_BYTES_48K = 60,
    BT_OPUS_BYTES_64K = 80,
    BT_MAX_OPUS_BYTES = 80,

    BT_BUF_LEN_HINT = 48,
    BT_POOL_SIZE = 8,
    BT_MAX_IN_FLIGHT = 4,
    BT_INTERVAL_NS = 20000000ULL, // 2 * 480 / 48000 s (exact 20 ms Opus cadence)
};

static const uint32_t BT_CRC32_SEED_A2 = 0xEADA2D49u;
static const double BT_HANGOVER_SEC = 1.5;
static const double BT_GAME_MODE_MIN_HZ = 95.0;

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

static inline bool bt_wait_for_burst(bool was_streaming, bool has_cue, unsigned max_count, double oldest_age, double now)
{
    return !was_streaming && !has_cue && max_count > 0 && max_count < (2u * BT_OPUS_FRAME_SAMPLES)
        && oldest_age > 0.0 && now >= oldest_age && (now - oldest_age) < 0.015;
}

#ifndef WM_BT_SPEAKER_FIXTURE

typedef struct {
    uint8_t buf[BT_REPORT_LEN_33];
    bool in_use;
} BtAsyncSlot;

static dispatch_queue_t bt_hid_queue;
static dispatch_source_t bt_stream_timer;
static IOHIDDeviceRef bt_pad;
static HaytBtOpus *bt_opus;
static uint8_t bt_report_id = BT_REPORT_ID_32;
static size_t bt_report_len = BT_REPORT_LEN_32;
static uint8_t bt_frame_bytes = BT_OPUS_BYTES_48K;
static uint8_t bt_seq;
static uint8_t bt_pkt_counter;
static bool bt_removed;
static bool bt_routed;
static bool bt_jack_clear;
static bool bt_was_streaming;
static bool bt_force_rate;
static double bt_jack_time;
static double bt_rate_window_start;
static unsigned bt_rate_window_count;
static double bt_in_hz;
static double bt_last_active;
static double bt_retry_after;
static BtAsyncSlot bt_slots[BT_POOL_SIZE];
static int bt_in_flight;
static unsigned bt_dropped_inflight;
static unsigned bt_cb_errors;
static uint64_t bt_active_connection;
static unsigned bt_active_level;
static unsigned bt_active_scanner;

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
}

static IOHIDDeviceRef bt_pad_find(void)
{
    io_iterator_t devices = 0;
    if (IOServiceGetMatchingServices(kIOMainPortDefault, IOServiceMatching("IOHIDDevice"),
                                     &devices) != KERN_SUCCESS) return NULL;
    IOHIDDeviceRef pad = NULL;
    unsigned count = 0;
    io_service_t entry;
    while ((entry = IOIteratorNext(devices))) {
        CFMutableDictionaryRef props = NULL;
        if (IORegistryEntryCreateCFProperties(entry, &props, NULL, 0) == KERN_SUCCESS && props) {
            NSDictionary *p = CFBridgingRelease(props);
            if (bt_pad_matches([p[@"VendorID"] intValue], [p[@"ProductID"] intValue],
                               [p[@"PrimaryUsagePage"] intValue], [p[@"PrimaryUsage"] intValue],
                               p[@"Transport"])) {
                if (++count == 1) pad = IOHIDDeviceCreate(NULL, entry);
            }
        }
        IOObjectRelease(entry);
    }
    IOObjectRelease(devices);
    if (count > 1 && pad) { CFRelease(pad); pad = NULL; }
    return pad;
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
    if (trace) fprintf(stderr, "DualSense BT speaker path=%s r31=0x%08x r32=0x%08x inHz=%.1f\n",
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
    bt_in_hz = 0.0;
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

static void bt_stream_tick(void)
{
    if (!bt_pad || bt_removed || !bt_routed || !bt_opus) return;
    double now = CACurrentMediaTime();
    if (!bt_jack_clear || now - bt_jack_time > 0.5 || !bt_rate_ready(bt_in_hz, bt_force_rate)) {
        bt_was_streaming = false;
        return;
    }

    float pcm0[BT_OPUS_FRAME_SAMPLES];
    float pcm1[BT_OPUS_FRAME_SAMPLES];
    bool a0 = false, a1 = false;
    bool defer_burst = false;
    os_unfair_lock_lock(&stream_lock);
    uint64_t conn = bt_active_connection;
    unsigned lvl = bt_active_level;
    unsigned scn = bt_active_scanner;
    configure_speaker(&speaker, conn, lvl, scn);
    if (!bt_was_streaming && !speaker.cue_left) {
        unsigned max_count = 0;
        double oldest_age = 0.0;
        for (unsigned i = 0; i < DS_SOURCES; i++) {
            const SpeakerRing *ring = &speaker.sources[i];
            if (ring->count > max_count) max_count = ring->count;
            if (ring->count > 0) {
                double age = ring->age[ring->head];
                if (oldest_age == 0.0 || age < oldest_age) oldest_age = age;
            }
        }
        defer_burst = bt_wait_for_burst(bt_was_streaming, false, max_count, oldest_age, now);
    }
    if (!defer_burst) {
        a0 = speaker_pull_mono(&speaker, pcm0, BT_OPUS_FRAME_SAMPLES, now);
        a1 = speaker_pull_mono(&speaker, pcm1, BT_OPUS_FRAME_SAMPLES, now);
    }
    os_unfair_lock_unlock(&stream_lock);
    if (defer_burst) return;

    bool active = a0 || a1;
    if (!bt_hangover_active(active, now, &bt_last_active)) {
        bt_was_streaming = false;
        return;
    }
    if (!bt_was_streaming) {
        hayt_bt_opus_reset(bt_opus);
        bt_was_streaming = true;
    }
    if (bt_in_flight >= BT_MAX_IN_FLIGHT) {
        bt_dropped_inflight++;
        return;
    }

    BtAsyncSlot *slot = NULL;
    for (int i = 0; i < BT_POOL_SIZE; i++) {
        if (!bt_slots[i].in_use) {
            slot = &bt_slots[i];
            break;
        }
    }
    if (!slot) {
        bt_dropped_inflight++;
        return;
    }

    uint8_t two_opus[2 * BT_MAX_OPUS_BYTES];
    int32_t n0 = hayt_bt_opus_encode_mono(bt_opus, pcm0, two_opus, bt_frame_bytes);
    int32_t n1 = hayt_bt_opus_encode_mono(bt_opus, pcm1, two_opus + bt_frame_bytes, bt_frame_bytes);
    if (n0 != (int32_t)bt_frame_bytes || n1 != (int32_t)bt_frame_bytes) return;

    bt_build_report_audio(slot->buf, bt_report_id, bt_report_len,
                          &bt_seq, &bt_pkt_counter, bt_frame_bytes, two_opus);
    slot->in_use = true;
    bt_in_flight++;

    IOReturn r = IOHIDDeviceSetReportWithCallback(
        bt_pad, kIOHIDReportTypeOutput, (CFIndex)bt_report_id,
        slot->buf, (CFIndex)bt_report_len, 1.0, bt_async_cb, slot);
    if (r != kIOReturnSuccess) {
        slot->in_use = false;
        if (bt_in_flight > 0) bt_in_flight--;
        bt_cb_errors++;
    }
}

static bool bt_speaker_open_locked(void)
{
    if (bt_pad) return false;
    bt_select_profile();
    bt_pad = bt_pad_find();
    if (!bt_pad) return false;
    if (IOHIDDeviceOpen(bt_pad, kIOHIDOptionsTypeNone) != kIOReturnSuccess) {
        CFRelease(bt_pad);
        bt_pad = NULL;
        return false;
    }
    bt_opus = hayt_bt_opus_new(bt_frame_bytes);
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

    bt_removed = bt_routed = bt_jack_clear = bt_was_streaming = false;
    bt_jack_time = bt_rate_window_start = bt_in_hz = bt_last_active = 0.0;
    bt_rate_window_count = bt_dropped_inflight = bt_cb_errors = 0;
    bt_in_flight = 0;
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
    dispatch_source_set_timer(bt_stream_timer, DISPATCH_TIME_NOW, BT_INTERVAL_NS, 500 * NSEC_PER_USEC);
    dispatch_source_set_event_handler(bt_stream_timer, ^{ @autoreleasepool { bt_stream_tick(); } });
    dispatch_resume(bt_stream_timer);
    if (trace) fprintf(stderr, "DualSense BT speaker opened report=0x%02X len=%zu frame=%uB force=%d\n",
                       bt_report_id, bt_report_len, bt_frame_bytes, bt_force_rate);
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
    bt_removed = bt_routed = bt_jack_clear = bt_was_streaming = false;
    bt_in_hz = bt_last_active = 0.0;
    bt_in_flight = 0;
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

static unsigned bt_speaker_update_locked(uint64_t connection, unsigned level, unsigned scanner, double now)
{
    if (!level || !connection) {
        bt_speaker_close_locked();
        bt_retry_after = 0.0;
        return level ? 2 : 1;
    }
    if (!bt_pad) {
        if (now < bt_retry_after) return 2;
        bt_retry_after = now + 2.0;
        os_unfair_lock_lock(&stream_lock);
        bt_active_connection = connection;
        bt_active_level = level;
        bt_active_scanner = scanner;
        os_unfair_lock_unlock(&stream_lock);
        if (!bt_speaker_open_locked()) return 2;
        return 3;
    }
    if (bt_removed) {
        bt_speaker_close_locked();
        bt_retry_after = now + 2.0;
        return 2;
    }
    if (!bt_jack_clear || now - bt_jack_time > 0.5) {
        if (bt_routed) bt_speaker_select_locked(false);
        return 3;
    }
    if (!bt_rate_ready(bt_in_hz, bt_force_rate)) {
        if (bt_routed) bt_speaker_select_locked(false);
        return 6; // Waiting for native fullscreen (Game Mode) to raise BT rate above ~95 Hz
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
        return 3;
    }
    return 5; // Bluetooth speaker ready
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
