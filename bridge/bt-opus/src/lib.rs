//! Minimal C-ABI static library wrapping `opus-pure` for DualSense Bluetooth
//! speaker audio (48 kHz, mono, 10 ms CELT CBR frames, complexity 10).
//!
//! Uses `Application::RestrictedLowDelay` (CELT-only) and `RateControl::Cbr`
//! so every encoded 480-sample frame fits inside the exact fixed byte budget
//! required by DualSense Bluetooth HID output reports (`0x32` at 60 B / 48 kbps
//! and `0x33` at 80 B / 64 kbps).
//!
//! When `pad_to_bytes > wire_bytes`, each single-frame Code 0 packet is
//! wrapped into an RFC 6716 §3.2.5 Code 3 (`c=3`, `p=1`, `M=1`) packet whose
//! declared padding expands the frame to `pad_to_bytes` (e.g. 200 B for the
//! DualSense hardware Opus decoder) without inflating Bluetooth wire size.
//! Mono (`0xF3` TOC) doubles bits per channel on the physically mono speaker
//! and decodes cleanly through the DualSense's 2-channel Opus decoder.

use opus_pure::{Application, OpusEncoder, RateControl};

/// Samples per channel in one 10 ms Opus frame at 48 kHz.
pub const FRAME_SAMPLES: usize = 480;
/// Allowed fixed frame byte sizes (40..=200 bytes = 32..=160 kbps CBR).
pub const MIN_FRAME_BYTES: usize = 40;
pub const MAX_FRAME_BYTES: usize = 200;
/// Maximum RFC 6716 §3.2.5 single-byte padding length (< 254).
pub const MAX_SINGLE_PAD_LEN: usize = 253;

/// Opaque encoder handle owned by the C/Objective-C bridge.
pub struct HaytBtOpus {
    encoder: OpusEncoder,
    wire_bytes: usize,
    raw_bytes: usize,
    pad_to_bytes: usize,
    mono: [f32; FRAME_SAMPLES],
    raw_scratch: [u8; MAX_FRAME_BYTES],
}

fn build_encoder(raw_bytes: usize) -> Option<OpusEncoder> {
    if !(MIN_FRAME_BYTES..=MAX_FRAME_BYTES).contains(&raw_bytes) {
        return None;
    }
    let mut encoder = OpusEncoder::new(48_000, 1, Application::RestrictedLowDelay).ok()?;
    encoder.bitrate_bps = (raw_bytes as i32) * 8 * 100;
    encoder.rate_control = RateControl::Cbr;
    encoder.complexity = 10;
    Some(encoder)
}

impl HaytBtOpus {
    /// Creates a new unpadded 48 kHz mono CELT CBR encoder targeting `frame_bytes` per 10 ms frame.
    pub fn new(frame_bytes: usize) -> Option<Self> {
        Self::new_padded(frame_bytes, 0)
    }

    /// Creates a 48 kHz mono CELT CBR encoder emitting `wire_bytes` per 10 ms frame.
    ///
    /// When `pad_to_bytes > wire_bytes`, encodes `wire_bytes - 2` raw bytes and wraps
    /// the frame in RFC 6716 §3.2.5 Code 3 padding (`pad_len = pad_to_bytes - wire_bytes`)
    /// so a fixed-buffer decoder reading `pad_to_bytes` decodes only the real CELT payload.
    pub fn new_padded(wire_bytes: usize, pad_to_bytes: usize) -> Option<Self> {
        if !(MIN_FRAME_BYTES..=MAX_FRAME_BYTES).contains(&wire_bytes) {
            return None;
        }
        let (raw_bytes, effective_pad_to) = if pad_to_bytes == 0 || pad_to_bytes == wire_bytes {
            (wire_bytes, 0)
        } else if pad_to_bytes > wire_bytes {
            let pad_len = pad_to_bytes - wire_bytes;
            if pad_len > MAX_SINGLE_PAD_LEN {
                return None;
            }
            let raw = wire_bytes.checked_sub(2)?;
            if raw < MIN_FRAME_BYTES {
                return None;
            }
            (raw, pad_to_bytes)
        } else {
            return None;
        };
        Some(Self {
            encoder: build_encoder(raw_bytes)?,
            wire_bytes,
            raw_bytes,
            pad_to_bytes: effective_pad_to,
            mono: [0.0; FRAME_SAMPLES],
            raw_scratch: [0u8; MAX_FRAME_BYTES],
        })
    }

    /// Resets encoder state cleanly after a silence hangover gap.
    pub fn reset(&mut self) {
        if let Some(fresh) = build_encoder(self.raw_bytes) {
            self.encoder = fresh;
        }
    }

    /// Sanitizes `FRAME_SAMPLES` mono samples and encodes one fixed-size CBR mono frame.
    pub fn encode_mono(&mut self, mono: &[f32; FRAME_SAMPLES], out: &mut [u8]) -> Option<usize> {
        if out.len() < self.wire_bytes {
            return None;
        }
        for (dst, &s) in self.mono.iter_mut().zip(mono.iter()) {
            *dst = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
        }
        if self.pad_to_bytes == 0 {
            let target = &mut out[..self.wire_bytes];
            let written = self.encoder.encode(&self.mono, FRAME_SAMPLES, target).ok()?;
            if written > self.wire_bytes {
                return None;
            }
            if written < self.wire_bytes {
                target[written..].fill(0);
            }
            return Some(self.wire_bytes);
        }

        let raw = &mut self.raw_scratch[..self.raw_bytes];
        let written = self.encoder.encode(&self.mono, FRAME_SAMPLES, raw).ok()?;
        if written == 0 || written > self.raw_bytes {
            return None;
        }
        if written < self.raw_bytes {
            raw[written..].fill(0);
        }
        // Only single-frame Code 0 packets can be rewritten directly into Code 3 M=1 p=1.
        if (raw[0] & 0x03) != 0 {
            return None;
        }
        let pad_len = self.pad_to_bytes - self.wire_bytes;
        out[0] = (raw[0] & 0xFC) | 0x03; // c = 3 (arbitrary frame count + padding header)
        out[1] = 0x41; // v = 0 (CBR), p = 1 (padding present), M = 1 frame
        out[2] = pad_len as u8;
        out[3..self.wire_bytes].copy_from_slice(&raw[1..self.raw_bytes]);
        Some(self.wire_bytes)
    }
}

/// Allocates a new unpadded encoder handle for `frame_bytes` (`40..=200`). Returns null on invalid input.
#[unsafe(no_mangle)]
pub extern "C" fn hayt_bt_opus_new(frame_bytes: u32) -> *mut HaytBtOpus {
    match HaytBtOpus::new(frame_bytes as usize) {
        Some(enc) => Box::into_raw(Box::new(enc)),
        None => std::ptr::null_mut(),
    }
}

/// Allocates a new encoder handle emitting `wire_bytes` with optional RFC 6716 Code 3 padding
/// declaring a total packet length of `pad_to_bytes` (0 or equal to `wire_bytes` disables padding).
#[unsafe(no_mangle)]
pub extern "C" fn hayt_bt_opus_new_padded(wire_bytes: u32, pad_to_bytes: u32) -> *mut HaytBtOpus {
    match HaytBtOpus::new_padded(wire_bytes as usize, pad_to_bytes as usize) {
        Some(enc) => Box::into_raw(Box::new(enc)),
        None => std::ptr::null_mut(),
    }
}

/// Encodes 480 mono 48 kHz float samples into `enc->wire_bytes` CBR Opus bytes at `out`.
///
/// # Safety
/// `enc` must be null or a valid pointer returned by `hayt_bt_opus_new` /
/// `hayt_bt_opus_new_padded` with exclusive access. `mono480` must be valid for
/// 480 `f32` reads. `out` must be valid for `out_cap` byte writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hayt_bt_opus_encode_mono(
    enc: *mut HaytBtOpus,
    mono480: *const f32,
    out: *mut u8,
    out_cap: u32,
) -> i32 {
    if enc.is_null() || mono480.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: Caller guarantees exclusive valid pointers for the duration of this call.
    let state = unsafe { &mut *enc };
    if (out_cap as usize) < state.wire_bytes {
        return -1;
    }
    // SAFETY: `mono480` points to FRAME_SAMPLES readable floats.
    let mono = unsafe { &*mono480.cast::<[f32; FRAME_SAMPLES]>() };
    // SAFETY: `out` points to out_cap writable bytes.
    let dst = unsafe { std::slice::from_raw_parts_mut(out, out_cap as usize) };
    match state.encode_mono(mono, dst) {
        Some(n) => n as i32,
        None => -1,
    }
}

/// Resets encoder history cleanly. Safe to call with null.
///
/// # Safety
/// `enc` must be null or a valid pointer returned by `hayt_bt_opus_new` with exclusive access.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hayt_bt_opus_reset(enc: *mut HaytBtOpus) {
    if enc.is_null() {
        return;
    }
    // SAFETY: Caller guarantees exclusive valid pointer.
    unsafe { (*enc).reset() };
}

/// Frees an encoder created by `hayt_bt_opus_new`. Safe to call with null.
///
/// # Safety
/// `enc` must be null or a valid pointer returned by `hayt_bt_opus_new`, freed at most once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hayt_bt_opus_free(enc: *mut HaytBtOpus) {
    if enc.is_null() {
        return;
    }
    // SAFETY: Ownership transfers back to Box and is dropped once.
    unsafe { drop(Box::from_raw(enc)) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use opus_pure::OpusDecoder;

    const STEREO_SAMPLES: usize = FRAME_SAMPLES * 2;

    fn verify_cbr_round_trip(frame_bytes: usize) {
        let mut enc = HaytBtOpus::new(frame_bytes).expect("encoder");
        let mut dec = OpusDecoder::new(48_000, 2).expect("decoder");

        // Silence check.
        let silence = [0.0f32; FRAME_SAMPLES];
        let mut pkt = vec![0u8; frame_bytes];
        assert_eq!(enc.encode_mono(&silence, &mut pkt), Some(frame_bytes));
        let mut pcm_out = vec![0.0f32; STEREO_SAMPLES];
        let n = dec.decode(&pkt, FRAME_SAMPLES, &mut pcm_out).expect("decode silence");
        assert_eq!(n, FRAME_SAMPLES);
        let sil_rms = (pcm_out.iter().map(|s| (*s as f64) * (*s as f64)).sum::<f64>()
            / (STEREO_SAMPLES as f64))
            .sqrt();
        assert!(sil_rms < 0.01, "silence RMS too high for {frame_bytes} B: {sil_rms}");

        // Chime round-trip check (660 Hz then 880 Hz).
        enc.reset();
        let mut dec = OpusDecoder::new(48_000, 2).expect("decoder reset");
        let mut sum_sq = 0.0f64;
        let mut count = 0usize;
        for f in 0..40 {
            let hz = if f < 20 { 660.0 } else { 880.0 };
            let mut mono = [0.0f32; FRAME_SAMPLES];
            for (s, slot) in mono.iter_mut().enumerate() {
                let t = ((f * FRAME_SAMPLES + s) as f64) / 48_000.0;
                *slot = (0.5 * (std::f64::consts::TAU * hz * t).sin()) as f32;
            }
            assert_eq!(enc.encode_mono(&mono, &mut pkt), Some(frame_bytes));
            let decoded = dec.decode(&pkt, FRAME_SAMPLES, &mut pcm_out).expect("decode chime");
            assert_eq!(decoded, FRAME_SAMPLES);
            if f >= 4 {
                for &sample in &pcm_out {
                    sum_sq += (sample as f64) * (sample as f64);
                    count += 1;
                }
            }
        }
        let chime_rms = (sum_sq / count as f64).sqrt();
        assert!(
            chime_rms > 0.15,
            "chime RMS too low for {frame_bytes} B ({} kbps): {chime_rms}",
            frame_bytes * 8 / 10
        );

        // Low-level chime round-trip (matches default speaker level 3: 0.36 * 0.075 = 0.027).
        enc.reset();
        let mut dec = OpusDecoder::new(48_000, 2).expect("decoder reset low");
        let amp = 0.027f64;
        let expected_rms = amp / std::f64::consts::SQRT_2;
        let mut low_sq = 0.0f64;
        let mut low_count = 0usize;
        for f in 0..40 {
            let hz = if f < 20 { 660.0 } else { 880.0 };
            let mut mono = [0.0f32; FRAME_SAMPLES];
            for (s, slot) in mono.iter_mut().enumerate() {
                let t = ((f * FRAME_SAMPLES + s) as f64) / 48_000.0;
                *slot = (amp * (std::f64::consts::TAU * hz * t).sin()) as f32;
            }
            assert_eq!(enc.encode_mono(&mono, &mut pkt), Some(frame_bytes));
            let decoded = dec.decode(&pkt, FRAME_SAMPLES, &mut pcm_out).expect("decode low chime");
            assert_eq!(decoded, FRAME_SAMPLES);
            if f >= 4 {
                for &sample in &pcm_out {
                    low_sq += (sample as f64) * (sample as f64);
                    low_count += 1;
                }
            }
        }
        let low_rms = (low_sq / low_count as f64).sqrt();
        assert!(
            (low_rms - expected_rms).abs() < expected_rms * 0.25,
            "low-level chime RMS drifted for {frame_bytes} B: got {low_rms}, expected ~{expected_rms}"
        );
    }

    #[test]
    fn encodes_48kbps_60b_and_64kbps_80b_celt_cbr() {
        verify_cbr_round_trip(60);
        verify_cbr_round_trip(80);
    }

    fn verify_code3_padded_round_trip(wire_bytes: usize, pad_to_bytes: usize) {
        let mut enc = HaytBtOpus::new_padded(wire_bytes, pad_to_bytes).expect("padded encoder");
        let mut dec_stereo = OpusDecoder::new(48_000, 2).expect("stereo decoder");
        let mut dec_mono = OpusDecoder::new(48_000, 1).expect("mono decoder");
        let expected_pad = (pad_to_bytes - wire_bytes) as u8;

        // Silence with non-zero garbage tail past wire_bytes simulating fixed HW buffer.
        let silence = [0.0f32; FRAME_SAMPLES];
        let mut wire = vec![0u8; wire_bytes];
        assert_eq!(enc.encode_mono(&silence, &mut wire), Some(wire_bytes));
        assert_eq!(wire[0], 0xF3);
        assert_eq!(wire[1], 0x41);
        assert_eq!(wire[2], expected_pad);

        let mut hw_buf = vec![0xA5u8; pad_to_bytes];
        hw_buf[..wire_bytes].copy_from_slice(&wire);
        let mut pcm_stereo = vec![0.0f32; STEREO_SAMPLES];
        let mut pcm_mono = vec![0.0f32; FRAME_SAMPLES];
        assert_eq!(dec_stereo.decode(&hw_buf, FRAME_SAMPLES, &mut pcm_stereo).expect("decode padded silence stereo"), FRAME_SAMPLES);
        assert_eq!(dec_mono.decode(&hw_buf, FRAME_SAMPLES, &mut pcm_mono).expect("decode padded silence mono"), FRAME_SAMPLES);
        let sil_rms = (pcm_stereo.iter().map(|s| (*s as f64) * (*s as f64)).sum::<f64>()
            / (STEREO_SAMPLES as f64))
            .sqrt();
        assert!(sil_rms < 0.01, "padded silence RMS too high for {wire_bytes}->{pad_to_bytes}: {sil_rms}");

        // 660/880 Hz chime with non-zero garbage tail past wire_bytes.
        enc.reset();
        let mut dec_stereo = OpusDecoder::new(48_000, 2).expect("stereo decoder reset");
        let mut dec_mono = OpusDecoder::new(48_000, 1).expect("mono decoder reset");
        let amp = 0.153f64;
        let expected_rms = amp / std::f64::consts::SQRT_2;
        let mut sum_sq = 0.0f64;
        let mut count = 0usize;
        let mut ref_all = Vec::with_capacity(40 * FRAME_SAMPLES);
        let mut dec_all = Vec::with_capacity(40 * FRAME_SAMPLES);
        for f in 0..40 {
            let hz = if f < 20 { 660.0 } else { 880.0 };
            let mut mono = [0.0f32; FRAME_SAMPLES];
            for (s, slot) in mono.iter_mut().enumerate() {
                let t = ((f * FRAME_SAMPLES + s) as f64) / 48_000.0;
                *slot = (amp * (std::f64::consts::TAU * hz * t).sin()) as f32;
            }
            ref_all.extend_from_slice(&mono);
            assert_eq!(enc.encode_mono(&mono, &mut wire), Some(wire_bytes));
            assert_eq!(wire[0], 0xF3);
            assert_eq!(wire[1], 0x41);
            assert_eq!(wire[2], expected_pad);
            hw_buf.fill(0xA5);
            hw_buf[..wire_bytes].copy_from_slice(&wire);
            assert_eq!(dec_stereo.decode(&hw_buf, FRAME_SAMPLES, &mut pcm_stereo).expect("decode padded chime stereo"), FRAME_SAMPLES);
            assert_eq!(dec_mono.decode(&hw_buf, FRAME_SAMPLES, &mut pcm_mono).expect("decode padded chime mono"), FRAME_SAMPLES);
            for s in 0..FRAME_SAMPLES {
                assert!((pcm_stereo[2 * s] - pcm_stereo[2 * s + 1]).abs() < 1e-6);
                dec_all.push(pcm_stereo[2 * s]);
            }
            if f >= 4 {
                for &sample in &pcm_stereo {
                    sum_sq += (sample as f64) * (sample as f64);
                    count += 1;
                }
            }
        }
        let chime_rms = (sum_sq / count as f64).sqrt();
        assert!(
            (chime_rms - expected_rms).abs() < expected_rms * 0.20,
            "padded chime RMS drifted for {wire_bytes}->{pad_to_bytes}: got {chime_rms}, expected ~{expected_rms}"
        );
        // Verify aligned steady-state SNR (around 120-sample CELT algorithmic delay).
        let mut best_snr = f64::NEG_INFINITY;
        for lag in 100..=140usize {
            let (mut se, mut ee) = (0.0f64, 0.0f64);
            for i in (4 * FRAME_SAMPLES)..(18 * FRAME_SAMPLES) {
                let r = ref_all[i] as f64;
                let d = dec_all[i + lag] as f64 - r;
                se += r * r;
                ee += d * d;
            }
            let snr = 10.0 * (se / (ee + 1e-30)).log10();
            if snr > best_snr {
                best_snr = snr;
            }
        }
        assert!(
            best_snr > 35.0,
            "mono complexity-10 padded chime SNR too low for {wire_bytes}->{pad_to_bytes}: {best_snr:.2} dB"
        );
    }

    #[test]
    fn encodes_code3_padded_60_and_80_to_200_bytes() {
        verify_code3_padded_round_trip(60, 200);
        verify_code3_padded_round_trip(80, 200);
    }

    #[test]
    fn c_abi_validates_bounds_and_null_pointers() {
        assert!(hayt_bt_opus_new(0).is_null());
        assert!(hayt_bt_opus_new(39).is_null());
        assert!(hayt_bt_opus_new(201).is_null());
        assert!(hayt_bt_opus_new_padded(60, 59).is_null());
        assert!(hayt_bt_opus_new_padded(60, 314).is_null());
        assert!(hayt_bt_opus_new_padded(41, 200).is_null());

        let enc = hayt_bt_opus_new(60);
        assert!(!enc.is_null());
        let mono = [0.0f32; FRAME_SAMPLES];
        let mut out = [0u8; 60];
        // SAFETY: Test owns valid pointers; null and short-cap cases return -1.
        unsafe {
            assert_eq!(hayt_bt_opus_encode_mono(std::ptr::null_mut(), mono.as_ptr(), out.as_mut_ptr(), 60), -1);
            assert_eq!(hayt_bt_opus_encode_mono(enc, std::ptr::null(), out.as_mut_ptr(), 60), -1);
            assert_eq!(hayt_bt_opus_encode_mono(enc, mono.as_ptr(), std::ptr::null_mut(), 60), -1);
            assert_eq!(hayt_bt_opus_encode_mono(enc, mono.as_ptr(), out.as_mut_ptr(), 59), -1);
            assert_eq!(hayt_bt_opus_encode_mono(enc, mono.as_ptr(), out.as_mut_ptr(), 60), 60);
            hayt_bt_opus_reset(std::ptr::null_mut());
            hayt_bt_opus_reset(enc);
            hayt_bt_opus_free(std::ptr::null_mut());
            hayt_bt_opus_free(enc);
        }

        let penc = hayt_bt_opus_new_padded(60, 200);
        assert!(!penc.is_null());
        let mut pout = [0u8; 60];
        // SAFETY: Test owns valid padded encoder handle and buffers.
        unsafe {
            assert_eq!(hayt_bt_opus_encode_mono(penc, mono.as_ptr(), pout.as_mut_ptr(), 60), 60);
            assert_eq!(&pout[..3], &[0xF3, 0x41, 140]);
            hayt_bt_opus_free(penc);
        }
    }
}
