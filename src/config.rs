//! Configuration, controller combo parsing/presets, and TOML settings handling
//! for Free Camera (`viper_free_camera`).

#[cfg(test)]
use alloc::format;
use alloc::string::{String, ToString};
use viper::{Chord, Key};
use viper_rt::pad;

/// Default keyboard hotkey for toggling Free Camera (`[keys] toggle`).
pub const DEFAULT_TOGGLE_KEY_LABEL: &str = "F9";

/// Returns the default `Chord` for the `"toggle"` action (`F9`).
pub fn default_toggle_chord() -> Chord {
    Chord::new(Key::F9)
}

/// Default controller toggle combo (`L1 + R3` on DualSense / `LB + R3` on Xbox).
pub const DEFAULT_PAD_COMBO_STR: &str = "LB+R3";
pub const DEFAULT_PAD_COMBO_MASK: u16 = pad::BTN_LB | pad::BTN_RIGHT_THUMB;

/// Field-of-view bounds (degrees).
pub const MIN_FOV: f32 = 15.0;
pub const MAX_FOV: f32 = 115.0;
pub const DEFAULT_FOV: f32 = 50.0;

/// Speed, sensitivity, smoothing, and deadzone bounds.
pub const MIN_MOVE_SPEED: f32 = 1.0;
pub const MAX_MOVE_SPEED: f32 = 50.0;
pub const MIN_SLOW_MULT: f32 = 0.05;
pub const MAX_SLOW_MULT: f32 = 0.80;
pub const MIN_FAST_MULT: f32 = 1.5;
pub const MAX_FAST_MULT: f32 = 10.0;
pub const MIN_SENS: f32 = 0.2;
pub const MAX_SENS: f32 = 3.0;
pub const MIN_SMOOTHING: f32 = 0.0;
pub const MAX_SMOOTHING: f32 = 0.90;
pub const MIN_DEADZONE: f32 = 0.05;
pub const MAX_DEADZONE: f32 = 0.35;

/// `[mod]` setting keys shared between `mods/viper_free_camera.toml`, the Launcher UI, and `g.settings()`.
pub const SETTING_PAD_COMBO: &str = "pad_combo";
pub const SETTING_MOVE_SPEED: &str = "move_speed";
pub const SETTING_SLOW_MULT: &str = "slow_mult";
pub const SETTING_FAST_MULT: &str = "fast_mult";
pub const SETTING_LOOK_SENS: &str = "look_sens";
pub const SETTING_MOUSE_SENS: &str = "mouse_sens";
pub const SETTING_SMOOTHING: &str = "smoothing";
pub const SETTING_DEADZONE: &str = "deadzone";
pub const SETTING_DEFAULT_FOV: &str = "default_fov";
pub const SETTING_INVERT_Y: &str = "invert_y";
pub const SETTING_MOUSE_LOOK: &str = "mouse_look";
pub const SETTING_FREEZE_PLAYER: &str = "freeze_player";
pub const SETTING_FOLLOW_PLAYER: &str = "follow_player";
pub const SETTING_HIDE_HUD: &str = "hide_hud";
pub const SETTING_HUD_TOASTS: &str = "hud_toasts";
pub const SETTING_TELEPORT_EXIT: &str = "teleport_exit";

/// Curated controller toggle combo presets shared by the in-game Mod Menu and Launcher UI.
pub const PAD_COMBO_CHOICES: &[(&str, &str)] = &[
    ("L1 + R3 / LB + R3 (Default)", "LB+R3"),
    ("L1 + D-Pad Up / LB + Up", "LB+Up"),
    ("L1 + R1 + R3 / LB + RB + R3", "LB+RB+R3"),
    ("R1 + D-Pad Down / RB + Down", "RB+Down"),
    ("L3 + R3", "L3+R3"),
    ("Disabled (Keyboard Only)", "None"),
];

/// Compact `Copy` flight parameters published lock-free to the 60-240 Hz render hook.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightParams {
    pub move_speed: f32,
    pub slow_mult: f32,
    pub fast_mult: f32,
    pub look_sens: f32,
    pub mouse_sens: f32,
    pub smoothing: f32,
    pub deadzone: f32,
    pub default_fov: f32,
    pub invert_y: bool,
    pub mouse_look: bool,
    pub follow_player: bool,
    pub pad_combo_mask: u16,
}

impl Default for FlightParams {
    fn default() -> Self {
        Self {
            move_speed: 8.0,
            slow_mult: 0.25,
            fast_mult: 3.5,
            look_sens: 1.0,
            mouse_sens: 1.0,
            smoothing: 0.35,
            deadzone: 0.15,
            default_fov: DEFAULT_FOV,
            invert_y: false,
            mouse_look: true,
            follow_player: false,
            pad_combo_mask: DEFAULT_PAD_COMBO_MASK,
        }
    }
}

/// Complete persistent configuration for Free Camera.
#[derive(Clone, Debug, PartialEq)]
pub struct ModConfig {
    pub pad_combo_str: String,
    pub pad_combo_mask: u16,
    pub move_speed: f32,
    pub slow_mult: f32,
    pub fast_mult: f32,
    pub look_sens: f32,
    pub mouse_sens: f32,
    pub smoothing: f32,
    pub deadzone: f32,
    pub default_fov: f32,
    pub invert_y: bool,
    pub mouse_look: bool,
    pub freeze_player: bool,
    pub follow_player: bool,
    pub hide_hud: bool,
    pub hud_toasts: bool,
    /// Leave Free Camera after "Teleport Player to Camera" moved the player.
    pub teleport_exit: bool,
}

impl Default for ModConfig {
    fn default() -> Self {
        Self {
            pad_combo_str: DEFAULT_PAD_COMBO_STR.to_string(),
            pad_combo_mask: DEFAULT_PAD_COMBO_MASK,
            move_speed: 8.0,
            slow_mult: 0.25,
            fast_mult: 3.5,
            look_sens: 1.0,
            mouse_sens: 1.0,
            smoothing: 0.35,
            deadzone: 0.15,
            default_fov: DEFAULT_FOV,
            invert_y: false,
            mouse_look: true,
            freeze_player: true,
            follow_player: false,
            hide_hud: false,
            hud_toasts: true,
            teleport_exit: true,
        }
    }
}

impl ModConfig {
    /// Extracts the `Copy` flight parameters consumed by the camera integrator and render hook.
    pub fn flight_params(&self) -> FlightParams {
        FlightParams {
            move_speed: self.move_speed.clamp(MIN_MOVE_SPEED, MAX_MOVE_SPEED),
            slow_mult: self.slow_mult.clamp(MIN_SLOW_MULT, MAX_SLOW_MULT),
            fast_mult: self.fast_mult.clamp(MIN_FAST_MULT, MAX_FAST_MULT),
            look_sens: self.look_sens.clamp(MIN_SENS, MAX_SENS),
            mouse_sens: self.mouse_sens.clamp(MIN_SENS, MAX_SENS),
            smoothing: self.smoothing.clamp(MIN_SMOOTHING, MAX_SMOOTHING),
            deadzone: self.deadzone.clamp(MIN_DEADZONE, MAX_DEADZONE),
            default_fov: self.default_fov.clamp(MIN_FOV, MAX_FOV),
            invert_y: self.invert_y,
            mouse_look: self.mouse_look,
            follow_player: self.follow_player,
            pad_combo_mask: self.pad_combo_mask,
        }
    }

    /// Applies settings from any key -> string value lookup (such as `m.setting(k)`).
    pub fn apply_lookup<'a>(&mut self, mut get: impl FnMut(&str) -> Option<&'a str>) {
        if let Some(raw) = get(SETTING_PAD_COMBO) {
            self.set_pad_combo_str(raw);
        }
        if let Some(v) = get(SETTING_MOVE_SPEED).and_then(parse_f32) {
            self.move_speed = v.clamp(MIN_MOVE_SPEED, MAX_MOVE_SPEED);
        }
        if let Some(v) = get(SETTING_SLOW_MULT).and_then(parse_f32) {
            self.slow_mult = v.clamp(MIN_SLOW_MULT, MAX_SLOW_MULT);
        }
        if let Some(v) = get(SETTING_FAST_MULT).and_then(parse_f32) {
            self.fast_mult = v.clamp(MIN_FAST_MULT, MAX_FAST_MULT);
        }
        if let Some(v) = get(SETTING_LOOK_SENS).and_then(parse_f32) {
            self.look_sens = v.clamp(MIN_SENS, MAX_SENS);
        }
        if let Some(v) = get(SETTING_MOUSE_SENS).and_then(parse_f32) {
            self.mouse_sens = v.clamp(MIN_SENS, MAX_SENS);
        }
        if let Some(v) = get(SETTING_SMOOTHING).and_then(parse_f32) {
            self.smoothing = v.clamp(MIN_SMOOTHING, MAX_SMOOTHING);
        }
        if let Some(v) = get(SETTING_DEADZONE).and_then(parse_f32) {
            self.deadzone = v.clamp(MIN_DEADZONE, MAX_DEADZONE);
        }
        if let Some(v) = get(SETTING_DEFAULT_FOV).and_then(parse_f32) {
            self.default_fov = v.clamp(MIN_FOV, MAX_FOV);
        }
        if let Some(v) = get(SETTING_INVERT_Y).and_then(parse_bool) {
            self.invert_y = v;
        }
        if let Some(v) = get(SETTING_MOUSE_LOOK).and_then(parse_bool) {
            self.mouse_look = v;
        }
        if let Some(v) = get(SETTING_FREEZE_PLAYER).and_then(parse_bool) {
            self.freeze_player = v;
        }
        if let Some(v) = get(SETTING_FOLLOW_PLAYER).and_then(parse_bool) {
            self.follow_player = v;
        }
        if let Some(v) = get(SETTING_HIDE_HUD).and_then(parse_bool) {
            self.hide_hud = v;
        }
        if let Some(v) = get(SETTING_HUD_TOASTS).and_then(parse_bool) {
            self.hud_toasts = v;
        }
        if let Some(v) = get(SETTING_TELEPORT_EXIT).and_then(parse_bool) {
            self.teleport_exit = v;
        }
    }

    /// Updates `pad_combo_str` and `pad_combo_mask` from user or TOML text.
    pub fn set_pad_combo_str(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("none")
            || trimmed.eq_ignore_ascii_case("off")
            || trimmed.eq_ignore_ascii_case("disabled")
        {
            self.pad_combo_str = "None".to_string();
            self.pad_combo_mask = 0;
            return;
        }
        let mask = parse_pad_combo(trimmed);
        if mask != 0 {
            self.pad_combo_str = trimmed.to_string();
            self.pad_combo_mask = mask;
        } else {
            self.pad_combo_str = "None".to_string();
            self.pad_combo_mask = 0;
        }
    }

    /// Returns the matching preset index in [`PAD_COMBO_CHOICES`], or `0` if custom.
    pub fn pad_combo_choice_index(&self) -> usize {
        PAD_COMBO_CHOICES
            .iter()
            .position(|&(_, raw)| parse_pad_combo(raw) == self.pad_combo_mask)
            .unwrap_or(0)
    }

    /// Human-readable label for the active controller toggle combo.
    pub fn pad_combo_display(&self) -> &str {
        PAD_COMBO_CHOICES
            .iter()
            .find(|&&(_, raw)| parse_pad_combo(raw) == self.pad_combo_mask)
            .map(|&(label, _)| label)
            .unwrap_or(self.pad_combo_str.as_str())
    }

    /// Serializes `[mod]` settings to clean TOML text (used for round-trip tests).
    #[cfg(test)]
    pub fn to_toml_mod_section(&self) -> String {
        format!(
            "[mod]\n\
             {SETTING_PAD_COMBO} = \"{}\"\n\
             {SETTING_MOVE_SPEED} = {:.2}\n\
             {SETTING_SLOW_MULT} = {:.2}\n\
             {SETTING_FAST_MULT} = {:.2}\n\
             {SETTING_LOOK_SENS} = {:.2}\n\
             {SETTING_MOUSE_SENS} = {:.2}\n\
             {SETTING_SMOOTHING} = {:.2}\n\
             {SETTING_DEADZONE} = {:.2}\n\
             {SETTING_DEFAULT_FOV} = {:.1}\n\
             {SETTING_INVERT_Y} = {}\n\
             {SETTING_MOUSE_LOOK} = {}\n\
             {SETTING_FREEZE_PLAYER} = {}\n\
             {SETTING_FOLLOW_PLAYER} = {}\n\
             {SETTING_HIDE_HUD} = {}\n\
             {SETTING_HUD_TOASTS} = {}\n\
             {SETTING_TELEPORT_EXIT} = {}\n",
            self.pad_combo_str,
            self.move_speed,
            self.slow_mult,
            self.fast_mult,
            self.look_sens,
            self.mouse_sens,
            self.smoothing,
            self.deadzone,
            self.default_fov,
            self.invert_y,
            self.mouse_look,
            self.freeze_player,
            self.follow_player,
            self.hide_hud,
            self.hud_toasts,
            self.teleport_exit,
        )
    }

    /// Applies key/value pairs from a TOML document's `[mod]` section.
    #[cfg(test)]
    pub fn apply_toml(&mut self, toml: &str) {
        let mut in_mod = false;
        for raw_line in toml.lines() {
            let line = strip_toml_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                let sec = line[1..line.len() - 1].trim();
                in_mod = sec.eq_ignore_ascii_case("mod");
                continue;
            }
            if !in_mod {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = unquote_toml(v.trim());
            self.apply_lookup(|want| if want == key { Some(val) } else { None });
        }
    }
}

#[cfg(test)]
fn strip_toml_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (idx, b) in line.bytes().enumerate() {
        match b {
            b'"' => in_quotes = !in_quotes,
            b'#' if !in_quotes => return &line[..idx],
            _ => {}
        }
    }
    line
}

#[cfg(test)]
fn unquote_toml(val: &str) -> &str {
    let v = val.trim();
    if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) {
        &v[1..v.len() - 1]
    } else {
        v
    }
}

pub fn parse_bool(raw: &str) -> Option<bool> {
    let s = raw.trim();
    if s.eq_ignore_ascii_case("true")
        || s == "1"
        || s.eq_ignore_ascii_case("yes")
        || s.eq_ignore_ascii_case("on")
    {
        Some(true)
    } else if s.eq_ignore_ascii_case("false")
        || s == "0"
        || s.eq_ignore_ascii_case("no")
        || s.eq_ignore_ascii_case("off")
    {
        Some(false)
    } else {
        None
    }
}

pub fn parse_f32(raw: &str) -> Option<f32> {
    let v: f32 = raw.trim().parse().ok()?;
    v.is_finite().then_some(v)
}

fn token_eq(a: &str, b: &str) -> bool {
    let mut ia = a.chars().filter(|c| !matches!(c, ' ' | '-' | '_'));
    let mut ib = b.chars();
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return true,
            (Some(ca), Some(cb)) if ca.eq_ignore_ascii_case(&cb) => {}
            _ => return false,
        }
    }
}

/// Parses a controller button combo (2+ distinct buttons joined by `+`), accepting both Xbox and
/// PlayStation names (e.g. `"LB+R3"`, `"L1 + R3"`, `"L1+R1+R3"`, `"RB+Down"`, `"L3+R3"`, `"None"`).
/// Returns `0` when disabled, invalid, or fewer than 2 distinct buttons are given.
pub fn parse_pad_combo(raw: &str) -> u16 {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("off")
        || trimmed.eq_ignore_ascii_case("disabled")
    {
        return 0;
    }

    let mut mask = 0u16;
    let mut count = 0u32;
    for part in trimmed.split('+') {
        let tok = part.trim();
        let bit = if token_eq(tok, "lb") || token_eq(tok, "l1") {
            pad::BTN_LB
        } else if token_eq(tok, "rb") || token_eq(tok, "r1") {
            pad::BTN_RB
        } else if token_eq(tok, "l3") || token_eq(tok, "ls") || token_eq(tok, "leftthumb") || token_eq(tok, "leftstick") {
            pad::BTN_LEFT_THUMB
        } else if token_eq(tok, "r3") || token_eq(tok, "rs") || token_eq(tok, "rightthumb") || token_eq(tok, "rightstick") {
            pad::BTN_RIGHT_THUMB
        } else if token_eq(tok, "up") || token_eq(tok, "dpadup") || token_eq(tok, "dup") {
            pad::BTN_DPAD_UP
        } else if token_eq(tok, "down") || token_eq(tok, "dpaddown") || token_eq(tok, "ddown") {
            pad::BTN_DPAD_DOWN
        } else if token_eq(tok, "left") || token_eq(tok, "dpadleft") || token_eq(tok, "dleft") {
            pad::BTN_DPAD_LEFT
        } else if token_eq(tok, "right") || token_eq(tok, "dpadright") || token_eq(tok, "dright") {
            pad::BTN_DPAD_RIGHT
        } else if token_eq(tok, "a") || token_eq(tok, "cross") {
            pad::BTN_A
        } else if token_eq(tok, "b") || token_eq(tok, "circle") {
            pad::BTN_B
        } else if token_eq(tok, "x") || token_eq(tok, "square") {
            pad::BTN_X
        } else if token_eq(tok, "y") || token_eq(tok, "triangle") {
            pad::BTN_Y
        } else if token_eq(tok, "back") || token_eq(tok, "view") || token_eq(tok, "select") || token_eq(tok, "share") || token_eq(tok, "create") {
            pad::BTN_BACK
        } else if token_eq(tok, "start") || token_eq(tok, "menu") || token_eq(tok, "options") {
            pad::BTN_START
        } else {
            return 0;
        };
        if (mask & bit) != 0 {
            return 0; // reject duplicate buttons in combo
        }
        mask |= bit;
        count += 1;
    }

    if count < 2 {
        0
    } else {
        mask
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_safe_and_consistent() {
        let cfg = ModConfig::default();
        assert_eq!(default_toggle_chord(), Chord::new(Key::F9));
        assert_eq!(cfg.pad_combo_str, "LB+R3");
        assert_eq!(cfg.pad_combo_mask, pad::BTN_LB | pad::BTN_RIGHT_THUMB);
        assert!(cfg.freeze_player);
        assert!(cfg.mouse_look);
        assert!(!cfg.follow_player);
        assert!(!cfg.hide_hud);
        assert!(cfg.hud_toasts);
        assert!(cfg.teleport_exit);
        assert!(!cfg.invert_y);
        assert!((cfg.move_speed - 8.0).abs() < 1e-6);
        assert!((cfg.slow_mult - 0.25).abs() < 1e-6);
        assert!((cfg.fast_mult - 3.5).abs() < 1e-6);
        assert!((cfg.default_fov - 50.0).abs() < 1e-6);
    }

    #[test]
    fn pad_combo_parsing_accepts_dualsense_and_xbox_aliases() {
        assert_eq!(parse_pad_combo("LB+R3"), pad::BTN_LB | pad::BTN_RIGHT_THUMB);
        assert_eq!(parse_pad_combo("L1 + R3"), pad::BTN_LB | pad::BTN_RIGHT_THUMB);
        assert_eq!(parse_pad_combo("L1 + D-Pad Up"), pad::BTN_LB | pad::BTN_DPAD_UP);
        assert_eq!(parse_pad_combo("LB+RB+R3"), pad::BTN_LB | pad::BTN_RB | pad::BTN_RIGHT_THUMB);
        assert_eq!(parse_pad_combo("L1 + R1 + RS"), pad::BTN_LB | pad::BTN_RB | pad::BTN_RIGHT_THUMB);
        assert_eq!(parse_pad_combo("R1+dpad_down"), pad::BTN_RB | pad::BTN_DPAD_DOWN);
        assert_eq!(parse_pad_combo("L3+R3"), pad::BTN_LEFT_THUMB | pad::BTN_RIGHT_THUMB);
        assert_eq!(parse_pad_combo("Share+Triangle"), pad::BTN_BACK | pad::BTN_Y);

        // Disabled & rejected cases
        assert_eq!(parse_pad_combo("None"), 0);
        assert_eq!(parse_pad_combo("Disabled"), 0);
        assert_eq!(parse_pad_combo(""), 0);
        assert_eq!(parse_pad_combo("R3"), 0, "single button alone must be refused");
        assert_eq!(parse_pad_combo("L1+LB"), 0, "duplicate button aliases must be refused");
        assert_eq!(parse_pad_combo("L2+R3"), 0, "triggers are not digital combo buttons");
        assert_eq!(parse_pad_combo("LB+Bogus"), 0);
    }

    #[test]
    fn toml_serialization_and_parsing_round_trip() {
        let mut orig = ModConfig::default();
        orig.set_pad_combo_str("LB+RB+R3");
        orig.move_speed = 14.5;
        orig.slow_mult = 0.15;
        orig.fast_mult = 5.0;
        orig.look_sens = 1.6;
        orig.mouse_sens = 0.85;
        orig.smoothing = 0.55;
        orig.deadzone = 0.22;
        orig.default_fov = 62.5;
        orig.invert_y = true;
        orig.mouse_look = false;
        orig.freeze_player = false;
        orig.follow_player = true;
        orig.hide_hud = true;
        orig.hud_toasts = false;
        orig.teleport_exit = false;

        let text = format!("[keys]\ntoggle = \"F10\"\n\n{}", orig.to_toml_mod_section());
        let mut parsed = ModConfig::default();
        parsed.apply_toml(&text);

        assert_eq!(parsed.pad_combo_mask, orig.pad_combo_mask);
        assert!((parsed.move_speed - orig.move_speed).abs() < 1e-2);
        assert!((parsed.slow_mult - orig.slow_mult).abs() < 1e-2);
        assert!((parsed.fast_mult - orig.fast_mult).abs() < 1e-2);
        assert!((parsed.look_sens - orig.look_sens).abs() < 1e-2);
        assert!((parsed.mouse_sens - orig.mouse_sens).abs() < 1e-2);
        assert!((parsed.smoothing - orig.smoothing).abs() < 1e-2);
        assert!((parsed.deadzone - orig.deadzone).abs() < 1e-2);
        assert!((parsed.default_fov - orig.default_fov).abs() < 1e-1);
        assert_eq!(parsed.invert_y, orig.invert_y);
        assert_eq!(parsed.mouse_look, orig.mouse_look);
        assert_eq!(parsed.freeze_player, orig.freeze_player);
        assert_eq!(parsed.follow_player, orig.follow_player);
        assert_eq!(parsed.hide_hud, orig.hide_hud);
        assert_eq!(parsed.hud_toasts, orig.hud_toasts);
        assert_eq!(parsed.teleport_exit, orig.teleport_exit);
    }

    #[test]
    fn out_of_range_values_clamp_safely() {
        let mut cfg = ModConfig::default();
        cfg.apply_toml(
            "[mod]\n\
             move_speed = 999.0\n\
             slow_mult = -5.0\n\
             fast_mult = 0.1\n\
             look_sens = NaN\n\
             smoothing = 5.0\n\
             deadzone = 0.99\n\
             default_fov = 250.0\n",
        );
        assert_eq!(cfg.move_speed, MAX_MOVE_SPEED);
        assert_eq!(cfg.slow_mult, MIN_SLOW_MULT);
        assert_eq!(cfg.fast_mult, MIN_FAST_MULT);
        assert_eq!(cfg.look_sens, 1.0); // NaN ignored
        assert_eq!(cfg.smoothing, MAX_SMOOTHING);
        assert_eq!(cfg.deadzone, MAX_DEADZONE);
        assert_eq!(cfg.default_fov, MAX_FOV);
    }
}
