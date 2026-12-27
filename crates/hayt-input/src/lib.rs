//! Console input subsystem (`gameinput`, bindings, stick shaping, DualSense routing,
//! and `title_controls`).
//!
//! Menu/settings callbacks into `hayt-hle::settings` are registered via
//! [`register_settings_hooks`] at HLE initialization so `hayt-input` stays
//! decoupled from `hayt-hle`.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::OnceLock;

pub mod gameinput;
pub mod title_controls;

/// Which physical thumbstick a response curve setting applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stick {
    Left,
    Right,
}

/// The controls the Controls page sets (`gameinput::controls`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// The mouse look's speed (`HAYT_MOUSE_SENS`).
    MouseSpeed,
    /// The look's speed while aiming, over the mouse look's (`controls.ini` `ads_sensitivity`).
    AimSpeed,
    /// `controls.ini` `invert_y`.
    InvertY,
    /// The scroll wheel zooms while aiming (`controls.ini` `scroll_zoom`).
    ScrollZoom,
    /// `controls.ini` `wheel_invert`.
    WheelInvert,
    /// `controls.ini` `keyboard_driving`.
    KeyboardDriving,
    /// `controls.ini` `vehicle_auto_center`.
    AutoCenter,
    /// The mouse flies and I / J / K / L do nothing, or the other way (`controls.ini` `flight_mouse`).
    FlightMouse,
    /// The left button also presses the fight button with no weapon out (`controls.ini` `lmb_melee`).
    ClickFights,
}

/// Settings menu action bits polled by `gameinput` and consumed by `hayt-hle::settings`.
pub mod menu_actions {
    pub const UP: u32 = 1;
    pub const DOWN: u32 = 2;
    pub const LEFT: u32 = 4;
    pub const RIGHT: u32 = 8;
    pub const CONFIRM: u32 = 0x10;
    pub const BACK: u32 = 0x20;
    pub const PREV_PAGE: u32 = 0x40;
    pub const NEXT_PAGE: u32 = 0x80;
    pub const TOGGLE: u32 = 0x100;
}

/// Callbacks into `hayt-hle::settings` supplied once during runtime startup.
#[derive(Clone, Copy)]
pub struct SettingsHooks {
    pub input: fn(u32) -> bool,
    pub raw_keys: fn(&[u8]),
    pub toggle_first_person: fn(),
    pub toggle_display_mode: fn(),
    pub step: fn(&str, isize) -> bool,
}

static SETTINGS_HOOKS: OnceLock<SettingsHooks> = OnceLock::new();

/// Registers settings menu callbacks provided by `hayt-hle`.
pub fn register_settings_hooks(hooks: SettingsHooks) {
    let _ = SETTINGS_HOOKS.set(hooks);
}

pub(crate) fn settings_input(held: u32) -> bool {
    SETTINGS_HOOKS.get().is_some_and(|h| (h.input)(held))
}

pub(crate) fn settings_raw_keys(down: &[u8]) {
    if let Some(h) = SETTINGS_HOOKS.get() {
        (h.raw_keys)(down);
    }
}

pub(crate) fn settings_toggle_first_person() {
    if let Some(h) = SETTINGS_HOOKS.get() {
        (h.toggle_first_person)();
    }
}

pub(crate) fn settings_toggle_display_mode() {
    if let Some(h) = SETTINGS_HOOKS.get() {
        (h.toggle_display_mode)();
    }
}

pub(crate) fn settings_step(key: &str, by: isize) -> bool {
    SETTINGS_HOOKS.get().is_some_and(|h| (h.step)(key, by))
}
