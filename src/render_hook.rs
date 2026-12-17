//! Dual chained per-render-frame Free Camera hooks on GTA VI 1.0.2.1:
//!   1. `0x05DB_2BD0` (`S_CAM_FINAL_SET`) — game camera manager -> `CV_FINAL_RVA` (`0x0A02_CF40`)
//!   2. `0x00A8_1B08` (`S_CAM_TO_VIEW`)   — `CV_FINAL_RVA` handed to renderer on EVERY display frame
//!
//! - Both sites use cross-DLL `E9 rel32` / `FF 25 abs64` chaining (`detour_or_chain`), so Free Camera
//!   coexists cleanly with Appearance Menu's Studio Camera and any other camera mod.
//! - When Free Camera is OFF: both hooks exit on a **1-instruction atomic fast-path** (`ACTIVE == 0`)
//!   straight to the original / upstream handler — ZERO CPU overhead, ZERO interference!
//! - When Free Camera is ON: both hooks share a serialized `>= 1.5 ms`-gated integrator + seqlock
//!   stamp cache so `CV_FINAL` is driven smoothly on EVERY display frame without ever double-stepping
//!   and without needing a fighting backing script camera!

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use viper_rt::math::{Rotation, Vec3};

use crate::config::FlightParams;
use crate::math::FreeCamPose;

/// Classification of live entry bytes at a target RVA for cross-DLL hook chaining.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// Stock game bytes match byte-for-byte.
    Fresh,
    /// Already hooked with a 5-byte `0xE9 <rel32>` jump.
    ChainedE9(usize),
    /// Already hooked with a 14-byte `FF 25 00 00 00 00 <abs64>` indirect jump.
    ChainedFf25(usize),
    /// Unknown or incompatible bytes — refuse safely without patching.
    Mismatch,
}

const JMP_FF25_PREFIX: [u8; 6] = [0xFF, 0x25, 0x00, 0x00, 0x00, 0x00];

/// Minimum interval (microseconds) between `RENDER_ENGINE.step` integrations so concurrent or
/// same-frame `S_CAM_FINAL_SET` + `S_CAM_TO_VIEW` callbacks never double-step (up to 666 Hz!).
pub const MIN_STEP_GAP_US: u64 = 1_500;

/// Classifies `cur` (live bytes at `target`) against `expected` (stock bytes).
pub fn classify_entry_bytes(cur: &[u8], expected: &[u8], target: usize) -> EntryKind {
    if cur.len() < expected.len() || expected.len() < 5 {
        return EntryKind::Mismatch;
    }
    if &cur[..expected.len()] == expected {
        return EntryKind::Fresh;
    }
    if cur[0] == 0xE9 {
        let rel = i32::from_le_bytes([cur[1], cur[2], cur[3], cur[4]]);
        let dest = target.wrapping_add(5).wrapping_add_signed(rel as isize);
        if (0x1_0000..=0x7FFF_FFFF_FFFF).contains(&dest) {
            return EntryKind::ChainedE9(dest);
        }
        return EntryKind::Mismatch;
    }
    if cur.len() >= 14 && cur[0..6] == JMP_FF25_PREFIX {
        let dest = u64::from_le_bytes([
            cur[6], cur[7], cur[8], cur[9], cur[10], cur[11], cur[12], cur[13],
        ]) as usize;
        if (0x1_0000..=0x7FFF_FFFF_FFFF).contains(&dest) {
            return EntryKind::ChainedFf25(dest);
        }
        return EntryKind::Mismatch;
    }
    EntryKind::Mismatch
}

/// Encodes a 5-byte `jmp rel32` (`0xE9`) from `from` to `to`, or `None` if out of `±2 GiB` range.
pub fn encode_e9(from: usize, to: usize) -> Option<[u8; 5]> {
    let next = from.checked_add(5)?;
    let disp = i32::try_from(to as i128 - next as i128).ok()?;
    let mut out = [0xE9u8; 5];
    out[1..5].copy_from_slice(&disp.to_le_bytes());
    Some(out)
}

/// Encodes a 14-byte `jmp qword ptr [rip + 0]` (`FF 25 00 00 00 00 <abs64>`) to `to`.
pub fn encode_ff25(to: usize) -> [u8; 14] {
    let mut out = [0u8; 14];
    out[0..6].copy_from_slice(&JMP_FF25_PREFIX);
    out[6..14].copy_from_slice(&(to as u64).to_le_bytes());
    out
}

// --- Lock-free cross-thread state (script thread <-> render thread) ------------------------------

static HOOK1_INSTALLED: AtomicBool = AtomicBool::new(false);
static HOOK2_INSTALLED: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static MENU_BLOCKING: AtomicBool = AtomicBool::new(false);
static RESET_REQ: AtomicBool = AtomicBool::new(false);
static LAST_HOOK1_US: AtomicU64 = AtomicU64::new(0);
static LAST_HOOK2_US: AtomicU64 = AtomicU64::new(0);
static LAST_STEP_US: AtomicU64 = AtomicU64::new(0);
static IN_CAM_STEP: AtomicBool = AtomicBool::new(false);

// Seqlock: initial seed pose (published on activate).
static SEED_SEQ: AtomicU32 = AtomicU32::new(0);
static SEED_GEN: AtomicU32 = AtomicU32::new(0);
static SEED_PX: AtomicU32 = AtomicU32::new(0);
static SEED_PY: AtomicU32 = AtomicU32::new(0);
static SEED_PZ: AtomicU32 = AtomicU32::new(0);
static SEED_PITCH: AtomicU32 = AtomicU32::new(0);
static SEED_ROLL: AtomicU32 = AtomicU32::new(0);
static SEED_YAW: AtomicU32 = AtomicU32::new(0);
static SEED_FOV: AtomicU32 = AtomicU32::new(0);

// Seqlock: live flight parameters (published whenever settings change or Free Camera activates).
static PARAMS_SEQ: AtomicU32 = AtomicU32::new(0);
static P_MOVE_SPEED: AtomicU32 = AtomicU32::new(0);
static P_SLOW_MULT: AtomicU32 = AtomicU32::new(0);
static P_FAST_MULT: AtomicU32 = AtomicU32::new(0);
static P_LOOK_SENS: AtomicU32 = AtomicU32::new(0);
static P_MOUSE_SENS: AtomicU32 = AtomicU32::new(0);
static P_SMOOTHING: AtomicU32 = AtomicU32::new(0);
static P_DEADZONE: AtomicU32 = AtomicU32::new(0);
static P_DEFAULT_FOV: AtomicU32 = AtomicU32::new(0);
static P_FLAGS: AtomicU32 = AtomicU32::new(0);

// Seqlock: player anchor position (published every script tick while active for Follow-Player mode).
static ANCHOR_SEQ: AtomicU32 = AtomicU32::new(0);
static ANCHOR_VALID: AtomicBool = AtomicBool::new(false);
static ANCHOR_X: AtomicU32 = AtomicU32::new(0);
static ANCHOR_Y: AtomicU32 = AtomicU32::new(0);
static ANCHOR_Z: AtomicU32 = AtomicU32::new(0);

// Seqlock: mirrored live pose written by render hook -> read by script thread for streaming focus.
static MIRROR_SEQ: AtomicU32 = AtomicU32::new(0);
static MIRROR_VALID: AtomicBool = AtomicBool::new(false);
static MIRROR_PX: AtomicU32 = AtomicU32::new(0);
static MIRROR_PY: AtomicU32 = AtomicU32::new(0);
static MIRROR_PZ: AtomicU32 = AtomicU32::new(0);
static MIRROR_PITCH: AtomicU32 = AtomicU32::new(0);
static MIRROR_ROLL: AtomicU32 = AtomicU32::new(0);
static MIRROR_YAW: AtomicU32 = AtomicU32::new(0);
static MIRROR_FOV: AtomicU32 = AtomicU32::new(0);

// Seqlock: cached orthonormal camera frame `[right(3), fwd(3), up(3), pos(3), fov(1)]` shared
// safely between `S_CAM_FINAL_SET` and `S_CAM_TO_VIEW` so concurrent callbacks never double-step.
static STAMP_SEQ: AtomicU32 = AtomicU32::new(0);
static STAMP_VALID: AtomicBool = AtomicBool::new(false);
static STAMP_DATA: [AtomicU32; 13] = [const { AtomicU32::new(0) }; 13];

#[allow(dead_code)]
fn write_stamp_cache(right: Vec3, fwd: Vec3, up: Vec3, pos: Vec3, fov: f32) {
    let vals = [
        right.x, right.y, right.z, fwd.x, fwd.y, fwd.z, up.x, up.y, up.z, pos.x, pos.y, pos.z, fov,
    ];
    STAMP_SEQ.fetch_add(1, Ordering::AcqRel);
    for (i, &v) in vals.iter().enumerate() {
        STAMP_DATA[i].store(v.to_bits(), Ordering::Relaxed);
    }
    STAMP_SEQ.fetch_add(1, Ordering::Release);
    STAMP_VALID.store(true, Ordering::Release);
}

#[allow(dead_code)]
fn read_stamp_cache() -> Option<([f32; 3], [f32; 3], [f32; 3], [f32; 3], f32)> {
    if !STAMP_VALID.load(Ordering::Acquire) {
        return None;
    }
    let s0 = STAMP_SEQ.load(Ordering::Acquire);
    if (s0 & 1) != 0 {
        return None;
    }
    let mut vals = [0.0f32; 13];
    for (i, slot) in vals.iter_mut().enumerate() {
        *slot = f32::from_bits(STAMP_DATA[i].load(Ordering::Relaxed));
    }
    if STAMP_SEQ.load(Ordering::Acquire) != s0 {
        return None;
    }
    Some((
        [vals[0], vals[1], vals[2]],
        [vals[3], vals[4], vals[5]],
        [vals[6], vals[7], vals[8]],
        [vals[9], vals[10], vals[11]],
        vals[12],
    ))
}

#[inline]
pub fn is_installed() -> bool {
    HOOK1_INSTALLED.load(Ordering::Acquire) || HOOK2_INSTALLED.load(Ordering::Acquire)
}

/// Returns `true` when BOTH `S_CAM_FINAL_SET` and `S_CAM_TO_VIEW` are installed (no fighting
/// backing script camera is needed!).
#[inline]
pub fn has_dual_hooks_installed() -> bool {
    HOOK1_INSTALLED.load(Ordering::Acquire) && HOOK2_INSTALLED.load(Ordering::Acquire)
}

/// Returns `true` when either `S_CAM_FINAL_SET` or `S_CAM_TO_VIEW` is installed and actively
/// firing (heartbeat updated within the last `250 ms`).
#[inline]
pub fn is_firing(now_us: u64) -> bool {
    let h1 = HOOK1_INSTALLED.load(Ordering::Acquire) && {
        let t = LAST_HOOK1_US.load(Ordering::Acquire);
        t != 0 && now_us.saturating_sub(t) <= 250_000
    };
    let h2 = HOOK2_INSTALLED.load(Ordering::Acquire) && {
        let t = LAST_HOOK2_US.load(Ordering::Acquire);
        t != 0 && now_us.saturating_sub(t) <= 250_000
    };
    h1 || h2
}

/// Returns `true` when BOTH hooks are installed AND `S_CAM_TO_VIEW` is actively firing on every
/// display frame — guarantees NO backing script camera is needed!
#[inline]
pub fn has_direct_view_override(now_us: u64) -> bool {
    if !has_dual_hooks_installed() {
        return false;
    }
    let t2 = LAST_HOOK2_US.load(Ordering::Acquire);
    t2 != 0 && now_us.saturating_sub(t2) <= 250_000
}

pub fn publish_params(p: &FlightParams) {
    let flags = u32::from(p.invert_y)
        | (u32::from(p.mouse_look) << 1)
        | (u32::from(p.follow_player) << 2)
        | (u32::from(p.pad_combo_mask) << 16);
    PARAMS_SEQ.fetch_add(1, Ordering::AcqRel);
    P_MOVE_SPEED.store(p.move_speed.to_bits(), Ordering::Relaxed);
    P_SLOW_MULT.store(p.slow_mult.to_bits(), Ordering::Relaxed);
    P_FAST_MULT.store(p.fast_mult.to_bits(), Ordering::Relaxed);
    P_LOOK_SENS.store(p.look_sens.to_bits(), Ordering::Relaxed);
    P_MOUSE_SENS.store(p.mouse_sens.to_bits(), Ordering::Relaxed);
    P_SMOOTHING.store(p.smoothing.to_bits(), Ordering::Relaxed);
    P_DEADZONE.store(p.deadzone.to_bits(), Ordering::Relaxed);
    P_DEFAULT_FOV.store(p.default_fov.to_bits(), Ordering::Relaxed);
    P_FLAGS.store(flags, Ordering::Relaxed);
    PARAMS_SEQ.fetch_add(1, Ordering::Release);
}

#[allow(dead_code)]
fn read_params() -> Option<FlightParams> {
    let s0 = PARAMS_SEQ.load(Ordering::Acquire);
    if s0 == 0 || (s0 & 1) != 0 {
        return None;
    }
    let flags = P_FLAGS.load(Ordering::Relaxed);
    let out = FlightParams {
        move_speed: f32::from_bits(P_MOVE_SPEED.load(Ordering::Relaxed)),
        slow_mult: f32::from_bits(P_SLOW_MULT.load(Ordering::Relaxed)),
        fast_mult: f32::from_bits(P_FAST_MULT.load(Ordering::Relaxed)),
        look_sens: f32::from_bits(P_LOOK_SENS.load(Ordering::Relaxed)),
        mouse_sens: f32::from_bits(P_MOUSE_SENS.load(Ordering::Relaxed)),
        smoothing: f32::from_bits(P_SMOOTHING.load(Ordering::Relaxed)),
        deadzone: f32::from_bits(P_DEADZONE.load(Ordering::Relaxed)),
        default_fov: f32::from_bits(P_DEFAULT_FOV.load(Ordering::Relaxed)),
        invert_y: (flags & 1) != 0,
        mouse_look: (flags & 2) != 0,
        follow_player: (flags & 4) != 0,
        pad_combo_mask: (flags >> 16) as u16,
    };
    if PARAMS_SEQ.load(Ordering::Acquire) != s0 {
        return None;
    }
    Some(out)
}

pub fn publish_anchor(anchor: Option<Vec3>) {
    match anchor.filter(|a| a.is_finite()) {
        Some(a) => {
            ANCHOR_SEQ.fetch_add(1, Ordering::AcqRel);
            ANCHOR_X.store(a.x.to_bits(), Ordering::Relaxed);
            ANCHOR_Y.store(a.y.to_bits(), Ordering::Relaxed);
            ANCHOR_Z.store(a.z.to_bits(), Ordering::Relaxed);
            ANCHOR_VALID.store(true, Ordering::Relaxed);
            ANCHOR_SEQ.fetch_add(1, Ordering::Release);
        }
        None => {
            ANCHOR_VALID.store(false, Ordering::Release);
        }
    }
}

#[allow(dead_code)]
fn read_anchor() -> Option<Vec3> {
    if !ANCHOR_VALID.load(Ordering::Acquire) {
        return None;
    }
    let s0 = ANCHOR_SEQ.load(Ordering::Acquire);
    if (s0 & 1) != 0 {
        return None;
    }
    let v = Vec3::new(
        f32::from_bits(ANCHOR_X.load(Ordering::Relaxed)),
        f32::from_bits(ANCHOR_Y.load(Ordering::Relaxed)),
        f32::from_bits(ANCHOR_Z.load(Ordering::Relaxed)),
    );
    if ANCHOR_SEQ.load(Ordering::Acquire) != s0 || !v.is_finite() {
        return None;
    }
    Some(v)
}

pub fn set_menu_blocking(blocking: bool) {
    MENU_BLOCKING.store(blocking, Ordering::Relaxed);
}

pub fn request_reset_view() {
    RESET_REQ.store(true, Ordering::Release);
}

/// Activates both 60-240 Hz render hooks seeded cleanly from `pose` with fresh `session_gen`.
pub fn activate(pose: FreeCamPose, params: &FlightParams, anchor: Option<Vec3>, session_gen: u32) {
    publish_params(params);
    publish_anchor(anchor);
    SEED_SEQ.fetch_add(1, Ordering::AcqRel);
    SEED_PX.store(pose.position.x.to_bits(), Ordering::Relaxed);
    SEED_PY.store(pose.position.y.to_bits(), Ordering::Relaxed);
    SEED_PZ.store(pose.position.z.to_bits(), Ordering::Relaxed);
    SEED_PITCH.store(pose.rotation.pitch.to_bits(), Ordering::Relaxed);
    SEED_ROLL.store(pose.rotation.roll.to_bits(), Ordering::Relaxed);
    SEED_YAW.store(pose.rotation.yaw.to_bits(), Ordering::Relaxed);
    SEED_FOV.store(pose.fov.to_bits(), Ordering::Relaxed);
    SEED_GEN.store(session_gen.max(1), Ordering::Relaxed);
    SEED_SEQ.fetch_add(1, Ordering::Release);
    MIRROR_VALID.store(false, Ordering::Release);
    STAMP_VALID.store(false, Ordering::Release);
    LAST_STEP_US.store(0, Ordering::Relaxed);
    ACTIVE.store(true, Ordering::Release);
}

/// Immediately restores the 1-instruction atomic fast-path straight to the original / upstream hooks.
pub fn deactivate() {
    ACTIVE.store(false, Ordering::Release);
    MIRROR_VALID.store(false, Ordering::Release);
    STAMP_VALID.store(false, Ordering::Release);
    RESET_REQ.store(false, Ordering::Relaxed);
    LAST_STEP_US.store(0, Ordering::Relaxed);
}

/// Reads the latest pose mirrored by the 60-240 Hz render hooks.
pub fn read_mirrored_pose() -> Option<FreeCamPose> {
    if !MIRROR_VALID.load(Ordering::Acquire) {
        return None;
    }
    let s0 = MIRROR_SEQ.load(Ordering::Acquire);
    if (s0 & 1) != 0 {
        return None;
    }
    let pose = FreeCamPose {
        position: Vec3::new(
            f32::from_bits(MIRROR_PX.load(Ordering::Relaxed)),
            f32::from_bits(MIRROR_PY.load(Ordering::Relaxed)),
            f32::from_bits(MIRROR_PZ.load(Ordering::Relaxed)),
        ),
        rotation: Rotation {
            pitch: f32::from_bits(MIRROR_PITCH.load(Ordering::Relaxed)),
            roll: f32::from_bits(MIRROR_ROLL.load(Ordering::Relaxed)),
            yaw: f32::from_bits(MIRROR_YAW.load(Ordering::Relaxed)),
        },
        fov: f32::from_bits(MIRROR_FOV.load(Ordering::Relaxed)),
    };
    if MIRROR_SEQ.load(Ordering::Acquire) != s0 || !pose.is_finite() {
        return None;
    }
    Some(pose)
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod win {
    use super::*;
    use alloc::format;
    use alloc::string::String;
    use core::ffi::c_void;
    use core::sync::atomic::AtomicUsize;
    use viper_rt::hooks;
    use viper_rt::keys;
    use viper_rt::win32::{
        self, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_READWRITE,
    };

    use crate::input::{combine_freecam_input, read_full_pad_fast, take_mouse_deltas, KeyboardFlight};
    use crate::math::{FreeCamEngine, FreeCamInput};

    /// GTA VI 1.0.2.1 `S_CAM_FINAL_SET`: `mov rdx, rcx; lea rcx, [rip + &CV_FINAL]; jmp CV_COPY`.
    const RVA_CAM_FINAL_SET: u32 = 0x05DB_2BD0;
    const PROLOGUE_CAM_FINAL_SET: &[u8] = &[
        0x48, 0x89, 0xCA, 0x48, 0x8D, 0x0D, 0x66, 0xA3, 0x27, 0x04, 0xE9, 0xD1, 0xCC, 0x5F, 0xFF,
    ];
    /// Mid-function site where GTA VI hands `0x0A02_CF40` (`CV_FINAL_RVA`) to the renderer on EVERY
    /// display frame: `lea rdx, [rip+0x095ab431] ; mov rcx, rdi ; call 0x053AF8B0` (15 bytes -> `+15`).
    const RVA_CAM_TO_VIEW: u32 = 0x00A8_1B08;
    const PROLOGUE_CAM_TO_VIEW: &[u8] = &[
        0x48, 0x8D, 0x15, 0x31, 0xB4, 0x5A, 0x09, 0x48, 0x89, 0xF9, 0xE8, 0x99, 0xDD, 0x92, 0x04,
    ];
    const CV_FINAL_RVA: usize = 0x0A02_CF40;
    const CV_COPY_RVA: usize = 0x053A_F8B0;

    const PAGE_LEN: usize = 0x1000;
    const SLOT_LEN: usize = 64;

    static GAME_BASE: AtomicUsize = AtomicUsize::new(0);
    static CV_FINAL_ADDR: AtomicUsize = AtomicUsize::new(0);
    static CV_COPY_ADDR: AtomicUsize = AtomicUsize::new(0);
    static CAM_TO_VIEW_RESUME: AtomicUsize = AtomicUsize::new(0);

    /// `0` means first in chain on stock site; non-zero is the chained upstream hook target.
    static ORIG_CAM_FINAL_SET: AtomicUsize = AtomicUsize::new(0);
    static ORIG_CAM_TO_VIEW: AtomicUsize = AtomicUsize::new(0);

    // Serialized by `IN_CAM_STEP` across `S_CAM_FINAL_SET` and `S_CAM_TO_VIEW`.
    static mut RENDER_ENGINE: FreeCamEngine = FreeCamEngine::new();
    static mut LAST_SEED_GEN: u32 = 0;
    static mut LAST_PARAMS: FlightParams = FlightParams {
        move_speed: 8.0,
        slow_mult: 0.25,
        fast_mult: 3.5,
        look_sens: 1.0,
        mouse_sens: 1.0,
        smoothing: 0.35,
        deadzone: 0.15,
        default_fov: 50.0,
        invert_y: false,
        mouse_look: true,
        follow_player: false,
        pad_combo_mask: crate::config::DEFAULT_PAD_COMBO_MASK,
    };
    static mut PREV_RESET_DOWN: bool = false;

    fn alloc_near_page(target: usize) -> Result<usize, String> {
        let api = win32::api().ok_or_else(|| String::from("host Win32 APIs unavailable"))?;
        const GRANULE: usize = 0x1_0000;
        let above = (target.saturating_add(GRANULE - 1)) & !(GRANULE - 1);
        for k in 0..(1usize << 14) {
            for hint in [
                target.checked_sub(GRANULE + k * GRANULE),
                above.checked_add(k * GRANULE),
            ] {
                let Some(addr) = hint.filter(|&a| a >= 0x1_0000) else { continue };
                if addr.abs_diff(target) > 0x7000_0000 {
                    continue;
                }
                // SAFETY: probing unmapped VA space near `target` with hint address.
                let p = unsafe {
                    (api.virtual_alloc)(
                        addr as *const c_void,
                        PAGE_LEN,
                        MEM_RESERVE | MEM_COMMIT,
                        PAGE_READWRITE,
                    )
                };
                if !p.is_null() {
                    return Ok(p as usize);
                }
            }
        }
        Err(format!("no free relay page within 2 GiB of {target:#x}"))
    }

    fn read_seed() -> Option<(u32, FreeCamPose)> {
        let s0 = SEED_SEQ.load(Ordering::Acquire);
        if s0 == 0 || (s0 & 1) != 0 {
            return None;
        }
        let gen = SEED_GEN.load(Ordering::Relaxed);
        let pose = FreeCamPose {
            position: Vec3::new(
                f32::from_bits(SEED_PX.load(Ordering::Relaxed)),
                f32::from_bits(SEED_PY.load(Ordering::Relaxed)),
                f32::from_bits(SEED_PZ.load(Ordering::Relaxed)),
            ),
            rotation: Rotation {
                pitch: f32::from_bits(SEED_PITCH.load(Ordering::Relaxed)),
                roll: f32::from_bits(SEED_ROLL.load(Ordering::Relaxed)),
                yaw: f32::from_bits(SEED_YAW.load(Ordering::Relaxed)),
            },
            fov: f32::from_bits(SEED_FOV.load(Ordering::Relaxed)),
        };
        if SEED_SEQ.load(Ordering::Acquire) != s0 || !pose.is_finite() {
            return None;
        }
        Some((gen, pose))
    }

    fn publish_mirror(pose: FreeCamPose) {
        MIRROR_SEQ.fetch_add(1, Ordering::AcqRel);
        MIRROR_PX.store(pose.position.x.to_bits(), Ordering::Relaxed);
        MIRROR_PY.store(pose.position.y.to_bits(), Ordering::Relaxed);
        MIRROR_PZ.store(pose.position.z.to_bits(), Ordering::Relaxed);
        MIRROR_PITCH.store(pose.rotation.pitch.to_bits(), Ordering::Relaxed);
        MIRROR_ROLL.store(pose.rotation.roll.to_bits(), Ordering::Relaxed);
        MIRROR_YAW.store(pose.rotation.yaw.to_bits(), Ordering::Relaxed);
        MIRROR_FOV.store(pose.fov.to_bits(), Ordering::Relaxed);
        MIRROR_SEQ.fetch_add(1, Ordering::Release);
        MIRROR_VALID.store(true, Ordering::Release);
    }

    /// Thread-safe, zero-double-step Free Camera integrator & `0x0A02_CF40` writer shared by
    /// BOTH `S_CAM_FINAL_SET` (`0x05DB_2BD0`) and `S_CAM_TO_VIEW` (`0x00A8_1B08`).
    unsafe fn step_and_stamp_frame(final_frame: usize, now_us: u64, now_ms: u64) {
        if !ACTIVE.load(Ordering::Acquire) {
            return;
        }

        let prev_step = LAST_STEP_US.load(Ordering::Acquire);
        let need_step = prev_step == 0
            || now_us.saturating_sub(prev_step) >= MIN_STEP_GAP_US
            || !STAMP_VALID.load(Ordering::Acquire);

        if need_step
            && IN_CAM_STEP
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
        {
            if let Some(p) = read_params() {
                LAST_PARAMS = p;
            }
            let params = LAST_PARAMS;
            let anchor = read_anchor();
            let engine = &mut *core::ptr::addr_of_mut!(RENDER_ENGINE);

            if let Some((gen, seed_pose)) = read_seed() {
                if gen != LAST_SEED_GEN {
                    engine.seed(seed_pose, anchor, params.follow_player);
                    LAST_SEED_GEN = gen;
                    PREV_RESET_DOWN = false;
                }
            }

            if engine.is_seeded() {
                let prev_us = LAST_STEP_US.swap(now_us, Ordering::AcqRel);
                let gap_us = now_us.saturating_sub(prev_us);
                let dt = if prev_us == 0 || gap_us > 250_000 {
                    1.0 / 60.0
                } else {
                    (gap_us as f32 * 1e-6).clamp(0.0005, 0.05)
                };

                if RESET_REQ.swap(false, Ordering::AcqRel) {
                    engine.reset_roll_and_fov(params.default_fov);
                }

                let input = if MENU_BLOCKING.load(Ordering::Relaxed) {
                    let _ = take_mouse_deltas();
                    PREV_RESET_DOWN = false;
                    FreeCamInput::default()
                } else {
                    let table = keys::read_game_keyboard();
                    let kb = KeyboardFlight::from_game_keys(&table);
                    // Render thread uses 30 s disconnected-XInput backoff (zero 2 s HID stalls!).
                    let pad = read_full_pad_fast(now_ms, kb.any_flight_key(), false);
                    let mouse = take_mouse_deltas();
                    combine_freecam_input(
                        kb,
                        pad,
                        mouse,
                        &params,
                        &mut *core::ptr::addr_of_mut!(PREV_RESET_DOWN),
                    )
                };

                let pose = engine.step(input, &params, anchor, dt);
                if pose.is_finite() {
                    publish_mirror(pose);
                    let [right, fwd, up] = pose.basis();
                    write_stamp_cache(right, fwd, up, pose.position, pose.fov);
                }
            }

            IN_CAM_STEP.store(false, Ordering::Release);
        }

        let Some((right, fwd, up, pos, fov)) = read_stamp_cache() else {
            return;
        };

        let m = final_frame as *mut f32;
        let w = (m.add(15) as *const u32).read_unaligned();
        let ox = 32.0 * ((w & 0xFFFF) as i16 as f32);
        let oy = 32.0 * ((w >> 16) as i16 as f32);

        for i in 0..3 {
            m.add(i).write_unaligned(right[i]);
            m.add(4 + i).write_unaligned(fwd[i]);
            m.add(8 + i).write_unaligned(up[i]);
        }
        m.add(12).write_unaligned(pos[0] - ox);
        m.add(13).write_unaligned(pos[1] - oy);
        m.add(14).write_unaligned(pos[2]);
        m.add(20).write_unaligned(fov);
        let near = m.add(21).read_unaligned();
        if !near.is_finite() || near > 0.12 {
            m.add(21).write_unaligned(0.08);
        }
    }

    /// Chained `S_CAM_FINAL_SET` (`0x05DB_2BD0`) detour.
    unsafe extern "win64" fn hook_cam_final_set(src_frame: usize) {
        let orig = ORIG_CAM_FINAL_SET.load(Ordering::Acquire);
        let final_frame = CV_FINAL_ADDR.load(Ordering::Relaxed);
        if orig != 0 {
            let prev: unsafe extern "win64" fn(usize) = core::mem::transmute(orig);
            prev(src_frame);
        } else if final_frame != 0 {
            let copy_fn: unsafe extern "win64" fn(usize, usize) =
                core::mem::transmute(CV_COPY_ADDR.load(Ordering::Relaxed));
            copy_fn(final_frame, src_frame);
        }

        // 1-instruction atomic fast-path when Free Camera is OFF!
        if !ACTIVE.load(Ordering::Relaxed) {
            return;
        }
        if final_frame == 0 {
            return;
        }

        let now_us = viper_rt::sys::now_us();
        LAST_HOOK1_US.store(now_us, Ordering::Release);
        let now_ms = viper_rt::sys::now_ms();
        step_and_stamp_frame(final_frame, now_us, now_ms);
    }

    /// Rust callback invoked from `stub_cam_to_view` right before `CV_COPY(rdi, CV_FINAL)` on
    /// EVERY display frame while Free Camera is ON.
    unsafe extern "win64" fn on_cam_to_view() {
        let final_frame = CV_FINAL_ADDR.load(Ordering::Relaxed);
        if final_frame == 0 {
            return;
        }
        let now_us = viper_rt::sys::now_us();
        LAST_HOOK2_US.store(now_us, Ordering::Release);
        let now_ms = viper_rt::sys::now_ms();
        step_and_stamp_frame(final_frame, now_us, now_ms);
    }

    /// ABI-exact chained mid-function stub for `S_CAM_TO_VIEW` (`0x00A8_1B08`, 15 bytes):
    /// - When `ACTIVE == 0` (Free Camera OFF): jumps directly to `ORIG_CAM_TO_VIEW` if chained on
    ///   top of an earlier mod (e.g. Appearance Menu's Studio Camera), else runs the stock
    ///   `CV_COPY(rdi, CV_FINAL); jmp resume` with zero overhead!
    /// - When `ACTIVE == 1` (Free Camera ON): calls `on_cam_to_view()` with strict 16-byte Win64
    ///   stack alignment (`sub rsp, 0x20` / `add rsp, 0x20`) then executes `CV_COPY(rdi, CV_FINAL)`
    ///   and resumes cleanly at `0x00A8_1B08 + 15`.
    #[unsafe(naked)]
    unsafe extern "win64" fn stub_cam_to_view() {
        core::arch::naked_asm!(
            "movzx eax, byte ptr [rip + {active}]",
            "test al, al",
            "jnz 3f",
            "mov rax, qword ptr [rip + {orig}]",
            "test rax, rax",
            "jz 2f",
            "jmp rax",
            "3:",
            "sub rsp, 0x20",
            "call {cb}",
            "add rsp, 0x20",
            "2:",
            "mov rdx, qword ptr [rip + {cv_final}]",
            "mov rcx, rdi",
            "call qword ptr [rip + {cv_copy}]",
            "jmp qword ptr [rip + {resume}]",
            active = sym ACTIVE,
            orig = sym ORIG_CAM_TO_VIEW,
            cb = sym on_cam_to_view,
            cv_final = sym CV_FINAL_ADDR,
            cv_copy = sym CV_COPY_ADDR,
            resume = sym CAM_TO_VIEW_RESUME,
        );
    }

    /// Installs or chains a 15-byte site (`S_CAM_FINAL_SET` or `S_CAM_TO_VIEW`) via `E9`/`FF 25`.
    unsafe fn detour_or_chain_site(
        image_base: usize,
        image_size: usize,
        rva: u32,
        expected: &[u8],
        replacement: usize,
        orig_out: &AtomicUsize,
        use_ff25_on_fresh: bool,
    ) -> Result<&'static str, String> {
        let api = win32::api().ok_or_else(|| String::from("host Win32 APIs unavailable"))?;
        let end = (rva as usize)
            .checked_add(expected.len())
            .ok_or_else(|| String::from("RVA overflow"))?;
        if end > image_size {
            return Err(format!("RVA {rva:#x} outside image"));
        }
        let target = image_base + rva as usize;
        let cur = core::slice::from_raw_parts(target as *const u8, expected.len());
        let kind = classify_entry_bytes(cur, expected, target);

        match kind {
            EntryKind::ChainedE9(prev_dest) => {
                let page = alloc_near_page(target)?;
                let relay_stub = encode_ff25(replacement);
                let new_e9 = encode_e9(target, page)
                    .ok_or_else(|| format!("relay {page:#x} out of rel32 range of {target:#x}"))?;
                core::ptr::copy_nonoverlapping(relay_stub.as_ptr(), page as *mut u8, relay_stub.len());
                let mut unused = 0u32;
                if (api.virtual_protect)(page as *const c_void, PAGE_LEN, PAGE_EXECUTE_READ, &mut unused) == 0 {
                    return Err(String::from("VirtualProtect(RX relay) failed"));
                }
                (api.flush_instruction_cache)((api.get_current_process)(), page as *const c_void, SLOT_LEN);

                orig_out.store(prev_dest, Ordering::Release);

                let mut old_t = 0u32;
                if (api.virtual_protect)(target as *const c_void, 5, PAGE_EXECUTE_READWRITE, &mut old_t) == 0 {
                    return Err(String::from("VirtualProtect(RWX chain-e9) failed"));
                }
                core::ptr::copy_nonoverlapping(new_e9[1..5].as_ptr(), (target + 1) as *mut u8, 4);
                (api.virtual_protect)(target as *const c_void, 5, old_t, &mut unused);
                (api.flush_instruction_cache)((api.get_current_process)(), target as *const c_void, 5);
                Ok("chained-e9")
            }
            EntryKind::ChainedFf25(prev_dest) => {
                orig_out.store(prev_dest, Ordering::Release);
                let mut old_t = 0u32;
                if (api.virtual_protect)((target + 6) as *const c_void, 8, PAGE_EXECUTE_READWRITE, &mut old_t) == 0 {
                    return Err(String::from("VirtualProtect(RWX chain-ff25) failed"));
                }
                let bytes = (replacement as u64).to_le_bytes();
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), (target + 6) as *mut u8, 8);
                let mut unused = 0u32;
                (api.virtual_protect)((target + 6) as *const c_void, 8, old_t, &mut unused);
                (api.flush_instruction_cache)((api.get_current_process)(), target as *const c_void, 14);
                Ok("chained-ff25")
            }
            EntryKind::Fresh => {
                orig_out.store(0, Ordering::Release);
                let mut unused = 0u32;
                if use_ff25_on_fresh && expected.len() >= 14 {
                    let ff25 = encode_ff25(replacement);
                    let mut old_t = 0u32;
                    if (api.virtual_protect)(target as *const c_void, expected.len(), PAGE_EXECUTE_READWRITE, &mut old_t) == 0 {
                        return Err(String::from("VirtualProtect(RWX fresh-ff25) failed"));
                    }
                    let entry = core::slice::from_raw_parts_mut(target as *mut u8, expected.len());
                    entry[0..14].copy_from_slice(&ff25);
                    entry[14..].fill(0x90);
                    (api.virtual_protect)(target as *const c_void, expected.len(), old_t, &mut unused);
                    (api.flush_instruction_cache)((api.get_current_process)(), target as *const c_void, expected.len());
                    Ok("fresh-ff25")
                } else {
                    let page = alloc_near_page(target)?;
                    let relay_stub = encode_ff25(replacement);
                    let entry_e9 = encode_e9(target, page)
                        .ok_or_else(|| format!("relay {page:#x} out of rel32 range of {target:#x}"))?;
                    core::ptr::copy_nonoverlapping(relay_stub.as_ptr(), page as *mut u8, relay_stub.len());
                    if (api.virtual_protect)(page as *const c_void, PAGE_LEN, PAGE_EXECUTE_READ, &mut unused) == 0 {
                        return Err(String::from("VirtualProtect(RX relay) failed"));
                    }
                    (api.flush_instruction_cache)((api.get_current_process)(), page as *const c_void, SLOT_LEN);

                    let mut old_t = 0u32;
                    if (api.virtual_protect)(target as *const c_void, expected.len(), PAGE_EXECUTE_READWRITE, &mut old_t) == 0 {
                        return Err(String::from("VirtualProtect(RWX fresh-e9) failed"));
                    }
                    let entry = core::slice::from_raw_parts_mut(target as *mut u8, expected.len());
                    entry[0..5].copy_from_slice(&entry_e9);
                    entry[5..].fill(0x90);
                    (api.virtual_protect)(target as *const c_void, expected.len(), old_t, &mut unused);
                    (api.flush_instruction_cache)((api.get_current_process)(), target as *const c_void, expected.len());
                    Ok("fresh-e9")
                }
            }
            EntryKind::Mismatch => Err(format!("prologue mismatch at {rva:#x} ({:02X?})", &cur[..8])),
        }
    }

    pub fn install() {
        if HOOK1_INSTALLED.load(Ordering::Acquire) && HOOK2_INSTALLED.load(Ordering::Acquire) {
            return;
        }
        let base = hooks::game_base();
        let size = hooks::game_size();
        if base == 0 || size == 0 {
            return;
        }
        GAME_BASE.store(base, Ordering::Release);
        CV_FINAL_ADDR.store(base + CV_FINAL_RVA, Ordering::Release);
        CV_COPY_ADDR.store(base + CV_COPY_RVA, Ordering::Release);
        CAM_TO_VIEW_RESUME.store(
            base + RVA_CAM_TO_VIEW as usize + PROLOGUE_CAM_TO_VIEW.len(),
            Ordering::Release,
        );

        let m1 = if !HOOK1_INSTALLED.load(Ordering::Acquire) {
            match unsafe {
                detour_or_chain_site(
                    base,
                    size,
                    RVA_CAM_FINAL_SET,
                    PROLOGUE_CAM_FINAL_SET,
                    hook_cam_final_set as *const c_void as usize,
                    &ORIG_CAM_FINAL_SET,
                    false,
                )
            } {
                Ok(mode) => {
                    HOOK1_INSTALLED.store(true, Ordering::Release);
                    mode
                }
                Err(e) => {
                    viper::log!("free-camera: S_CAM_FINAL_SET skipped ({e})");
                    "skipped"
                }
            }
        } else {
            "already"
        };

        let m2 = if !HOOK2_INSTALLED.load(Ordering::Acquire) {
            match unsafe {
                detour_or_chain_site(
                    base,
                    size,
                    RVA_CAM_TO_VIEW,
                    PROLOGUE_CAM_TO_VIEW,
                    stub_cam_to_view as *const () as usize,
                    &ORIG_CAM_TO_VIEW,
                    true,
                )
            } {
                Ok(mode) => {
                    HOOK2_INSTALLED.store(true, Ordering::Release);
                    mode
                }
                Err(e) => {
                    viper::log!("free-camera: S_CAM_TO_VIEW skipped ({e})");
                    "skipped"
                }
            }
        } else {
            "already"
        };

        viper::log!(
            "free-camera: dual 60-240 Hz render hooks ready (S_CAM_FINAL_SET={m1}, S_CAM_TO_VIEW={m2})"
        );
    }

    pub fn shutdown() {
        deactivate();
        HOOK1_INSTALLED.store(false, Ordering::Release);
        HOOK2_INSTALLED.store(false, Ordering::Release);
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
mod win {
    pub fn install() {}
    pub fn shutdown() {
        super::deactivate();
    }
}

pub fn install() {
    win::install();
}

pub fn shutdown() {
    win::shutdown();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_entry_bytes_handles_fresh_chained_e9_chained_ff25_and_mismatch() {
        const STOCK_FINAL_SET: [u8; 15] = [
            0x48, 0x89, 0xCA, 0x48, 0x8D, 0x0D, 0x66, 0xA3, 0x27, 0x04, 0xE9, 0xD1, 0xCC, 0x5F, 0xFF,
        ];
        const STOCK_TO_VIEW: [u8; 15] = [
            0x48, 0x8D, 0x15, 0x31, 0xB4, 0x5A, 0x09, 0x48, 0x89, 0xF9, 0xE8, 0x99, 0xDD, 0x92, 0x04,
        ];
        let target1 = 0x1_45DB_2BD0usize;
        let target2 = 0x1_40A8_1B08usize;

        assert_eq!(classify_entry_bytes(&STOCK_FINAL_SET, &STOCK_FINAL_SET, target1), EntryKind::Fresh);
        assert_eq!(classify_entry_bytes(&STOCK_TO_VIEW, &STOCK_TO_VIEW, target2), EntryKind::Fresh);

        let dest_e9 = 0x1_4600_0000usize;
        let e9 = encode_e9(target1, dest_e9).expect("in rel32 range");
        let mut buf_e9 = [0x90u8; 15];
        buf_e9[..5].copy_from_slice(&e9);
        assert_eq!(classify_entry_bytes(&buf_e9, &STOCK_FINAL_SET, target1), EntryKind::ChainedE9(dest_e9));

        // Appearance Menu beta.50 patches S_CAM_TO_VIEW with 14-byte FF 25 + 1 NOP!
        let dest_ff25 = 0x7FF8_1234_5678usize;
        let ff25 = encode_ff25(dest_ff25);
        let mut buf_ff25 = [0x90u8; 15];
        buf_ff25[..14].copy_from_slice(&ff25);
        assert_eq!(classify_entry_bytes(&buf_ff25, &STOCK_TO_VIEW, target2), EntryKind::ChainedFf25(dest_ff25));

        let bogus = [0xCCu8; 15];
        assert_eq!(classify_entry_bytes(&bogus, &STOCK_TO_VIEW, target2), EntryKind::Mismatch);
    }

    #[test]
    fn seqlock_params_anchor_and_stamp_cache_roundtrip_cleanly() {
        let params = FlightParams {
            move_speed: 19.5,
            slow_mult: 0.2,
            fast_mult: 6.0,
            look_sens: 1.4,
            mouse_sens: 0.9,
            smoothing: 0.45,
            deadzone: 0.18,
            default_fov: 60.0,
            invert_y: true,
            mouse_look: false,
            follow_player: true,
            pad_combo_mask: viper_rt::pad::BTN_LB | viper_rt::pad::BTN_DPAD_UP,
        };
        publish_params(&params);
        assert_eq!(read_params(), Some(params));

        let anchor = Vec3::new(123.5, -456.25, 18.75);
        publish_anchor(Some(anchor));
        assert_eq!(read_anchor(), Some(anchor));
        publish_anchor(None);
        assert_eq!(read_anchor(), None);

        write_stamp_cache(
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(-5355.5, 3485.7, 67.2),
            55.0,
        );
        let (r, f, u, p, fov) = read_stamp_cache().expect("stamp cache valid");
        assert_eq!(r, [1.0, 0.0, 0.0]);
        assert_eq!(f, [0.0, 1.0, 0.0]);
        assert_eq!(u, [0.0, 0.0, 1.0]);
        assert!((p[0] + 5355.5).abs() < 1e-3);
        assert!((fov - 55.0).abs() < 1e-5);
    }
}
