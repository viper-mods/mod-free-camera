//! Free Camera (`viper_free_camera`) — Zero-conflict standalone 60-240 Hz Free Camera for GTA VI.
//!
//! - Zero ped, outfit, skeleton, cloth, body-shape, or world-pool hooks or scans.
//! - Chains `S_CAM_FINAL_SET` (`0x05DB_2BD0`) via cross-DLL `detour_or_chain` with a
//!   1-instruction atomic fast-path when off, coexisting seamlessly with Appearance Menu's
//!   Studio Camera and other camera mods.
//! - Supports DualSense / DualSense Edge (`PAD_DEVICES` + `GameInput`), Xbox (`XInput` with
//!   2 s disconnected-slot backoff), and Keyboard + optional raw `WM_INPUT` Mouse Look simultaneously.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(test, allow(dead_code))]

extern crate alloc;

mod config;
mod input;
mod math;
mod render_hook;
mod teleport;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use viper::controls;
use viper::menu::{Event, Menu, MenuHandler, Page, Row};
use viper::{Camera, CameraView, Flow, Game, GameMovie, Mod, Result, Vec3};

use crate::config::{
    default_toggle_chord, ModConfig, DEFAULT_TOGGLE_KEY_LABEL, MAX_DEADZONE, MAX_FAST_MULT,
    MAX_FOV, MAX_MOVE_SPEED, MAX_SENS, MAX_SLOW_MULT, MAX_SMOOTHING, MIN_DEADZONE, MIN_FAST_MULT,
    MIN_FOV, MIN_MOVE_SPEED, MIN_SENS, MIN_SLOW_MULT, MIN_SMOOTHING, PAD_COMBO_CHOICES,
    SETTING_DEADZONE, SETTING_DEFAULT_FOV, SETTING_FAST_MULT, SETTING_FOLLOW_PLAYER,
    SETTING_FREEZE_PLAYER, SETTING_HIDE_HUD, SETTING_HUD_TOASTS, SETTING_INVERT_Y,
    SETTING_LOOK_SENS, SETTING_MOUSE_LOOK, SETTING_MOUSE_SENS, SETTING_MOVE_SPEED,
    SETTING_PAD_COMBO, SETTING_SLOW_MULT, SETTING_SMOOTHING, SETTING_TELEPORT_EXIT,
};
use crate::input::{combine_freecam_input, read_full_pad_fast, take_mouse_deltas, KeyboardFlight};
use crate::math::{
    ComboDetector, FreeCamEngine, FreeCamPose, LifecycleAction, LifecycleMachine, PauseWatch,
};

const MOD_VERSION: &str = env!("CARGO_PKG_VERSION");
const TICK_INTERVAL_MS: u64 = 16;
const FALLBACK_CAM_GRACE_MS: u64 = 400;
const CONTROL_DISABLE_PULSE_MS: u32 = 1_500;
const STREAMING_FOCUS_REFRESH_MS: u64 = 1_200;
const STREAMING_FOCUS_HOLD_MS: u64 = 2_500;
const STREAMING_FOCUS_MOVE_M: f32 = 15.0;

const FREEZE_CONTROLS: &[controls::Control] = &[
    controls::MOVE_LR,
    controls::MOVE_UD,
    controls::LOOK_LR,
    controls::LOOK_UD,
    controls::JUMP,
    controls::SPRINT,
    controls::ATTACK,
    controls::AIM,
    controls::DUCK,
    controls::COVER,
    controls::ENTER,
    controls::VEH_ACCELERATE,
];

const PAGE_MAIN: u32 = 0;

// Menu row indices on PAGE_MAIN.
const ROW_ACTIVE: usize = 0;
const ROW_PAD_COMBO: usize = 1;
const ROW_FREEZE_PLAYER: usize = 2;
const ROW_FOLLOW_PLAYER: usize = 3;
const ROW_HIDE_HUD: usize = 4;
const ROW_MOUSE_LOOK: usize = 5;
const ROW_INVERT_Y: usize = 6;
const ROW_MOVE_SPEED: usize = 7;
const ROW_SLOW_MULT: usize = 8;
const ROW_FAST_MULT: usize = 9;
const ROW_LOOK_SENS: usize = 10;
const ROW_MOUSE_SENS: usize = 11;
const ROW_SMOOTHING: usize = 12;
const ROW_DEADZONE: usize = 13;
const ROW_RESET_VIEW: usize = 14;
const ROW_HUD_TOASTS: usize = 15;
const ROW_TELEPORT: usize = 16;
const ROW_TELEPORT_EXIT: usize = 17;

struct ModState {
    config: ModConfig,
    toggle_key_label: String,
    lifecycle: LifecycleMachine,
    combo_det: ComboDetector,
    pause_watch: PauseWatch,
    /// Backing script camera owned by this mod (used ONLY as fallback when dual render hooks
    /// `S_CAM_FINAL_SET` + `S_CAM_TO_VIEW` are unavailable).
    cam: Option<Camera>,
    /// Monotonic session counter bumped on every activation to seed the render hooks cleanly.
    session_gen: u32,
    /// Timestamp (ms) when Free Camera was activated (grace window before fallback camera creation).
    activated_at_ms: u64,
    /// Script-thread fallback engine used automatically if dual render hooks are ever silent.
    fallback_engine: FreeCamEngine,
    fallback_prev_reset: bool,
    last_tick_us: u64,
    last_focus_ms: u64,
    last_focus_pos: Option<Vec3>,
    /// Whether we currently hold a `controls::disable_all_for` lease that must be cleared on exit.
    controls_frozen: bool,
    /// Gameplay HUD movies hidden while `hide_hud` is active (restored on exit).
    hidden_hud: Vec<GameMovie>,
    hud_currently_hidden: bool,
    /// The camera pose the last coordinator tick saw (teleport target when no mirror is fresh).
    last_pose: Option<FreeCamPose>,
    /// A "Teleport Player to Camera" waiting for the collision below the camera to load.
    pending_teleport: Option<PendingTeleport>,
}

#[derive(Clone, Copy)]
struct PendingTeleport {
    cam: Vec3,
    since_ms: u64,
}

impl ModState {
    fn new(config: ModConfig, toggle_key_label: String) -> Self {
        Self {
            config,
            toggle_key_label,
            lifecycle: LifecycleMachine::new(),
            combo_det: ComboDetector::new(),
            pause_watch: PauseWatch::default(),
            cam: None,
            session_gen: 0,
            activated_at_ms: 0,
            fallback_engine: FreeCamEngine::new(),
            fallback_prev_reset: false,
            last_tick_us: 0,
            last_focus_ms: 0,
            last_focus_pos: None,
            controls_frozen: false,
            hidden_hud: Vec::new(),
            hud_currently_hidden: false,
            last_pose: None,
            pending_teleport: None,
        }
    }
}

viper::register!(register);

fn register(m: &mut Mod) {
    m.author("VIper Community")
        .description(
            "Zero-conflict standalone 60-240 Hz Free Camera with DualSense/Xbox & KB/M controls",
        )
        .url("https://viper-mods.com");

    let mut initial = ModConfig::default();
    initial.apply_lookup(|k| m.setting(k));

    let toggle_key_label = m
        .key_setting("toggle")
        .filter(|s| viper_rt::keys::parse_bindings(s).is_ok_and(|v| !v.is_empty()))
        .map(|s| s.to_string())
        .unwrap_or_else(|| DEFAULT_TOGGLE_KEY_LABEL.to_string());

    let state = Rc::new(RefCell::new(ModState::new(initial, toggle_key_label)));

    // Primary mappable keyboard toggle (default F9; fully rebindable in Launcher UI & TOML).
    {
        let st = Rc::clone(&state);
        m.action("toggle", default_toggle_chord(), move |g| {
            handle_toggle(g, &st)
        });
    }

    // Optional unbound actions for direct rebinding if desired.
    {
        let st = Rc::clone(&state);
        m.unbound_action("reset_view", move |g| {
            let mut s = st.borrow_mut();
            if !s.lifecycle.is_active() {
                return Ok(());
            }
            let fov = s.config.default_fov;
            s.fallback_engine.reset_roll_and_fov(fov);
            render_hook::request_reset_view();
            if s.config.hud_toasts {
                let _ = g.notify("Free Camera: Roll & FOV reset.");
            }
            Ok(())
        });
    }
    {
        let st = Rc::clone(&state);
        m.unbound_action("toggle_follow", move |g| {
            let (on, toasts) = {
                let mut s = st.borrow_mut();
                s.config.follow_player = !s.config.follow_player;
                let params = s.config.flight_params();
                render_hook::publish_params(&params);
                (s.config.follow_player, s.config.hud_toasts)
            };
            save_config(g, &st.borrow().config);
            if toasts {
                let _ = g.notify(if on {
                    "Free Camera: Follow Player Offset ON."
                } else {
                    "Free Camera: Follow Player Offset OFF."
                });
            }
            Ok(())
        });
    }
    {
        let st = Rc::clone(&state);
        m.unbound_action("toggle_hud", move |g| {
            let (on, active, toasts) = {
                let mut s = st.borrow_mut();
                s.config.hide_hud = !s.config.hide_hud;
                (s.config.hide_hud, s.lifecycle.is_active(), s.config.hud_toasts)
            };
            save_config(g, &st.borrow().config);
            if active {
                sync_hud_visibility(g, &mut st.borrow_mut(), on);
            }
            if toasts {
                let _ = g.notify(if on {
                    "Free Camera: Hide HUD ON."
                } else {
                    "Free Camera: Hide HUD OFF."
                });
            }
            Ok(())
        });
    }

    // Mappable "Teleport Player to Camera" (unbound by default; bind it in the Launcher).
    {
        let st = Rc::clone(&state);
        m.unbound_action("teleport_to_camera", move |g| {
            request_teleport_to_camera(g, &mut st.borrow_mut());
            Ok(())
        });
    }

    // Standardized VIper Mod Menu (auto-assigned F5-F12 in Launcher Key Bindings tab).
    m.mod_menu(FreeCamMenu {
        state: Rc::clone(&state),
    });

    // Install chained 60-240 Hz render hook and start lightweight 60 Hz coordinator tick.
    {
        let st = Rc::clone(&state);
        m.on_start(move |g| {
            render_hook::install();
            {
                let s = st.borrow();
                render_hook::publish_params(&s.config.flight_params());
                viper::log!(
                    "free-camera v{MOD_VERSION}: ready (key={} pad={} speed={:.1} freeze={} mouse_look={})",
                    s.toggle_key_label,
                    s.config.pad_combo_str,
                    s.config.move_speed,
                    s.config.freeze_player,
                    s.config.mouse_look
                );
            }

            let tick_st = Rc::clone(&st);
            g.every(TICK_INTERVAL_MS, move |g| {
                on_tick(g, &tick_st);
                Ok(Flow::Continue)
            });
            Ok(())
        });
    }

    // Cleanly restore camera, controls, streaming focus, HUD, mouse, and render hook on hot reload.
    {
        let st = Rc::clone(&state);
        m.on_unload(move |g| {
            let mut s = st.borrow_mut();
            if s.lifecycle.force_off() == LifecycleAction::Deactivate {
                deactivate_camera(g, &mut s, false);
            } else {
                restore_hidden_hud(g, &mut s);
            }
            input::shutdown_mouse_capture();
            render_hook::shutdown();
            viper::log!("free-camera v{MOD_VERSION}: unloaded cleanly");
            Ok(())
        });
    }
}

/// Persists all settings to `mods/viper-free-camera/settings.toml`.
fn save_config(g: &Game<'_>, cfg: &ModConfig) {
    let settings = g.settings();
    let _ = settings.set(SETTING_PAD_COMBO, &cfg.pad_combo_str);
    let _ = settings.set(SETTING_MOVE_SPEED, format!("{:.2}", cfg.move_speed));
    let _ = settings.set(SETTING_SLOW_MULT, format!("{:.2}", cfg.slow_mult));
    let _ = settings.set(SETTING_FAST_MULT, format!("{:.2}", cfg.fast_mult));
    let _ = settings.set(SETTING_LOOK_SENS, format!("{:.2}", cfg.look_sens));
    let _ = settings.set(SETTING_MOUSE_SENS, format!("{:.2}", cfg.mouse_sens));
    let _ = settings.set(SETTING_SMOOTHING, format!("{:.2}", cfg.smoothing));
    let _ = settings.set(SETTING_DEADZONE, format!("{:.2}", cfg.deadzone));
    let _ = settings.set(SETTING_DEFAULT_FOV, format!("{:.1}", cfg.default_fov));
    let _ = settings.set(SETTING_INVERT_Y, cfg.invert_y);
    let _ = settings.set(SETTING_MOUSE_LOOK, cfg.mouse_look);
    let _ = settings.set(SETTING_FREEZE_PLAYER, cfg.freeze_player);
    let _ = settings.set(SETTING_FOLLOW_PLAYER, cfg.follow_player);
    let _ = settings.set(SETTING_HIDE_HUD, cfg.hide_hud);
    let _ = settings.set(SETTING_HUD_TOASTS, cfg.hud_toasts);
    let _ = settings.set(SETTING_TELEPORT_EXIT, cfg.teleport_exit);
    let _ = settings.save();
}

/// Captures the live rendered (or gameplay) camera view as a sanitized initial `FreeCamPose`.
fn capture_initial_pose(g: &Game<'_>, default_fov: f32) -> FreeCamPose {
    let r = g.rendered_camera();
    let view = if r.position.is_finite() && (1.0..=130.0).contains(&r.fov) {
        r
    } else {
        g.gameplay_camera()
    };
    let fov = if view.fov.is_finite() && (MIN_FOV..=MAX_FOV).contains(&view.fov) {
        view.fov
    } else {
        default_fov.clamp(MIN_FOV, MAX_FOV)
    };
    FreeCamPose {
        position: if view.position.is_finite() { view.position } else { Vec3::ZERO },
        rotation: view.rotation,
        fov,
    }
}

fn current_player_pos(g: &Game<'_>) -> Option<Vec3> {
    g.player().ok().and_then(|p| p.position().ok()).filter(|v| v.is_finite())
}

/// Applies a generous 1,500 ms `disable_all_for` lease (survives 200-500 ms script tick gaps
/// with ~1 s of headroom) plus per-action defense-in-depth blocking so DualSense/Xbox sticks
/// and WASD never walk the player away while Free Camera is flying.
fn apply_player_control_freeze(g: &Game<'_>, s: &mut ModState) {
    let _ = controls::disable_all_for(g, CONTROL_DISABLE_PULSE_MS);
    for &ctrl in FREEZE_CONTROLS {
        controls::disable_with_related(g, ctrl);
    }
    s.controls_frozen = true;
}

/// Immediately clears our `1,500 ms` player control freeze lease on exit or toggle-off so normal
/// gameplay controls resume on the very next frame (~16 ms).
fn release_player_control_freeze(g: &Game<'_>, s: &mut ModState) {
    if !s.controls_frozen {
        return;
    }
    s.controls_frozen = false;
    if !viper::host::any_menu_blocking() {
        let _ = controls::disable_all_for(g, 0);
    }
}

/// Returns `true` when streaming focus should be refreshed: on initial activation, every
/// `1,200 ms`, or whenever the camera has moved `>= 15.0 m` since the previous update.
pub fn should_refresh_streaming_focus(
    now_ms: u64,
    last_focus_ms: u64,
    last_pos: Option<Vec3>,
    cur_pos: Vec3,
) -> bool {
    let Some(prev) = last_pos else {
        return true;
    };
    if now_ms.saturating_sub(last_focus_ms) >= STREAMING_FOCUS_REFRESH_MS {
        return true;
    }
    cur_pos.distance(prev) >= STREAMING_FOCUS_MOVE_M
}

fn activate_camera(g: &Game<'_>, s: &mut ModState) {
    let now = g.now_ms();
    let pose = capture_initial_pose(g, s.config.default_fov);
    let anchor = current_player_pos(g);
    let params = s.config.flight_params();

    s.session_gen = s.session_gen.wrapping_add(1).max(1);
    s.activated_at_ms = now;
    s.fallback_engine.seed(pose, anchor, params.follow_player);
    s.fallback_prev_reset = false;
    s.last_tick_us = viper_rt::sys::now_us();
    s.last_focus_ms = now;
    s.last_focus_pos = Some(pose.position);

    // When BOTH `S_CAM_FINAL_SET` (`0x05DB_2BD0`) and `S_CAM_TO_VIEW` (`0x00A8_1B08`) are
    // installed, drive `CV_FINAL` (`0x0A02_CF40`) directly on EVERY display frame with ZERO
    // backing script camera (`own_cam=false`) — completely eliminating script-camera fights!
    if !render_hook::has_dual_hooks_installed() && s.cam.is_none() && !g.cameras_rendering() {
        if let Ok(c) = g.create_camera(pose.position, pose.rotation, pose.fov.clamp(MIN_FOV, MAX_FOV)) {
            if g.render_cameras(&c, 0).is_ok() {
                s.cam = Some(c);
            } else {
                c.destroy();
            }
        }
    }

    render_hook::activate(pose, &params, anchor, s.session_gen);
    let menu_blocking = viper::host::any_menu_blocking();
    render_hook::set_menu_blocking(menu_blocking);
    input::set_mouse_capture(s.config.mouse_look && !menu_blocking);

    if s.config.freeze_player && !menu_blocking {
        apply_player_control_freeze(g, s);
    }

    if s.config.hide_hud {
        sync_hud_visibility(g, s, true);
    }

    let _ = g.set_streaming_focus(Some(pose.position), STREAMING_FOCUS_HOLD_MS);

    viper::log!(
        "free-camera: ON (pos=({:.1},{:.1},{:.1}) fov={:.1} dual_hooks={} own_cam={})",
        pose.position.x,
        pose.position.y,
        pose.position.z,
        pose.fov,
        render_hook::has_dual_hooks_installed(),
        s.cam.is_some()
    );

    if s.config.hud_toasts {
        let combo = if s.config.pad_combo_mask != 0 {
            format!(" / {}", s.config.pad_combo_str)
        } else {
            String::new()
        };
        let _ = g.notify(&format!(
            "Free Camera ON ({}{combo}). L-Stick/WASD move, R-Stick/Mouse look, R2/L2 up/down.",
            s.toggle_key_label
        ));
    }
}

fn deactivate_camera(g: &Game<'_>, s: &mut ModState, notify: bool) {
    render_hook::deactivate();
    input::set_mouse_capture(false);
    release_player_control_freeze(g, s);
    s.fallback_engine.clear();
    s.last_focus_pos = None;
    s.last_pose = None;
    restore_hidden_hud(g, s);
    let _ = g.set_streaming_focus(None, 0);

    // Only stop/destroy the fallback script camera if WE created it.
    if let Some(old) = s.cam.take() {
        let _ = g.stop_rendering_cameras(0);
        old.destroy();
    }

    viper::log!("free-camera: OFF");
    if notify && s.config.hud_toasts {
        let _ = g.notify(&format!(
            "Free Camera OFF. Press {} to re-enter.",
            s.toggle_key_label
        ));
    }
}

/// The free camera's current pose: the render hooks' mirror, else what the last tick saw.
fn current_camera_pose(s: &ModState) -> Option<FreeCamPose> {
    render_hook::read_mirrored_pose()
        .or(s.last_pose)
        .filter(|p| p.position.is_finite())
}

/// "Teleport Player to Camera": queues a move of the player to the camera's spot, standing on the
/// first surface below it. Finished at once when the collision there is loaded, else by the
/// coordinator tick within [`teleport::WAIT_MS`].
fn request_teleport_to_camera(g: &Game<'_>, s: &mut ModState) {
    if !s.lifecycle.is_active() {
        if s.config.hud_toasts {
            let _ = g.notify("Free Camera: turn Free Camera on, fly to a spot, then teleport.");
        }
        return;
    }
    let Some(pose) = current_camera_pose(s) else {
        if s.config.hud_toasts {
            let _ = g.notify("Free Camera: camera position not ready yet, try again.");
        }
        return;
    };
    let now = g.now_ms();
    s.pending_teleport = Some(PendingTeleport {
        cam: pose.position,
        since_ms: now,
    });
    try_finish_teleport(g, s, now);
}

fn try_finish_teleport(g: &Game<'_>, s: &mut ModState, now: u64) {
    let Some(p) = s.pending_teleport else {
        return;
    };
    let Ok(player) = g.player() else {
        s.pending_teleport = None;
        return;
    };
    let vehicle = player.vehicle().ok().flatten();
    let ignore = match &vehicle {
        Some(v) => v.entity(),
        None => player.entity(),
    };
    match teleport::resolve(g, p.cam, Some(&ignore)) {
        teleport::Placement::Ready(feet) => {
            s.pending_teleport = None;
            let to = Vec3::new(feet.x, feet.y, feet.z + teleport::PED_ROOT_ABOVE_FEET_M);
            let moved = match &vehicle {
                Some(v) => v.entity().set_position(to),
                None => player.teleport(to),
            };
            match moved {
                Ok(()) => {
                    viper::log!(
                        "free-camera: teleport cam=({:.2},{:.2},{:.2}) ground_z={:.2} -> ({:.2},{:.2},{:.2}) vehicle={}",
                        p.cam.x,
                        p.cam.y,
                        p.cam.z,
                        feet.z,
                        to.x,
                        to.y,
                        to.z,
                        vehicle.is_some()
                    );
                    let exit = s.config.teleport_exit;
                    if exit && s.lifecycle.force_off() == LifecycleAction::Deactivate {
                        deactivate_camera(g, s, false);
                    }
                    if s.config.hud_toasts {
                        let _ = g.notify(if exit {
                            "Free Camera: player moved to the camera. Free Camera OFF."
                        } else {
                            "Free Camera: player moved to the camera."
                        });
                    }
                }
                Err(e) => {
                    viper::log!("free-camera: teleport failed: {e:?}");
                    if s.config.hud_toasts {
                        let _ = g.notify("Free Camera: the game refused the teleport.");
                    }
                }
            }
        }
        teleport::Placement::NoRoom => {
            s.pending_teleport = None;
            viper::log!(
                "free-camera: teleport refused, no headroom below cam=({:.2},{:.2},{:.2})",
                p.cam.x,
                p.cam.y,
                p.cam.z
            );
            if s.config.hud_toasts {
                let _ = g.notify("Free Camera: no room to stand below the camera. Move it and try again.");
            }
        }
        teleport::Placement::Wait => {
            if now.saturating_sub(p.since_ms) > teleport::WAIT_MS {
                s.pending_teleport = None;
                viper::log!(
                    "free-camera: teleport gave up, no ground loaded below cam=({:.2},{:.2},{:.2})",
                    p.cam.x,
                    p.cam.y,
                    p.cam.z
                );
                if s.config.hud_toasts {
                    let _ = g.notify("Free Camera: no ground found below the camera. Fly lower and try again.");
                }
            }
        }
    }
}

fn handle_toggle(g: &Game<'_>, state: &Rc<RefCell<ModState>>) -> Result<()> {
    let now = g.now_ms();
    let game_timer = viper::commands::game_timer(g);
    let menu_blocking = viper::host::any_menu_blocking();
    let cutscene = g.cutscene_active();

    let mut s = state.borrow_mut();
    let game_paused = s.pause_watch.update(game_timer, now);
    match s.lifecycle.request_toggle(game_paused, menu_blocking, cutscene) {
        LifecycleAction::Activate => activate_camera(g, &mut s),
        LifecycleAction::Deactivate => deactivate_camera(g, &mut s, true),
        LifecycleAction::None => {}
    }
    Ok(())
}

/// Returns `true` if a GTA VI Scaleform movie name belongs to the gameplay HUD (and NOT a pause,
/// frontend, wardrobe, shop, map, or loading screen).
pub fn should_hide_hud_movie(name: &str) -> bool {
    let n = name.trim();
    if n.is_empty() {
        return false;
    }
    // Always include minimap / radar explicitly before checking generic "map".
    if contains_ascii_ci(n, "minimap") || contains_ascii_ci(n, "radar") {
        return true;
    }
    // Never hide pause, frontend, full-screen map, wardrobe/shop, loading, or dialog screens.
    const KEEP_VISIBLE: &[&str] = &[
        "pause",
        "frontend",
        "loading",
        "wardrobe",
        "shop",
        "store",
        "menu",
        "dialog",
        "warning",
        "boot",
        "splash",
        "map",
        "cursor",
    ];
    if KEEP_VISIBLE.iter().any(|&kw| contains_ascii_ci(n, kw)) {
        return false;
    }
    const HIDE_KEYWORDS: &[&str] = &[
        "hud",
        "reticle",
        "crosshair",
        "feed",
        "help",
        "subtitle",
        "wanted",
        "ammo",
        "health",
        "weapon",
        "wheel",
        "prompt",
        "compass",
        "cash",
        "money",
        "gps",
        "area",
        "street",
        "notif",
        "speed",
    ];
    HIDE_KEYWORDS.iter().any(|&kw| contains_ascii_ci(n, kw))
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| {
        w.iter()
            .zip(n.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
    })
}

fn sync_hud_visibility(g: &Game<'_>, s: &mut ModState, want_hidden: bool) {
    if !want_hidden {
        restore_hidden_hud(g, s);
        return;
    }
    for mv in g.game_movies() {
        if should_hide_hud_movie(&mv.name) {
            g.hide_game_movie(&mv);
            if !s.hidden_hud.iter().any(|h| h.component == mv.component) {
                s.hidden_hud.push(mv);
            }
        }
    }
    s.hud_currently_hidden = true;
}

fn restore_hidden_hud(g: &Game<'_>, s: &mut ModState) {
    if !s.hud_currently_hidden && s.hidden_hud.is_empty() {
        return;
    }
    for mv in s.hidden_hud.drain(..) {
        let _ = g.show_game_movie(&mv);
    }
    s.hud_currently_hidden = false;
}

/// 60 Hz coordinator tick: polls DualSense/Xbox toggle combo, maintains player control freeze,
/// HUD hiding, streaming focus, backing script camera sync, and automatic fallback when needed.
fn on_tick(g: &Game<'_>, state: &Rc<RefCell<ModState>>) {
    let now = g.now_ms();
    let now_us = viper_rt::sys::now_us();
    let game_timer = viper::commands::game_timer(g);
    let menu_blocking = viper::host::any_menu_blocking();
    let cutscene = g.cutscene_active();

    render_hook::set_menu_blocking(menu_blocking);

    let mut s = state.borrow_mut();
    let game_paused = s.pause_watch.update(game_timer, now);

    // Zero-stutter controller combo polling (2 s hot-plug backoff on script thread).
    let combo_mask = s.config.pad_combo_mask;
    if combo_mask != 0 {
        let pad = read_full_pad_fast(now, false, true);
        let buttons = if pad.connected { pad.buttons } else { 0 };
        if s.combo_det.poll(buttons, combo_mask, now) {
            match s.lifecycle.request_toggle(game_paused, menu_blocking, cutscene) {
                LifecycleAction::Activate => activate_camera(g, &mut s),
                LifecycleAction::Deactivate => deactivate_camera(g, &mut s, true),
                LifecycleAction::None => {}
            }
        }
    }

    if s.pending_teleport.is_some() {
        try_finish_teleport(g, &mut s, now);
    }

    if !s.lifecycle.is_active() {
        return;
    }

    // Auto-yield cleanly if a story cutscene begins while Free Camera is active.
    if cutscene {
        if s.lifecycle.force_off() == LifecycleAction::Deactivate {
            deactivate_camera(g, &mut s, false);
        }
        return;
    }

    // Pause mouse capture & player control freeze while game is paused or a VIper menu is open.
    let flying_live = !game_paused && !menu_blocking;
    input::set_mouse_capture(s.config.mouse_look && flying_live);

    if s.config.freeze_player && flying_live {
        apply_player_control_freeze(g, &mut s);
    } else if !s.config.freeze_player && s.controls_frozen {
        release_player_control_freeze(g, &mut s);
    }

    // Keep gameplay HUD hidden if enabled (or restore immediately if toggled off).
    let hide_hud = s.config.hide_hud;
    sync_hud_visibility(g, &mut s, hide_hud);

    // Publish live player anchor for Follow-Player Offset mode.
    let anchor = current_player_pos(g);
    render_hook::publish_anchor(anchor);

    let dt = if s.last_tick_us != 0 && now_us > s.last_tick_us {
        ((now_us - s.last_tick_us) as f32 * 1e-6).clamp(0.001, 0.05)
    } else {
        1.0 / 60.0
    };
    s.last_tick_us = now_us;

    let direct_override = render_hook::has_direct_view_override(now_us);
    if direct_override {
        // Destroy any fallback script camera if direct dual render hooks are firing!
        if let Some(old) = s.cam.take() {
            let _ = g.stop_rendering_cameras(0);
            old.destroy();
        }
    }

    let hook_live = render_hook::is_firing(now_us);
    let in_startup_grace = render_hook::has_dual_hooks_installed()
        && now.saturating_sub(s.activated_at_ms) < FALLBACK_CAM_GRACE_MS;

    let pose = if hook_live || in_startup_grace {
        match render_hook::read_mirrored_pose() {
            Some(p) => p,
            None => s.fallback_engine.pose(),
        }
    } else {
        // Automatic script-camera fallback ONLY if both render hooks failed to install or went silent.
        if s.cam.is_none() && !g.cameras_rendering() {
            let p0 = s.fallback_engine.pose();
            if let Ok(c) = g.create_camera(p0.position, p0.rotation, p0.fov.clamp(MIN_FOV, MAX_FOV)) {
                if g.render_cameras(&c, 0).is_ok() {
                    s.cam = Some(c);
                } else {
                    c.destroy();
                }
            }
        }
        let params = s.config.flight_params();
        let inp = if flying_live {
            let table = viper_rt::keys::read_game_keyboard();
            let kb = KeyboardFlight::from_game_keys(&table);
            let pad = read_full_pad_fast(now, kb.any_flight_key(), true);
            let mouse = take_mouse_deltas();
            combine_freecam_input(kb, pad, mouse, &params, &mut s.fallback_prev_reset)
        } else {
            let _ = take_mouse_deltas();
            math::FreeCamInput::default()
        };
        let p = s.fallback_engine.step(inp, &params, anchor, dt);
        if let Some(cam) = s.cam {
            let view = CameraView {
                position: p.position,
                rotation: p.rotation,
                fov: p.fov.clamp(MIN_FOV, MAX_FOV),
            };
            if cam.set_view(view).is_err() {
                s.cam = None;
            }
        }
        p
    };

    s.last_pose = Some(pose);

    // Refresh streaming focus calmly every 1,200 ms (or immediately when flying > 15 m),
    // eliminating the 100 ms log spam while keeping distant textures & LODs sharp!
    if should_refresh_streaming_focus(now, s.last_focus_ms, s.last_focus_pos, pose.position) {
        s.last_focus_ms = now;
        s.last_focus_pos = Some(pose.position);
        let _ = g.set_streaming_focus(Some(pose.position), STREAMING_FOCUS_HOLD_MS);
    }
}

fn cycle_f32(cur: f32, presets: &[f32]) -> f32 {
    for &p in presets {
        if p > cur + 1e-3 {
            return p;
        }
    }
    presets.first().copied().unwrap_or(cur)
}

// =================================================================================================
// In-Game VIper Mod Menu
// =================================================================================================

struct FreeCamMenu {
    state: Rc<RefCell<ModState>>,
}

impl FreeCamMenu {
    fn build_main_page(&self) -> Page {
        let s = self.state.borrow();
        let cfg = &s.config;
        let active = s.lifecycle.is_active();
        let hotkey = s.toggle_key_label.as_str();
        let hook_badge = if render_hook::has_dual_hooks_installed() {
            "Dual 60-240 Hz Hooks"
        } else if render_hook::is_installed() {
            "Single Render Hook"
        } else {
            "Script Fallback"
        };

        let rows = vec![
            Row::toggle("Free Camera", active).description(format!(
                "Mode: {hook_badge}. Toggle via {hotkey} or {}.",
                cfg.pad_combo_str
            )),
            Row::action("Controller Toggle Combo")
                .detail(cfg.pad_combo_display())
                .description(
                    "DualSense / Xbox button combo to toggle Free Camera (Select to cycle).",
                ),
            Row::toggle("Freeze Player While in Free Cam", cfg.freeze_player).description(
                "Blocks the player's movement & combat input while flying, so emotes and animations keep playing.",
            ),
            Row::toggle("Follow Player Offset", cfg.follow_player).description(
                "Locks the camera to a movable offset relative to the player for animation testing.",
            ),
            Row::toggle("Hide HUD", cfg.hide_hud).description(
                "Hides gameplay HUD & minimap while Free Camera is active (restores automatically).",
            ),
            Row::toggle("Mouse Look & Wheel Zoom", cfg.mouse_look).description(
                "Enable raw mouse look and wheel FOV zoom while active (turn off for pad-only).",
            ),
            Row::toggle("Invert Look Y", cfg.invert_y)
                .description("Inverts vertical pitch for both Right Stick and Mouse Look."),
            Row::action("Move Speed")
                .detail(format!("{:.1} m/s", cfg.move_speed))
                .description("Base flight speed (Select to cycle 4 / 8 / 15 / 30 m/s)."),
            Row::action("Slow Modifier (L1 / Alt)")
                .detail(format!("{:.2}x", cfg.slow_mult))
                .description("Precision slow speed while holding L1 / LB / Alt (Select to cycle)."),
            Row::action("Turbo Modifier (R1 / Shift)")
                .detail(format!("{:.1}x", cfg.fast_mult))
                .description("Turbo speed while holding R1 / RB / Shift (Select to cycle)."),
            Row::action("Stick Look Sensitivity")
                .detail(format!("{:.2}x", cfg.look_sens))
                .description("DualSense / Xbox Right Stick look sensitivity (Select to cycle)."),
            Row::action("Mouse Look Sensitivity")
                .detail(format!("{:.2}x", cfg.mouse_sens))
                .description("Raw mouse look sensitivity (Select to cycle)."),
            Row::action("Smoothing / Damping")
                .detail(format!("{}%", (cfg.smoothing * 100.0 + 0.5) as i32))
                .description("0% = instant crisp flight, higher = buttery cinematic glide (Select to cycle)."),
            Row::action("Stick Deadzone")
                .detail(format!("{}%", (cfg.deadzone * 100.0 + 0.5) as i32))
                .description("Analog stick drift filter for DualSense and Xbox sticks (Select to cycle)."),
            Row::action("Reset Roll & FOV")
                .detail(format!("0° / {:.0}°", cfg.default_fov))
                .description(
                    "Resets camera roll to level and FOV to default (in-flight: D-Pad Down / R).",
                ),
            Row::toggle("HUD Status Toasts", cfg.hud_toasts)
                .description("Show brief notifications when toggling Free Camera or modes."),
            Row::action("Teleport Player to Camera").description(
                "Moves the player to the camera, onto the ground below it (bindable key in the Launcher).",
            ),
            Row::toggle("Exit Free Camera After Teleport", cfg.teleport_exit)
                .description("Leave Free Camera once the player has been moved to it."),
        ];

        Page::new(PAGE_MAIN, "Free Camera", rows)
    }

    fn refresh(&self, menu: &mut Menu) {
        let fresh = self.build_main_page();
        if let Some(p) = menu.page_mut() {
            p.set_rows(fresh.rows);
        }
    }
}

impl MenuHandler for FreeCamMenu {
    fn open(&mut self, _g: &Game<'_>) -> Result<Page> {
        Ok(self.build_main_page())
    }

    fn event(&mut self, g: &Game<'_>, menu: &mut Menu, event: Event) -> Result<()> {
        let mut config_changed = false;

        match event {
            Event::Toggled { page: PAGE_MAIN, row, on } => {
                let mut s = self.state.borrow_mut();
                match row {
                    ROW_ACTIVE => {
                        let cutscene = g.cutscene_active();
                        match s.lifecycle.set_active(on, cutscene) {
                            LifecycleAction::Activate => activate_camera(g, &mut s),
                            LifecycleAction::Deactivate => deactivate_camera(g, &mut s, true),
                            LifecycleAction::None => {}
                        }
                    }
                    ROW_FREEZE_PLAYER => {
                        s.config.freeze_player = on;
                        if !on {
                            release_player_control_freeze(g, &mut s);
                        }
                        config_changed = true;
                    }
                    ROW_FOLLOW_PLAYER => {
                        s.config.follow_player = on;
                        config_changed = true;
                    }
                    ROW_HIDE_HUD => {
                        s.config.hide_hud = on;
                        if s.lifecycle.is_active() {
                            sync_hud_visibility(g, &mut s, on);
                        }
                        config_changed = true;
                    }
                    ROW_MOUSE_LOOK => {
                        s.config.mouse_look = on;
                        config_changed = true;
                    }
                    ROW_INVERT_Y => {
                        s.config.invert_y = on;
                        config_changed = true;
                    }
                    ROW_HUD_TOASTS => {
                        s.config.hud_toasts = on;
                        config_changed = true;
                    }
                    ROW_TELEPORT_EXIT => {
                        s.config.teleport_exit = on;
                        config_changed = true;
                    }
                    _ => {}
                }
            }
            Event::Selected { page: PAGE_MAIN, row } => {
                let mut s = self.state.borrow_mut();
                match row {
                    ROW_PAD_COMBO => {
                        let next = (s.config.pad_combo_choice_index() + 1) % PAD_COMBO_CHOICES.len();
                        s.config.set_pad_combo_str(PAD_COMBO_CHOICES[next].1);
                        config_changed = true;
                    }
                    ROW_MOVE_SPEED => {
                        s.config.move_speed = cycle_f32(s.config.move_speed, &[4.0, 8.0, 15.0, 30.0]);
                        config_changed = true;
                    }
                    ROW_SLOW_MULT => {
                        s.config.slow_mult = cycle_f32(s.config.slow_mult, &[0.15, 0.25, 0.40, 0.60]);
                        config_changed = true;
                    }
                    ROW_FAST_MULT => {
                        s.config.fast_mult = cycle_f32(s.config.fast_mult, &[2.0, 3.5, 5.0, 8.0]);
                        config_changed = true;
                    }
                    ROW_LOOK_SENS => {
                        s.config.look_sens = cycle_f32(s.config.look_sens, &[0.6, 0.8, 1.0, 1.4, 2.0]);
                        config_changed = true;
                    }
                    ROW_MOUSE_SENS => {
                        s.config.mouse_sens = cycle_f32(s.config.mouse_sens, &[0.5, 0.8, 1.0, 1.5, 2.0]);
                        config_changed = true;
                    }
                    ROW_SMOOTHING => {
                        s.config.smoothing = cycle_f32(s.config.smoothing, &[0.0, 0.20, 0.35, 0.55, 0.75]);
                        config_changed = true;
                    }
                    ROW_DEADZONE => {
                        s.config.deadzone = cycle_f32(s.config.deadzone, &[0.08, 0.12, 0.15, 0.20, 0.25]);
                        config_changed = true;
                    }
                    ROW_TELEPORT => request_teleport_to_camera(g, &mut s),
                    ROW_RESET_VIEW => {
                        let fov = s.config.default_fov.clamp(MIN_FOV, MAX_FOV);
                        s.fallback_engine.reset_roll_and_fov(fov);
                        render_hook::request_reset_view();
                        if s.config.hud_toasts {
                            let _ = g.notify(&format!("Free Camera: Roll 0° & FOV {:.0}°.", fov));
                        }
                    }
                    _ => {}
                }
            }
            Event::Side { page: PAGE_MAIN, right } => {
                let row = menu.page().map_or(usize::MAX, |p| p.selected());
                let dir = if right { 1.0f32 } else { -1.0f32 };
                let mut s = self.state.borrow_mut();
                match row {
                    ROW_PAD_COMBO => {
                        let len = PAD_COMBO_CHOICES.len() as isize;
                        let cur = s.config.pad_combo_choice_index() as isize;
                        let next = (cur + if right { 1 } else { -1 }).rem_euclid(len) as usize;
                        s.config.set_pad_combo_str(PAD_COMBO_CHOICES[next].1);
                        config_changed = true;
                    }
                    ROW_MOVE_SPEED => {
                        s.config.move_speed =
                            (s.config.move_speed + dir * 1.0).clamp(MIN_MOVE_SPEED, MAX_MOVE_SPEED);
                        config_changed = true;
                    }
                    ROW_SLOW_MULT => {
                        s.config.slow_mult =
                            (s.config.slow_mult + dir * 0.05).clamp(MIN_SLOW_MULT, MAX_SLOW_MULT);
                        config_changed = true;
                    }
                    ROW_FAST_MULT => {
                        s.config.fast_mult =
                            (s.config.fast_mult + dir * 0.5).clamp(MIN_FAST_MULT, MAX_FAST_MULT);
                        config_changed = true;
                    }
                    ROW_LOOK_SENS => {
                        s.config.look_sens =
                            (s.config.look_sens + dir * 0.10).clamp(MIN_SENS, MAX_SENS);
                        config_changed = true;
                    }
                    ROW_MOUSE_SENS => {
                        s.config.mouse_sens =
                            (s.config.mouse_sens + dir * 0.10).clamp(MIN_SENS, MAX_SENS);
                        config_changed = true;
                    }
                    ROW_SMOOTHING => {
                        s.config.smoothing =
                            (s.config.smoothing + dir * 0.05).clamp(MIN_SMOOTHING, MAX_SMOOTHING);
                        config_changed = true;
                    }
                    ROW_DEADZONE => {
                        s.config.deadzone =
                            (s.config.deadzone + dir * 0.02).clamp(MIN_DEADZONE, MAX_DEADZONE);
                        config_changed = true;
                    }
                    _ => {}
                }
            }
            _ => {}
        }

        if config_changed {
            let (cfg, params) = {
                let s = self.state.borrow();
                (s.config.clone(), s.config.flight_params())
            };
            render_hook::publish_params(&params);
            save_config(g, &cfg);
        }
        self.refresh(menu);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_movie_filter_hides_gameplay_hud_and_preserves_menus() {
        assert!(should_hide_hud_movie("hud"));
        assert!(should_hide_hud_movie("minimap"));
        assert!(should_hide_hud_movie("HUD_RETICLE"));
        assert!(should_hide_hud_movie("weapon_wheel"));
        assert!(should_hide_hud_movie("radar_overlay"));
        assert!(should_hide_hud_movie("help_text_feed"));

        assert!(!should_hide_hud_movie(""));
        assert!(!should_hide_hud_movie("pause_menu"));
        assert!(!should_hide_hud_movie("frontend_main"));
        assert!(!should_hide_hud_movie("wardrobe_shop"));
        assert!(!should_hide_hud_movie("loading_screen"));
        assert!(!should_hide_hud_movie("world_map"));
        assert!(!should_hide_hud_movie("warning_dialog"));
    }

    #[test]
    fn streaming_focus_refreshes_on_cadence_or_large_jump_without_spam() {
        let p0 = Vec3::new(100.0, 200.0, 30.0);
        // Initial activation always refreshes
        assert!(should_refresh_streaming_focus(1000, 0, None, p0));
        // Small movement within 1,200 ms does NOT spam streaming focus
        let p_near = Vec3::new(103.0, 202.0, 30.5);
        assert!(!should_refresh_streaming_focus(1100, 1000, Some(p0), p_near));
        assert!(!should_refresh_streaming_focus(2100, 1000, Some(p0), p_near));
        // Past 1,200 ms cadence -> refreshes cleanly
        assert!(should_refresh_streaming_focus(2200, 1000, Some(p0), p_near));
        // Large jump (>= 15 m) refreshes immediately even within 1,200 ms
        let p_far = Vec3::new(120.0, 200.0, 30.0);
        assert!(should_refresh_streaming_focus(1050, 1000, Some(p0), p_far));
    }
}
