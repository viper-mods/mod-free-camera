//! Pure `no_std` Free Camera flight math, exponential damping, stick response curves,
//! Follow-Player offset tracking, controller combo edge detection, and lifecycle state machine.

use core::f32::consts::FRAC_PI_2;
use viper_rt::math::{basis_of, wrap_angle, Rotation, Vec3};

use crate::config::{FlightParams, DEFAULT_FOV, MAX_FOV, MIN_FOV};

/// Pitch limit (`±88°` in radians) to prevent gimbal lock while allowing near-vertical shots.
pub const MAX_PITCH: f32 = 88.0 * (core::f32::consts::PI / 180.0);
/// Base controller stick look speed (radians/sec at `look_sens = 1.0`).
pub const BASE_STICK_LOOK_RAD_PER_SEC: f32 = 2.25;
/// Base raw mouse sensitivity (radians per raw pixel at `mouse_sens = 1.0`).
pub const BASE_MOUSE_RAD_PER_PX: f32 = 0.0024;
/// Roll speed (radians/sec) while holding D-Pad Left/Right or `,` / `.`.
pub const ROLL_RAD_PER_SEC: f32 = 1.35;
/// Smooth FOV zoom speed (degrees/sec) while using D-Pad Up + Right Stick Y or `+` / `-`.
pub const FOV_DEG_PER_SEC: f32 = 42.0;
/// FOV change per mouse wheel detent (degrees).
pub const FOV_DEG_PER_WHEEL: f32 = 3.0;
/// Trigger deadzone (`L2`/`R2`, `LT`/`RT`).
pub const TRIGGER_DEADZONE: f32 = 0.06;
/// Debounce window (ms) between controller toggle combo releases and re-triggers.
pub const COMBO_DEBOUNCE_MS: u64 = 220;

/// Fast `no_std` exponential decay `exp(-x)` for `x >= 0` (accurate to `< 1e-5` across `[0, 12]`).
#[inline]
pub fn exp_neg(x: f32) -> f32 {
    if !x.is_finite() || x <= 0.0 {
        return 1.0;
    }
    if x >= 12.0 {
        return 0.0;
    }
    let t = x * 0.0625;
    let t2 = t * t;
    let e = 1.0 - t + 0.5 * t2 - (1.0 / 6.0) * t2 * t + (1.0 / 24.0) * t2 * t2
        - (1.0 / 120.0) * t2 * t2 * t;
    let e2 = e * e;
    let e4 = e2 * e2;
    let e8 = e4 * e4;
    (e8 * e8).clamp(0.0, 1.0)
}

/// Frame-rate-independent exponential smoothing factor `alpha = 1 - exp(-k * dt)`.
#[inline]
pub fn exp_alpha(k: f32, dt: f32) -> f32 {
    (1.0 - exp_neg(k * dt.clamp(0.0005, 0.05))).clamp(0.0, 1.0)
}

/// Maps `smoothing` in `[0.0, 0.90]` to a damping rate `k` (1/sec), or `None` for instant response.
#[inline]
pub fn smoothing_rate(smoothing: f32) -> Option<f32> {
    if !smoothing.is_finite() || smoothing <= 0.01 {
        return None;
    }
    let s = smoothing.clamp(0.01, 0.90);
    // Ranges smoothly from ~31.3/s (crisp) -> ~14.3/s (default 0.35) -> ~4.0/s (cinematic 0.90).
    Some(32.0 * exp_neg(2.3 * s))
}

#[inline]
pub fn finite_unit(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
}

#[inline]
pub fn finite_trigger(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

/// Applies a symmetric deadzone and smoothly rescales the active range to `0.0..=1.0`.
#[inline]
pub fn apply_deadzone(v: f32, deadzone: f32) -> f32 {
    let v = finite_unit(v);
    let dz = deadzone.clamp(0.0, 0.9);
    let a = v.abs();
    if a <= dz {
        0.0
    } else {
        ((a - dz) / (1.0 - dz)).copysign(v)
    }
}

/// Applies a trigger deadzone and smoothly rescales the active range to `0.0..=1.0`.
#[inline]
pub fn apply_trigger_deadzone(v: f32, deadzone: f32) -> f32 {
    let v = finite_trigger(v);
    let dz = deadzone.clamp(0.0, 0.9);
    if v <= dz {
        0.0
    } else {
        (v - dz) / (1.0 - dz)
    }
}

/// Smooth cubic response curve for analog sticks (preserves `0.0` and `±1.0` while softening micro-aim).
#[inline]
pub fn cubic_stick(v: f32) -> f32 {
    let c = finite_unit(v);
    0.35 * c + 0.65 * c * c * c
}

/// Complete camera pose in GTA VI world coordinates (x East, y North, z Up; angles in radians).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FreeCamPose {
    pub position: Vec3,
    pub rotation: Rotation,
    pub fov: f32,
}

impl Default for FreeCamPose {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            rotation: Rotation::default(),
            fov: DEFAULT_FOV,
        }
    }
}

impl FreeCamPose {
    pub fn is_finite(self) -> bool {
        self.position.is_finite()
            && self.rotation.pitch.is_finite()
            && self.rotation.roll.is_finite()
            && self.rotation.yaw.is_finite()
            && self.fov.is_finite()
    }

    /// Returns the orthonormal `[right, forward, up]` basis rows matching `CV_FINAL` (`0x0A02_CF40`).
    #[inline]
    pub fn basis(self) -> [Vec3; 3] {
        basis_of(self.rotation)
    }
}

/// Combined per-frame input sampled from DualSense, Xbox, Keyboard, and Raw Mouse.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FreeCamInput {
    /// Strafe right (`+1`) / left (`-1`).
    pub move_right: f32,
    /// Move forward (`+1`) / back (`-1`).
    pub move_forward: f32,
    /// Fly world up (`+1`) / down (`-1`).
    pub move_up: f32,
    /// Look right (`+1`) / left (`-1`) from Right Stick X.
    pub look_yaw_rate: f32,
    /// Look up (`+1`) / down (`-1`) from Right Stick Y (before `invert_y`).
    pub look_pitch_rate: f32,
    /// Raw mouse horizontal delta in pixels (`+` right).
    pub mouse_dx: f32,
    /// Raw mouse vertical delta in pixels (`+` down in Win32).
    pub mouse_dy: f32,
    /// Camera roll right/clockwise (`+1`) / left/CCW (`-1`).
    pub roll_rate: f32,
    /// Continuous FOV zoom rate (`+1` wider/out, `-1` narrower/in).
    pub fov_rate: f32,
    /// Discrete mouse wheel detents (`+` scroll up = zoom in / narrower FOV).
    pub fov_wheel_steps: i32,
    /// Hold `L1` / `LB` / `Alt` for precision slow flight.
    pub slow_held: bool,
    /// Hold `R1` / `RB` / `Shift` for turbo fast flight.
    pub fast_held: bool,
    /// Rising edge of `D-Pad Down` / `R` to reset Roll & FOV.
    pub reset_edge: bool,
}

/// Core 60-240 Hz Free Camera integrator with frame-rate-independent exponential damping
/// and zero-jump Follow-Player offset tracking.
#[derive(Clone, Copy, Debug)]
pub struct FreeCamEngine {
    seeded: bool,
    target_pos: Vec3,
    target_yaw: f32,
    target_pitch: f32,
    target_roll: f32,
    target_fov: f32,

    cur_pos: Vec3,
    cur_yaw: f32,
    cur_pitch: f32,
    cur_roll: f32,
    cur_fov: f32,

    follow_active: bool,
    follow_offset: Vec3,
    last_anchor: Option<Vec3>,
}

impl Default for FreeCamEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl FreeCamEngine {
    pub const fn new() -> Self {
        Self {
            seeded: false,
            target_pos: Vec3::ZERO,
            target_yaw: 0.0,
            target_pitch: 0.0,
            target_roll: 0.0,
            target_fov: DEFAULT_FOV,
            cur_pos: Vec3::ZERO,
            cur_yaw: 0.0,
            cur_pitch: 0.0,
            cur_roll: 0.0,
            cur_fov: DEFAULT_FOV,
            follow_active: false,
            follow_offset: Vec3::ZERO,
            last_anchor: None,
        }
    }

    pub fn is_seeded(&self) -> bool {
        self.seeded
    }

    pub fn clear(&mut self) {
        self.seeded = false;
        self.follow_active = false;
        self.last_anchor = None;
    }

    /// Initializes the engine cleanly from the live game camera view (zero initial pop/jump).
    pub fn seed(&mut self, pose: FreeCamPose, anchor: Option<Vec3>, follow_player: bool) {
        let pos = if pose.position.is_finite() { pose.position } else { Vec3::ZERO };
        let yaw = if pose.rotation.yaw.is_finite() { wrap_angle(pose.rotation.yaw) } else { 0.0 };
        let pitch = if pose.rotation.pitch.is_finite() {
            pose.rotation.pitch.clamp(-MAX_PITCH, MAX_PITCH)
        } else {
            0.0
        };
        let roll = if pose.rotation.roll.is_finite() { wrap_angle(pose.rotation.roll) } else { 0.0 };
        let fov = if pose.fov.is_finite() { pose.fov.clamp(MIN_FOV, MAX_FOV) } else { DEFAULT_FOV };

        self.seeded = true;
        self.target_pos = pos;
        self.target_yaw = yaw;
        self.target_pitch = pitch;
        self.target_roll = roll;
        self.target_fov = fov;

        self.cur_pos = pos;
        self.cur_yaw = yaw;
        self.cur_pitch = pitch;
        self.cur_roll = roll;
        self.cur_fov = fov;

        self.last_anchor = anchor.filter(|a| a.is_finite());
        self.follow_active = follow_player && self.last_anchor.is_some();
        self.follow_offset = match self.last_anchor {
            Some(a) => pos - a,
            None => Vec3::ZERO,
        };
    }

    /// Resets target roll to `0` and target FOV to `default_fov`.
    pub fn reset_roll_and_fov(&mut self, default_fov: f32) {
        self.target_roll = 0.0;
        self.target_fov = if default_fov.is_finite() {
            default_fov.clamp(MIN_FOV, MAX_FOV)
        } else {
            DEFAULT_FOV
        };
    }

    /// Returns the current smoothed pose.
    pub fn pose(&self) -> FreeCamPose {
        FreeCamPose {
            position: self.cur_pos,
            rotation: Rotation {
                pitch: self.cur_pitch,
                roll: self.cur_roll,
                yaw: self.cur_yaw,
            },
            fov: self.cur_fov,
        }
    }

    /// Advances the camera by `dt` seconds using `input`, `params`, and optional player `anchor`.
    pub fn step(
        &mut self,
        input: FreeCamInput,
        params: &FlightParams,
        anchor: Option<Vec3>,
        dt: f32,
    ) -> FreeCamPose {
        let dt = dt.clamp(0.0005, 0.05);
        let valid_anchor = anchor.filter(|a| a.is_finite());

        // Seamless Follow-Player mode transitions (zero camera position discontinuity!).
        let want_follow = params.follow_player && valid_anchor.is_some();
        if want_follow && !self.follow_active {
            if let Some(a) = valid_anchor {
                self.follow_offset = self.target_pos - a;
                self.last_anchor = Some(a);
                self.follow_active = true;
            }
        } else if !want_follow && self.follow_active {
            if let Some(a) = self.last_anchor.or(valid_anchor) {
                self.target_pos = a + self.follow_offset;
            }
            self.follow_active = false;
        }
        if let Some(a) = valid_anchor {
            self.last_anchor = Some(a);
        }

        // Reset roll & FOV on rising edge.
        if input.reset_edge {
            self.reset_roll_and_fov(params.default_fov);
        }

        // Look integration (GTA heading: +yaw = counter-clockwise/left, so looking right decreases yaw).
        let y_sign = if params.invert_y { -1.0 } else { 1.0 };
        let stick_rate = BASE_STICK_LOOK_RAD_PER_SEC * params.look_sens;
        let mouse_scale = if params.mouse_look {
            BASE_MOUSE_RAD_PER_PX * params.mouse_sens
        } else {
            0.0
        };
        let mdx = if input.mouse_dx.is_finite() { input.mouse_dx } else { 0.0 };
        let mdy = if input.mouse_dy.is_finite() { input.mouse_dy } else { 0.0 };

        let dyaw = -finite_unit(input.look_yaw_rate) * stick_rate * dt - mdx * mouse_scale;
        let dpitch = (finite_unit(input.look_pitch_rate) * stick_rate * dt - mdy * mouse_scale) * y_sign;

        self.target_yaw = wrap_angle(self.target_yaw + dyaw);
        self.target_pitch = (self.target_pitch + dpitch).clamp(-MAX_PITCH, MAX_PITCH);

        // Roll integration (`-PI..=PI`, wrapped cleanly; D-Pad Down / R snaps back to 0).
        let droll = finite_unit(input.roll_rate) * ROLL_RAD_PER_SEC * dt;
        if droll != 0.0 {
            self.target_roll = wrap_angle(self.target_roll + droll);
        }

        // Smooth FOV zoom (D-Pad Up + Right Stick Y, +/- keys, Mouse Wheel).
        let dfov = finite_unit(input.fov_rate) * FOV_DEG_PER_SEC * dt
            - (input.fov_wheel_steps as f32) * FOV_DEG_PER_WHEEL;
        if dfov != 0.0 {
            self.target_fov = (self.target_fov + dfov).clamp(MIN_FOV, MAX_FOV);
        }

        // Speed modifiers (Slow L1/Alt, Turbo R1/Shift; holding both cancels cleanly to 1.0x).
        let speed_mult = match (input.slow_held, input.fast_held) {
            (true, false) => params.slow_mult,
            (false, true) => params.fast_mult,
            _ => 1.0,
        };
        let speed = params.move_speed * speed_mult;

        // Fly along target camera basis (`right`, `fwd`) + World Up (`Vec3::UP`) for intuitive altitude.
        let target_rot = Rotation {
            pitch: self.target_pitch,
            roll: self.target_roll,
            yaw: self.target_yaw,
        };
        let [right, fwd, _up] = basis_of(target_rot);
        let delta_pos = right * (finite_unit(input.move_right) * speed * dt)
            + fwd * (finite_unit(input.move_forward) * speed * dt)
            + Vec3::UP * (finite_unit(input.move_up) * speed * dt);

        if self.follow_active {
            self.follow_offset = self.follow_offset + delta_pos;
            if let Some(a) = valid_anchor.or(self.last_anchor) {
                self.target_pos = a + self.follow_offset;
            }
        } else {
            self.target_pos = self.target_pos + delta_pos;
        }

        // Frame-rate-independent exponential smoothing toward target pose.
        match smoothing_rate(params.smoothing) {
            None => {
                self.cur_pos = self.target_pos;
                self.cur_yaw = self.target_yaw;
                self.cur_pitch = self.target_pitch;
                self.cur_roll = self.target_roll;
                self.cur_fov = self.target_fov;
            }
            Some(rate) => {
                let a = exp_alpha(rate, dt);
                self.cur_pos = self.cur_pos + (self.target_pos - self.cur_pos) * a;
                self.cur_yaw = wrap_angle(self.cur_yaw + wrap_angle(self.target_yaw - self.cur_yaw) * a);
                self.cur_pitch += (self.target_pitch - self.cur_pitch) * a;
                self.cur_roll = wrap_angle(self.cur_roll + wrap_angle(self.target_roll - self.cur_roll) * a);
                self.cur_fov += (self.target_fov - self.cur_fov) * a;
            }
        }

        // Guard against any non-finite drift.
        if !self.cur_pos.is_finite() {
            self.cur_pos = Vec3::ZERO;
            self.target_pos = Vec3::ZERO;
        }
        if !self.cur_pitch.is_finite() {
            self.cur_pitch = 0.0;
            self.target_pitch = 0.0;
        }
        if !self.cur_yaw.is_finite() {
            self.cur_yaw = 0.0;
            self.target_yaw = 0.0;
        }
        if !self.cur_roll.is_finite() {
            self.cur_roll = 0.0;
            self.target_roll = 0.0;
        }
        if !self.cur_fov.is_finite() {
            self.cur_fov = DEFAULT_FOV;
            self.target_fov = DEFAULT_FOV;
        }

        // Clamp final pitch to strict open interval < PI/2 just in case.
        self.cur_pitch = self.cur_pitch.clamp(-(FRAC_PI_2 - 0.01), FRAC_PI_2 - 0.01);
        self.cur_fov = self.cur_fov.clamp(MIN_FOV, MAX_FOV);

        self.pose()
    }
}

/// Rising-edge + release-debounce detector for DualSense/Xbox button combos.
#[derive(Clone, Copy, Debug, Default)]
pub struct ComboDetector {
    was_down: bool,
    last_trigger_ms: u64,
}

impl ComboDetector {
    pub const fn new() -> Self {
        Self {
            was_down: false,
            last_trigger_ms: 0,
        }
    }

    /// Returns `true` strictly once on a clean rising edge when all bits in `mask` are held.
    pub fn poll(&mut self, buttons: u16, mask: u16, now_ms: u64) -> bool {
        if mask == 0 {
            self.was_down = false;
            return false;
        }
        let down = (buttons & mask) == mask;
        let fired = down
            && !self.was_down
            && (self.last_trigger_ms == 0
                || now_ms.saturating_sub(self.last_trigger_ms) >= COMBO_DEBOUNCE_MS);
        if fired {
            self.last_trigger_ms = now_ms.max(1);
        }
        self.was_down = down;
        fired
    }
}

/// Detects whether GTA VI's pause menu is open by watching whether `GET_GAME_TIMER` advances.
#[derive(Clone, Copy, Debug, Default)]
pub struct PauseWatch {
    last_game_ms: u32,
    last_change_real_ms: u64,
    initialized: bool,
}

impl PauseWatch {
    const STALL_THRESHOLD_MS: u64 = 180;

    pub fn update(&mut self, game_ms: u32, real_ms: u64) -> bool {
        if !self.initialized {
            self.initialized = true;
            self.last_game_ms = game_ms;
            self.last_change_real_ms = real_ms;
            return false;
        }
        if game_ms != self.last_game_ms {
            self.last_game_ms = game_ms;
            self.last_change_real_ms = real_ms;
            return false;
        }
        real_ms.saturating_sub(self.last_change_real_ms) >= Self::STALL_THRESHOLD_MS
    }
}

/// High-level Free Camera lifecycle state machine (unit-tested independently of GTA VI runtime).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FreeCamMode {
    #[default]
    Off,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleAction {
    None,
    Activate,
    Deactivate,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LifecycleMachine {
    mode: FreeCamMode,
}

impl LifecycleMachine {
    pub const fn new() -> Self {
        Self { mode: FreeCamMode::Off }
    }

    pub const fn is_active(&self) -> bool {
        matches!(self.mode, FreeCamMode::Active)
    }

    /// Processes a user toggle request (ignored while paused or while a cutscene is playing).
    pub fn request_toggle(&mut self, game_paused: bool, menu_blocking: bool, cutscene: bool) -> LifecycleAction {
        if game_paused || menu_blocking {
            return LifecycleAction::None;
        }
        match self.mode {
            FreeCamMode::Off => {
                if cutscene {
                    return LifecycleAction::None;
                }
                self.mode = FreeCamMode::Active;
                LifecycleAction::Activate
            }
            FreeCamMode::Active => {
                self.mode = FreeCamMode::Off;
                LifecycleAction::Deactivate
            }
        }
    }

    /// Forces Free Camera off (e.g., on cutscene start, world unload, or mod hot reload).
    pub fn force_off(&mut self) -> LifecycleAction {
        if self.is_active() {
            self.mode = FreeCamMode::Off;
            LifecycleAction::Deactivate
        } else {
            LifecycleAction::None
        }
    }

    /// Explicit set from the in-game Mod Menu toggle row.
    pub fn set_active(&mut self, want: bool, cutscene: bool) -> LifecycleAction {
        match (self.mode, want) {
            (FreeCamMode::Off, true) if !cutscene => {
                self.mode = FreeCamMode::Active;
                LifecycleAction::Activate
            }
            (FreeCamMode::Active, false) => {
                self.mode = FreeCamMode::Off;
                LifecycleAction::Deactivate
            }
            _ => LifecycleAction::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::f32::consts::PI;

    #[test]
    fn deadzones_and_cubic_curve_are_clean_and_safe() {
        assert_eq!(apply_deadzone(0.0, 0.15), 0.0);
        assert_eq!(apply_deadzone(0.14, 0.15), 0.0);
        assert_eq!(apply_deadzone(-0.15, 0.15), 0.0);
        assert_eq!(apply_deadzone(f32::NAN, 0.15), 0.0);
        assert_eq!(apply_deadzone(f32::INFINITY, 0.15), 0.0);
        assert!((apply_deadzone(1.0, 0.15) - 1.0).abs() < 1e-6);
        assert!((apply_deadzone(-1.0, 0.15) + 1.0).abs() < 1e-6);
        let half = apply_deadzone(0.575, 0.15);
        assert!((half - 0.5).abs() < 1e-5, "expected 0.5, got {half}");

        assert_eq!(apply_trigger_deadzone(0.05, TRIGGER_DEADZONE), 0.0);
        assert_eq!(apply_trigger_deadzone(f32::NAN, TRIGGER_DEADZONE), 0.0);
        assert!((apply_trigger_deadzone(1.0, TRIGGER_DEADZONE) - 1.0).abs() < 1e-6);

        assert_eq!(cubic_stick(0.0), 0.0);
        assert!((cubic_stick(1.0) - 1.0).abs() < 1e-6);
        assert!((cubic_stick(-1.0) + 1.0).abs() < 1e-6);
        assert!(cubic_stick(0.5) < 0.30 && cubic_stick(0.5) > 0.20);
    }

    #[test]
    fn basis_vectors_stay_orthonormal_with_yaw_pitch_and_roll() {
        for &(yaw, pitch, roll) in &[
            (0.0, 0.0, 0.0),
            (1.2, 0.6, 0.4),
            (-2.7, -1.1, -0.8),
            (PI, MAX_PITCH, 1.5),
        ] {
            let pose = FreeCamPose {
                position: Vec3::new(10.0, 20.0, 5.0),
                rotation: Rotation { pitch, roll, yaw },
                fov: 50.0,
            };
            let [r, f, u] = pose.basis();
            assert!((r.length() - 1.0).abs() < 1e-5);
            assert!((f.length() - 1.0).abs() < 1e-5);
            assert!((u.length() - 1.0).abs() < 1e-5);
            assert!(r.dot(f).abs() < 1e-5);
            assert!(r.dot(u).abs() < 1e-5);
            assert!(f.dot(u).abs() < 1e-5);
            // Verify right x forward == up (matches CV_FINAL right-handed basis convention).
            let cross = Vec3::new(
                r.y * f.z - r.z * f.y,
                r.z * f.x - r.x * f.z,
                r.x * f.y - r.y * f.x,
            );
            assert!((cross - u).length() < 1e-5, "basis handedness mismatch");
        }
    }

    #[test]
    fn engine_flight_look_pitch_clamp_roll_fov_and_reset() {
        let mut eng = FreeCamEngine::new();
        let params = FlightParams { smoothing: 0.0, ..FlightParams::default() };
        eng.seed(
            FreeCamPose {
                position: Vec3::new(0.0, 0.0, 10.0),
                rotation: Rotation { pitch: 0.0, roll: 0.0, yaw: 0.0 },
                fov: 50.0,
            },
            None,
            false,
        );

        // Facing North (+Y), Right is East (+X), World Up is +Z.
        let p1 = eng.step(
            FreeCamInput {
                move_forward: 1.0,
                move_right: 0.5,
                move_up: 1.0,
                ..FreeCamInput::default()
            },
            &params,
            None,
            0.05,
        );
        assert!((p1.position.y - 0.4).abs() < 1e-4, "forward moved +Y: {:?}", p1.position);
        assert!((p1.position.x - 0.2).abs() < 1e-4, "right moved +X: {:?}", p1.position);
        assert!((p1.position.z - 10.4).abs() < 1e-4, "up moved +Z: {:?}", p1.position);

        // Looking right (positive look_yaw_rate / mouse_dx) must decrease GTA yaw (clockwise).
        let p2 = eng.step(
            FreeCamInput { look_yaw_rate: 1.0, ..FreeCamInput::default() },
            &params,
            None,
            0.05,
        );
        assert!(p2.rotation.yaw < 0.0, "right look must decrease yaw, got {}", p2.rotation.yaw);

        // Extreme upward pitch clamps cleanly to +MAX_PITCH (never flips past 90 deg).
        for _ in 0..80 {
            eng.step(
                FreeCamInput { look_pitch_rate: 1.0, ..FreeCamInput::default() },
                &params,
                None,
                0.05,
            );
        }
        assert!((eng.pose().rotation.pitch - MAX_PITCH).abs() < 1e-4);

        // Roll & FOV zoom work and clamp FOV cleanly, then reset snaps roll=0 & fov=default.
        for _ in 0..40 {
            eng.step(
                FreeCamInput { roll_rate: 1.0, fov_rate: -1.0, ..FreeCamInput::default() },
                &params,
                None,
                0.05,
            );
        }
        assert!(eng.pose().rotation.roll.abs() > 0.2);
        assert!((eng.pose().fov - MIN_FOV).abs() < 1e-4);

        let reset = eng.step(
            FreeCamInput { reset_edge: true, ..FreeCamInput::default() },
            &params,
            None,
            0.016,
        );
        assert!(reset.rotation.roll.abs() < 1e-5);
        assert!((reset.fov - params.default_fov).abs() < 1e-5);
    }

    #[test]
    fn invert_y_and_speed_modifiers_behave_accurately() {
        let mut eng = FreeCamEngine::new();
        let params = FlightParams {
            smoothing: 0.0,
            invert_y: true,
            move_speed: 10.0,
            slow_mult: 0.25,
            fast_mult: 4.0,
            ..FlightParams::default()
        };
        eng.seed(FreeCamPose::default(), None, false);

        // With invert_y = true, positive stick Y pitches DOWN (negative pitch).
        let p_inv = eng.step(
            FreeCamInput { look_pitch_rate: 1.0, ..FreeCamInput::default() },
            &params,
            None,
            0.05,
        );
        assert!(p_inv.rotation.pitch < 0.0);

        // Slow modifier (0.25x) vs Fast modifier (4.0x) on World Up (+Z).
        let z0 = eng.pose().position.z;
        let p_slow = eng.step(
            FreeCamInput { move_up: 1.0, slow_held: true, ..FreeCamInput::default() },
            &params,
            None,
            0.05,
        );
        assert!(((p_slow.position.z - z0) - 0.125).abs() < 1e-4);

        let z1 = p_slow.position.z;
        let p_fast = eng.step(
            FreeCamInput { move_up: 1.0, fast_held: true, ..FreeCamInput::default() },
            &params,
            None,
            0.05,
        );
        assert!(((p_fast.position.z - z1) - 2.0).abs() < 1e-4);
    }

    #[test]
    fn exponential_damping_is_framerate_independent_across_30_60_120_240hz() {
        let run = |steps: usize, total: f32| -> f32 {
            let dt = total / steps as f32;
            let k = smoothing_rate(0.35).unwrap();
            let a = exp_alpha(k, dt);
            let mut v = 0.0f32;
            for _ in 0..steps {
                v += (1.0 - v) * a;
            }
            v
        };
        let v30 = run(1, 1.0 / 30.0);
        let v60 = run(2, 1.0 / 30.0);
        let v120 = run(4, 1.0 / 30.0);
        let v240 = run(8, 1.0 / 30.0);
        assert!((v30 - v60).abs() < 1e-4);
        assert!((v60 - v120).abs() < 1e-4);
        assert!((v120 - v240).abs() < 1e-4);
    }

    #[test]
    fn follow_player_mode_tracks_anchor_without_jumping_on_toggle() {
        let mut eng = FreeCamEngine::new();
        let mut params = FlightParams { smoothing: 0.0, follow_player: false, ..FlightParams::default() };
        let player0 = Vec3::new(100.0, 200.0, 30.0);
        let cam0 = Vec3::new(100.0, 196.0, 31.5); // 4m behind, 1.5m above player
        eng.seed(FreeCamPose { position: cam0, ..FreeCamPose::default() }, Some(player0), false);

        // Enable Follow Player -> zero jump on first tick!
        params.follow_player = true;
        let p_on = eng.step(FreeCamInput::default(), &params, Some(player0), 0.016);
        assert!((p_on.position - cam0).length() < 1e-5);

        // Player walks +10m East, +5m North -> camera maintains exact (-0, -4, +1.5) offset!
        let player1 = Vec3::new(110.0, 205.0, 30.0);
        let p_moved = eng.step(FreeCamInput::default(), &params, Some(player1), 0.016);
        let expected = Vec3::new(110.0, 201.0, 31.5);
        assert!((p_moved.position - expected).length() < 1e-4);

        // Disable Follow Player -> stays cleanly at `expected` even if player walks away!
        params.follow_player = false;
        let player2 = Vec3::new(130.0, 205.0, 30.0);
        let p_off = eng.step(FreeCamInput::default(), &params, Some(player2), 0.016);
        assert!((p_off.position - expected).length() < 1e-4);
    }

    #[test]
    fn combo_detector_triggers_once_per_press_with_debounce() {
        use viper_rt::pad::{BTN_LB, BTN_RIGHT_THUMB};
        let mask = BTN_LB | BTN_RIGHT_THUMB;
        let mut det = ComboDetector::new();

        // Single button alone does not fire
        assert!(!det.poll(BTN_LB, mask, 100));
        // Both buttons down -> fires once!
        assert!(det.poll(mask, mask, 120));
        // Holding does NOT re-fire
        assert!(!det.poll(mask, mask, 140));
        assert!(!det.poll(mask, mask, 500));
        // Release and press after debounce window -> fires again
        assert!(!det.poll(0, mask, 520));
        assert!(det.poll(mask, mask, 550));

        let mut det2 = ComboDetector::new();
        assert!(det2.poll(mask, mask, 1000));
        assert!(!det2.poll(0, mask, 1020));
        assert!(!det2.poll(mask, mask, 1080), "bounce within 220ms must be suppressed");
        assert!(!det2.poll(0, mask, 1100));
        assert!(det2.poll(mask, mask, 1230), "press after debounce window fires cleanly");
    }

    #[test]
    fn lifecycle_state_machine_transitions_cleanly() {
        let mut lm = LifecycleMachine::new();
        assert!(!lm.is_active());

        // Blocked during pause / menu / cutscene
        assert_eq!(lm.request_toggle(true, false, false), LifecycleAction::None);
        assert_eq!(lm.request_toggle(false, true, false), LifecycleAction::None);
        assert_eq!(lm.request_toggle(false, false, true), LifecycleAction::None);
        assert!(!lm.is_active());

        // Clean activation
        assert_eq!(lm.request_toggle(false, false, false), LifecycleAction::Activate);
        assert!(lm.is_active());

        // Clean deactivation
        assert_eq!(lm.request_toggle(false, false, false), LifecycleAction::Deactivate);
        assert!(!lm.is_active());

        // Force off when active vs already off
        assert_eq!(lm.set_active(true, false), LifecycleAction::Activate);
        assert_eq!(lm.force_off(), LifecycleAction::Deactivate);
        assert_eq!(lm.force_off(), LifecycleAction::None);
    }

    #[test]
    fn pause_watch_detects_game_timer_stall_and_resumes_cleanly() {
        let mut pw = PauseWatch::default();
        assert!(!pw.update(1000, 5000));
        assert!(!pw.update(1016, 5016));
        // Game timer freezes while real time advances past threshold -> paused!
        assert!(!pw.update(1016, 5150));
        assert!(pw.update(1016, 5200));
        // Game timer resumes -> immediately unpaused!
        assert!(!pw.update(1032, 5216));
    }

    #[test]
    fn mouse_look_and_wheel_zoom_integrate_smoothly_and_clamp_fov() {
        let mut eng = FreeCamEngine::new();
        let params = FlightParams { smoothing: 0.0, mouse_look: true, ..FlightParams::default() };
        eng.seed(FreeCamPose::default(), None, false);

        // Mouse moves right (+100 px) and up (-50 px), scroll wheel up (+3 steps = narrower FOV)
        let p = eng.step(
            FreeCamInput {
                mouse_dx: 100.0,
                mouse_dy: -50.0,
                fov_wheel_steps: 3,
                ..FreeCamInput::default()
            },
            &params,
            None,
            0.016,
        );
        assert!(p.rotation.yaw < -0.2, "mouse right should decrease yaw");
        assert!(p.rotation.pitch > 0.1, "mouse up (negative dy) should increase pitch");
        assert!((p.fov - (DEFAULT_FOV - 9.0)).abs() < 1e-4);

        // Massive wheel down clamps cleanly at MAX_FOV
        let p2 = eng.step(
            FreeCamInput { fov_wheel_steps: -100, ..FreeCamInput::default() },
            &params,
            None,
            0.016,
        );
        assert!((p2.fov - MAX_FOV).abs() < 1e-4);
    }
}
