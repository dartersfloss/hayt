//! Inline fractional constants (operand codes 240 to 248: 0.5, 1.0, 2.0,
//! 4.0, their negatives, and 1/(2*pi)) in 16-bit sources of `v_pack_b32_f16`,
//! `v_fma_mix_f32`, `v_fma_mixlo_f16`, and `v_fma_mixhi_f16`.
//!
//! An inline constant takes the type of its operand: 1.0 is `0x3C00` in a
//! 16-bit source and `0x3F800000` in a 32-bit one. Each program with the
//! inline constant must lower identically to the same program with the
//! corresponding literal.

use super::f16_host_tests::rne16;
use super::fast_math_tests::lowered;
use super::lower::Mac;
use crate::{gfx10, resource};

const CODES: std::ops::RangeInclusive<u32> = 240..=248;
const LITERAL: u32 = 255;
const V1: u32 = 257;
const V2: u32 = 258;

fn vop3(head: u32, src: [u32; 3], tail: u32) -> Vec<u32> {
    vec![head, src[0] | src[1] << 9 | src[2] << 18 | tail]
}

fn pack(a: u32, b: u32, opsel: u32) -> Vec<u32> {
    vop3(0xD711_0000 | opsel << 11, [a, b, 0], 0)
}

fn mix(op: u32, src: [u32; 3], half: u32) -> Vec<u32> {
    vop3(0xCC00_0000 | op << 16 | (half >> 2) << 14, src, (half & 3) << 27)
}

fn full(code: u32) -> u32 {
    resource::inline(code as u8).expect("inline fractional constant")
}

fn half(code: u32) -> u32 {
    rne16(f32::from_bits(full(code))).into()
}

fn text(words: &[u32]) -> String {
    let code: Vec<u8> = words.iter().chain(&[0xBF81_0000]).flat_map(|w| w.to_le_bytes()).collect();
    gfx10::decode(&code).expect("decodes")[0].text(true)
}

fn reads_as(form: &dyn Fn(u32) -> Vec<u32>, code: u32, value: u32, mac: Mac) -> bool {
    let mut literal = form(LITERAL);
    literal.push(value);
    lowered(&form(code), mac).dxil == lowered(&literal, mac).dxil
}

type Form = Box<dyn Fn(u32) -> Vec<u32>>;

fn forms() -> (Vec<Form>, Vec<Form>) {
    let mut halves: Vec<Form> = vec![
        Box::new(|k| pack(k, V2, 0)),
        Box::new(|k| pack(V1, k, 0)),
        Box::new(|k| pack(k, k, 0)),
    ];
    let mut fulls: Vec<Form> = Vec::new();
    for op in 0x20..=0x22 {
        halves.push(Box::new(move |k| mix(op, [V1, V2, k], 4)));
        halves.push(Box::new(move |k| mix(op, [k, k, V1], 3)));
        halves.push(Box::new(move |k| mix(op, [V1, k, V2], 7)));
        fulls.push(Box::new(move |k| mix(op, [V1, V2, k], 0)));
        fulls.push(Box::new(move |k| mix(op, [V1, k, V2], 5)));
    }
    (halves, fulls)
}

fn mac_configs() -> [Mac; 2] {
    [
        Mac::default(),
        Mac {
            f16_host: true,
            f16_lean: true,
            native_f16: true,
            fast_math: true,
            dxil_fast_math: true,
            ..Mac::default()
        },
    ]
}

fn always(form: &dyn Fn(u32) -> Vec<u32>, code: u32, value: u32, macs: [Mac; 2]) -> bool {
    macs.into_iter().all(|mac| reads_as(form, code, value, mac))
}

#[test]
fn test_programs_match_expected_instructions() {
    assert_eq!(text(&pack(V1, 242, 0)), "v_pack_b32_f16 v0, v1, 1.0");
    assert_eq!([half(240), half(242), half(247), half(248)], [0x3800, 0x3C00, 0xC400, 0x3118]);
    for (op, name) in [(0x20, "v_fma_mix_f32"), (0x21, "v_fma_mixlo_f16"), (0x22, "v_fma_mixhi_f16")] {
        assert!(text(&mix(op, [V1, V2, 242], 4)).starts_with(name));
    }
}

#[test]
fn inline_constant_in_16bit_source_uses_f16_bits() {
    let wrong: Vec<String> = forms()
        .0
        .iter()
        .flat_map(|form| CODES.filter(|&k| !always(form, k, half(k), mac_configs())).map(|k| text(&form(k))))
        .collect();
    assert!(wrong.is_empty(), "{} constants mismatched:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn inline_constant_in_32bit_source_uses_f32_bits() {
    for form in forms().1 {
        for k in CODES {
            assert!(always(&form, k, full(k), mac_configs()), "{}", text(&form(k)));
        }
    }
}

#[test]
fn upper_half_of_inline_f16_constant_is_zero() {
    for k in CODES {
        assert_eq!(half(k) >> 16, 0);
        assert!(always(&|k| pack(V1, k, 2), k, half(k), mac_configs()), "{}", text(&pack(V1, k, 2)));
    }
}
