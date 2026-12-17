//! Zero-stutter unified controller input (DualSense / DualSense Edge `PAD_DEVICES` + `GameInput`
//! + Xbox `XInput` with 2 s disconnected-slot backoff), keyboard flight controls, and optional
//! raw `WM_INPUT` mouse look + wheel capture.

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

use viper::Key;
use viper_rt::keys::{KeyState, KeyTable};
use viper_rt::pad;

use crate::config::FlightParams;
use crate::math::{
    apply_deadzone, apply_trigger_deadzone, cubic_stick, finite_trigger, finite_unit, FreeCamInput,
    TRIGGER_DEADZONE,
};

/// `f32 x2` analog triggers (`left_trigger`, `right_trigger` in `0.0..=1.0`) on each GTA VI
/// `PAD_DEVICES` slot (`0x0439_EEF0`: `vmovss [rdi + idx*4 + 0x48], xmm0`).
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const PAD_DEVICE_TRIGGERS: usize = 0x48;

// Win32 virtual keys for punctuation & modifiers not always present in `KeyTable`.
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12; // Alt
const VK_SHIFT: i32 = 0x10;
const VK_SPACE: i32 = 0x20;
const VK_OEM_PLUS: i32 = 0xBB; // '=' / '+'
const VK_OEM_COMMA: i32 = 0xBC; // ','
const VK_OEM_MINUS: i32 = 0xBD; // '-'
const VK_OEM_PERIOD: i32 = 0xBE; // '.'
const VK_ADD: i32 = 0x6B; // Numpad +
const VK_SUBTRACT: i32 = 0x6D; // Numpad -

/// Unified snapshot across Xbox XInput, DualSense GameInput, VIper bus, and GTA VI `PAD_DEVICES`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FullPad {
    pub connected: bool,
    pub buttons: u16,
    pub lx: f32,
    pub ly: f32,
    pub rx: f32,
    pub ry: f32,
    pub lt: f32,
    pub rt: f32,
}

#[inline]
fn stronger_f32(a: f32, b: f32) -> f32 {
    if b.abs() > a.abs() { b } else { a }
}

pub fn merge_pad(a: FullPad, b: FullPad) -> FullPad {
    FullPad {
        connected: a.connected || b.connected,
        buttons: a.buttons | b.buttons,
        lx: stronger_f32(a.lx, b.lx),
        ly: stronger_f32(a.ly, b.ly),
        rx: stronger_f32(a.rx, b.rx),
        ry: stronger_f32(a.ry, b.ry),
        lt: a.lt.max(b.lt),
        rt: a.rt.max(b.rt),
    }
}

/// Snapshot of keyboard flight keys (abstracted for clean unit testing).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyboardFlight {
    pub forward: bool,   // W
    pub back: bool,      // S
    pub left: bool,      // A
    pub right: bool,     // D
    pub up: bool,        // Space or E
    pub down: bool,      // Ctrl or Q
    pub slow: bool,      // Alt
    pub fast: bool,      // Shift
    pub roll_left: bool, // ,
    pub roll_right: bool,// .
    pub zoom_in: bool,   // + / = / Numpad+
    pub zoom_out: bool,  // - / Numpad-
    pub reset: bool,     // R
}

impl KeyboardFlight {
    /// Whether any keyboard movement/flight key is down (used ONLY to suppress LARP's fake
    /// keyboard-to-pad `PAD_DEVICES` analog mirror — never silences real hardware pads!).
    pub const fn any_flight_key(&self) -> bool {
        self.forward
            || self.back
            || self.left
            || self.right
            || self.up
            || self.down
            || self.roll_left
            || self.roll_right
            || self.zoom_in
            || self.zoom_out
    }

    pub fn from_game_keys(table: &KeyTable) -> Self {
        let down = |k: Key| table.is_down(k);
        let vk = |code: i32| viper_rt::win32::async_key_down(code);
        Self {
            forward: down(Key::W),
            back: down(Key::S),
            left: down(Key::A),
            right: down(Key::D),
            up: down(Key::E) || down(Key::Space) || vk(VK_SPACE),
            down: down(Key::Q) || down(Key::Ctrl) || vk(VK_CONTROL),
            slow: down(Key::Alt) || vk(VK_MENU),
            fast: down(Key::Shift) || vk(VK_SHIFT),
            roll_left: vk(VK_OEM_COMMA),
            roll_right: vk(VK_OEM_PERIOD),
            zoom_in: down(Key::NumpadAdd) || vk(VK_OEM_PLUS) || vk(VK_ADD),
            zoom_out: down(Key::NumpadSubtract) || vk(VK_OEM_MINUS) || vk(VK_SUBTRACT),
            reset: down(Key::R),
        }
    }
}

/// Reads GTA VI's own `PAD_DEVICES` array (native DualSense under LARP/GameInput, Xbox, etc.)
/// even while `controls::disable_all_for` suppresses gameplay actions.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
fn read_game_device_full(include_analog: bool) -> FullPad {
    use viper_rt::layout::game as g;
    if !viper_rt::link::is_linked() {
        return FullPad::default();
    }
    let vtable = viper_rt::link::game_addr(g::PAD_DEVICE_VTABLE);
    let mut out = FullPad::default();
    for i in 0..g::PAD_DEVICE_COUNT {
        let dev = viper_rt::link::game_addr(g::PAD_DEVICES) + i * g::PAD_DEVICE_STRIDE;
        // SAFETY: static `PAD_DEVICES` array in linked GTA VI image, guarded by vtable check.
        unsafe {
            use core::ptr::read_volatile as rd;
            if rd(dev as *const usize) != vtable {
                continue;
            }
            if rd((dev + g::PAD_DEVICE_CONNECTED) as *const u8) != 1 {
                continue;
            }
            let raw_btns = rd((dev + g::PAD_DEVICE_BUTTONS) as *const u32);
            let buttons = pad::device_to_xinput(raw_btns);
            let (lx, ly, rx, ry, lt, rt) = if include_analog {
                let lt = finite_trigger(rd((dev + PAD_DEVICE_TRIGGERS) as *const f32));
                let rt = finite_trigger(rd((dev + PAD_DEVICE_TRIGGERS + 4) as *const f32));
                let lx = finite_unit(rd((dev + g::PAD_DEVICE_STICKS) as *const f32));
                // GTA VI negates stick Y when writing PAD_DEVICE_STICKS.
                let ly = finite_unit(-rd((dev + g::PAD_DEVICE_STICKS + 4) as *const f32));
                let rx = finite_unit(rd((dev + g::PAD_DEVICE_STICKS + 8) as *const f32));
                let ry = finite_unit(-rd((dev + g::PAD_DEVICE_STICKS + 12) as *const f32));
                (lx, ly, rx, ry, lt, rt)
            } else {
                (0.0, 0.0, 0.0, 0.0, 0.0, 0.0)
            };
            out = merge_pad(
                out,
                FullPad {
                    connected: true,
                    buttons,
                    lx,
                    ly,
                    rx,
                    ry,
                    lt,
                    rt,
                },
            );
        }
    }
    out
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn read_game_device_full(_include_analog: bool) -> FullPad {
    FullPad::default()
}

/// Bitmask of XInput slots `0..4` that answered connected on the last probe.
/// Polling disconnected XInput slots on Windows 11 causes synchronous kernel HID re-enumeration
/// stalls (0.5-3 ms/slot = up to 12 ms stutter for DualSense Edge users!).
/// Connected slots poll at full 60-240 Hz; disconnected slots re-probe every 30 s on the render
/// thread (zero 2 s stutter spikes!) and every 2 s on the script thread for fast hot-plug.
static XINPUT_CONNECTED_MASK: AtomicU32 = AtomicU32::new(0);
static XINPUT_LAST_PROBE_MS: AtomicU64 = AtomicU64::new(0);
static GAMEINPUT_MISS_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

#[inline]
fn poll_xinput_and_gameinput_fast(
    now_ms: u64,
    mut out: FullPad,
    allow_fast_reprobe: bool,
) -> FullPad {
    if viper_rt::win32::focused_window().is_some() {
        let probe_period = if allow_fast_reprobe { 2_000 } else { 30_000 };
        let last_probe = XINPUT_LAST_PROBE_MS.load(Ordering::Relaxed);
        let probe_all = last_probe == 0 || now_ms.saturating_sub(last_probe) >= probe_period;
        let mask = if probe_all {
            XINPUT_LAST_PROBE_MS.store(now_ms.max(1), Ordering::Relaxed);
            0xFu32
        } else {
            XINPUT_CONNECTED_MASK.load(Ordering::Relaxed)
        };
        if mask != 0 {
            let mut next_mask = XINPUT_CONNECTED_MASK.load(Ordering::Relaxed);
            for user_index in 0..4u32 {
                let bit = 1u32 << user_index;
                if (mask & bit) == 0 {
                    continue;
                }
                if let Some(st) = viper_rt::win32::xinput_get_state(user_index) {
                    next_mask |= bit;
                    let gp = st.gamepad;
                    out = merge_pad(
                        out,
                        FullPad {
                            connected: true,
                            buttons: gp.buttons,
                            lx: finite_unit(f32::from(gp.thumb_lx) / 32767.0),
                            ly: finite_unit(f32::from(gp.thumb_ly) / 32767.0),
                            rx: finite_unit(f32::from(gp.thumb_rx) / 32767.0),
                            ry: finite_unit(f32::from(gp.thumb_ry) / 32767.0),
                            lt: finite_trigger(f32::from(gp.left_trigger) / 255.0),
                            rt: finite_trigger(f32::from(gp.right_trigger) / 255.0),
                        },
                    );
                } else {
                    next_mask &= !bit;
                }
            }
            XINPUT_CONNECTED_MASK.store(next_mask, Ordering::Relaxed);
        }
        if let Some(bus_btns) = viper_rt::bus::recent_raw_pad_buttons(now_ms) {
            if bus_btns != 0 {
                out.connected = true;
                out.buttons |= bus_btns;
            }
        }
    }
    if now_ms >= GAMEINPUT_MISS_UNTIL_MS.load(Ordering::Relaxed) {
        if let Some(gi) = viper_rt::pad::read_gameinput() {
            out = merge_pad(
                out,
                FullPad {
                    connected: true,
                    buttons: pad::gameinput_to_xinput(gi.buttons),
                    lx: finite_unit(gi.left_x),
                    ly: finite_unit(gi.left_y),
                    rx: finite_unit(gi.right_x),
                    ry: finite_unit(gi.right_y),
                    lt: finite_trigger(gi.left_trigger),
                    rt: finite_trigger(gi.right_trigger),
                },
            );
        } else {
            GAMEINPUT_MISS_UNTIL_MS.store(now_ms.saturating_add(30_000), Ordering::Relaxed);
        }
    }
    out
}

/// Fast zero-stutter controller read combining `PAD_DEVICES`, `GameInput`, `XInput`
/// (with 30 s render-thread / 2 s script-thread disconnected-slot backoff), and VIper bus buttons.
pub fn read_full_pad_fast(
    now_ms: u64,
    keyboard_flight_busy: bool,
    allow_fast_reprobe: bool,
) -> FullPad {
    let dev = read_game_device_full(!keyboard_flight_busy);
    poll_xinput_and_gameinput_fast(now_ms, dev, allow_fast_reprobe)
}

/// Combines keyboard flight state, DualSense/Xbox `FullPad`, raw mouse deltas, and edge-tracked
/// reset button state into a single [`FreeCamInput`].
pub fn combine_freecam_input(
    kb: KeyboardFlight,
    p: FullPad,
    mouse: (f32, f32, i32),
    params: &FlightParams,
    prev_reset_down: &mut bool,
) -> FreeCamInput {
    let b = |a: bool, c: bool| f32::from(u8::from(c)) - f32::from(u8::from(a));

    let kb_right = b(kb.left, kb.right);
    let kb_fwd = b(kb.back, kb.forward);
    let kb_up = b(kb.down, kb.up);
    let kb_roll = b(kb.roll_left, kb.roll_right);
    let kb_fov = b(kb.zoom_in, kb.zoom_out);

    let pad_lx = cubic_stick(apply_deadzone(p.lx, params.deadzone));
    let pad_ly = cubic_stick(apply_deadzone(p.ly, params.deadzone));
    let pad_rx = cubic_stick(apply_deadzone(p.rx, params.deadzone));
    let pad_ry = cubic_stick(apply_deadzone(p.ry, params.deadzone));
    let pad_lt = apply_trigger_deadzone(p.lt, TRIGGER_DEADZONE);
    let pad_rt = apply_trigger_deadzone(p.rt, TRIGGER_DEADZONE);

    let dpad_up = (p.buttons & pad::BTN_DPAD_UP) != 0;
    let dpad_down = (p.buttons & pad::BTN_DPAD_DOWN) != 0;
    let dpad_left = (p.buttons & pad::BTN_DPAD_LEFT) != 0;
    let dpad_right = (p.buttons & pad::BTN_DPAD_RIGHT) != 0;
    let pad_slow = (p.buttons & pad::BTN_LB) != 0;
    let pad_fast = (p.buttons & pad::BTN_RB) != 0;

    // Hold D-Pad Up + Right Stick Y -> Smooth FOV Zoom (push up = zoom in / narrower FOV)!
    // Guard against interfering with a toggle combo containing D-Pad Up (e.g. LB + Up).
    let dpad_up_in_combo = (params.pad_combo_mask & pad::BTN_DPAD_UP) != 0
        && (p.buttons & (params.pad_combo_mask & !pad::BTN_DPAD_UP)) != 0;
    let fov_zoom_chord = dpad_up && !dpad_up_in_combo;

    let (look_pitch_rate, pad_fov_rate) = if fov_zoom_chord {
        (0.0, -pad_ry)
    } else {
        (pad_ry, 0.0)
    };

    let pad_roll = b(dpad_left, dpad_right);

    // Guard D-Pad Down reset when D-Pad Down is part of the user's toggle combo (e.g. RB + Down).
    let dpad_down_in_combo = (params.pad_combo_mask & pad::BTN_DPAD_DOWN) != 0
        && (p.buttons & (params.pad_combo_mask & !pad::BTN_DPAD_DOWN)) != 0;
    let reset_down = kb.reset || (dpad_down && !dpad_down_in_combo);
    let reset_edge = reset_down && !*prev_reset_down;
    *prev_reset_down = reset_down;

    FreeCamInput {
        move_right: (kb_right + pad_lx).clamp(-1.0, 1.0),
        move_forward: (kb_fwd + pad_ly).clamp(-1.0, 1.0),
        move_up: (kb_up + (pad_rt - pad_lt)).clamp(-1.0, 1.0),
        look_yaw_rate: pad_rx,
        look_pitch_rate,
        mouse_dx: if params.mouse_look { mouse.0 } else { 0.0 },
        mouse_dy: if params.mouse_look { mouse.1 } else { 0.0 },
        roll_rate: (kb_roll + pad_roll).clamp(-1.0, 1.0),
        fov_rate: (kb_fov + pad_fov_rate).clamp(-1.0, 1.0),
        fov_wheel_steps: if params.mouse_look { mouse.2 } else { 0 },
        slow_held: kb.slow || pad_slow,
        fast_held: kb.fast || pad_fast,
        reset_edge,
    }
}

// =================================================================================================
// Lightweight Optional Raw Mouse (`WM_INPUT` + `WM_MOUSEWHEEL`) WndProc Capture
// 1-instruction atomic fast-path passthrough whenever Free Camera is OFF, mouse_look is OFF,
// or any VIper mod menu is blocking!
// =================================================================================================

static MOUSE_CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);
static MOUSE_DX_ACCUM: AtomicI32 = AtomicI32::new(0);
static MOUSE_DY_ACCUM: AtomicI32 = AtomicI32::new(0);
static MOUSE_WHEEL_ACCUM: AtomicI32 = AtomicI32::new(0);
static LAST_RAW_WHEEL_MS: AtomicU64 = AtomicU64::new(0);

/// Enables or disables raw mouse delta & wheel capture for Free Camera.
pub fn set_mouse_capture(active: bool) {
    let prev = MOUSE_CAPTURE_ACTIVE.swap(active, Ordering::AcqRel);
    if active && !prev {
        // Clear any stale deltas before activating and ensure WndProc is lazily subclassed.
        MOUSE_DX_ACCUM.store(0, Ordering::Relaxed);
        MOUSE_DY_ACCUM.store(0, Ordering::Relaxed);
        MOUSE_WHEEL_ACCUM.store(0, Ordering::Relaxed);
        mouse_win::ensure_hooked();
    } else if !active && prev {
        MOUSE_DX_ACCUM.store(0, Ordering::Relaxed);
        MOUSE_DY_ACCUM.store(0, Ordering::Relaxed);
        MOUSE_WHEEL_ACCUM.store(0, Ordering::Relaxed);
    }
}

/// Drains accumulated raw mouse `(dx, dy, wheel_steps)` lock-free on the render or script frame.
#[inline]
pub fn take_mouse_deltas() -> (f32, f32, i32) {
    let dx = MOUSE_DX_ACCUM.swap(0, Ordering::Relaxed) as f32;
    let dy = MOUSE_DY_ACCUM.swap(0, Ordering::Relaxed) as f32;
    let wheel = MOUSE_WHEEL_ACCUM.swap(0, Ordering::Relaxed);
    (dx, dy, wheel)
}

/// Releases mouse capture and restores `GWLP_WNDPROC` if we are still at the top of the chain.
pub fn shutdown_mouse_capture() {
    MOUSE_CAPTURE_ACTIVE.store(false, Ordering::Release);
    mouse_win::unhook_if_top();
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod mouse_win {
    use super::*;
    use core::ffi::c_void;
    use core::sync::atomic::{AtomicIsize, AtomicUsize};
    use viper_rt::win32::{self, Hwnd, GWLP_WNDPROC, WM_MOUSEWHEEL};

    const WM_INPUT: u32 = 0x00FF;
    const RID_INPUT: u32 = 0x1000_0003;
    const RIM_TYPEMOUSE: u32 = 0;
    const RIDEV_INPUTSINK: u32 = 0x0000_0100;
    const MOUSE_MOVE_ABSOLUTE: u16 = 0x0001;
    const RI_MOUSE_WHEEL: u16 = 0x0400;

    #[repr(C)]
    struct RawInputDevice {
        usage_page: u16,
        usage: u16,
        flags: u32,
        target: Hwnd,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RawInputHeader {
        kind: u32,
        size: u32,
        device: usize,
        wparam: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RawMouse {
        flags: u16,
        _pad: u16,
        button_flags: u16,
        button_data: u16,
        raw_buttons: u32,
        last_x: i32,
        last_y: i32,
        extra: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RawInputMouse {
        header: RawInputHeader,
        mouse: RawMouse,
    }

    type FnRegisterRawInputDevices = unsafe extern "system" fn(*const RawInputDevice, u32, u32) -> i32;
    type FnGetRawInputData = unsafe extern "system" fn(isize, u32, *mut c_void, *mut u32, u32) -> u32;

    static HOOKED_HWND: AtomicIsize = AtomicIsize::new(0);
    static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
    static FN_REGISTER_RAW: AtomicUsize = AtomicUsize::new(0);
    static FN_GET_RAW_DATA: AtomicUsize = AtomicUsize::new(0);
    static RAW_REGISTERED: AtomicBool = AtomicBool::new(false);

    fn resolve_raw_input() {
        if FN_GET_RAW_DATA.load(Ordering::Acquire) != 0 {
            return;
        }
        unsafe {
            if let Some(p) = win32::resolve_proc("user32.dll", "RegisterRawInputDevices") {
                FN_REGISTER_RAW.store(p as usize, Ordering::Release);
            }
            if let Some(p) = win32::resolve_proc("user32.dll", "GetRawInputData") {
                FN_GET_RAW_DATA.store(p as usize, Ordering::Release);
            }
        }
    }

    unsafe fn register_raw_mouse(hwnd: Hwnd) {
        if RAW_REGISTERED.load(Ordering::Acquire) {
            return;
        }
        let f = FN_REGISTER_RAW.load(Ordering::Acquire);
        if f == 0 {
            return;
        }
        let reg: FnRegisterRawInputDevices = core::mem::transmute(f);
        let dev = RawInputDevice {
            usage_page: 0x01,
            usage: 0x02,
            flags: RIDEV_INPUTSINK,
            target: hwnd,
        };
        if reg(&dev, 1, core::mem::size_of::<RawInputDevice>() as u32) != 0 {
            RAW_REGISTERED.store(true, Ordering::Release);
        }
    }

    #[inline]
    fn wheel_delta_to_steps(delta: i16) -> i32 {
        if delta > 0 {
            (i32::from(delta) + 60) / 120
        } else if delta < 0 {
            (i32::from(delta) - 60) / 120
        } else {
            0
        }
    }

    unsafe fn handle_raw_input(lparam: isize) -> bool {
        let f = FN_GET_RAW_DATA.load(Ordering::Acquire);
        if f == 0 {
            return false;
        }
        let get_raw: FnGetRawInputData = core::mem::transmute(f);
        let mut buf = [0u8; 64];
        let mut size = buf.len() as u32;
        let got = get_raw(
            lparam,
            RID_INPUT,
            buf.as_mut_ptr().cast(),
            &mut size,
            core::mem::size_of::<RawInputHeader>() as u32,
        );
        if got == u32::MAX || (got as usize) < core::mem::size_of::<RawInputMouse>() {
            return false;
        }
        let raw = core::ptr::read_unaligned(buf.as_ptr() as *const RawInputMouse);
        if raw.header.kind != RIM_TYPEMOUSE {
            return false;
        }
        let m = raw.mouse;
        if (m.flags & MOUSE_MOVE_ABSOLUTE) == 0 {
            if m.last_x != 0 {
                MOUSE_DX_ACCUM.fetch_add(m.last_x, Ordering::Relaxed);
            }
            if m.last_y != 0 {
                MOUSE_DY_ACCUM.fetch_add(m.last_y, Ordering::Relaxed);
            }
        }
        if (m.button_flags & RI_MOUSE_WHEEL) != 0 {
            let steps = wheel_delta_to_steps(m.button_data as i16);
            if steps != 0 {
                MOUSE_WHEEL_ACCUM.fetch_add(steps, Ordering::Relaxed);
                LAST_RAW_WHEEL_MS.store(viper_rt::sys::now_ms(), Ordering::Relaxed);
            }
        }
        true
    }

    unsafe extern "system" fn freecam_wndproc(
        hwnd: Hwnd,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        let orig = ORIG_WNDPROC.load(Ordering::Acquire);
        // 1-instruction atomic fast-path when Free Camera mouse capture is OFF!
        if !MOUSE_CAPTURE_ACTIVE.load(Ordering::Relaxed) {
            return if orig != 0 {
                win32::call_window_proc(orig, hwnd, msg, wparam, lparam)
            } else {
                0
            };
        }

        match msg {
            WM_INPUT => {
                if handle_raw_input(lparam) {
                    return 0;
                }
            }
            WM_MOUSEWHEEL => {
                let now = viper_rt::sys::now_ms();
                if now.saturating_sub(LAST_RAW_WHEEL_MS.load(Ordering::Relaxed)) > 25 {
                    let delta = ((wparam >> 16) & 0xFFFF) as i16;
                    let steps = wheel_delta_to_steps(delta);
                    if steps != 0 {
                        MOUSE_WHEEL_ACCUM.fetch_add(steps, Ordering::Relaxed);
                    }
                }
                return 0;
            }
            _ => {}
        }

        if orig != 0 {
            win32::call_window_proc(orig, hwnd, msg, wparam, lparam)
        } else {
            0
        }
    }

    pub fn ensure_hooked() {
        resolve_raw_input();
        if HOOKED_HWND.load(Ordering::Acquire) != 0 {
            return;
        }
        let Some(hwnd) = win32::focused_window() else {
            return;
        };
        unsafe {
            register_raw_mouse(hwnd);
            let proc_addr = freecam_wndproc as *const () as isize;
            let cur = win32::get_window_long_ptr(hwnd, GWLP_WNDPROC);
            if cur == 0 || cur == proc_addr {
                return;
            }
            ORIG_WNDPROC.store(cur, Ordering::Release);
            let prev = win32::set_window_long_ptr(hwnd, GWLP_WNDPROC, proc_addr);
            if prev != 0 {
                ORIG_WNDPROC.store(prev, Ordering::Release);
                HOOKED_HWND.store(hwnd as isize, Ordering::Release);
            }
        }
    }

    pub fn unhook_if_top() {
        let hwnd = HOOKED_HWND.load(Ordering::Acquire) as Hwnd;
        let orig = ORIG_WNDPROC.load(Ordering::Acquire);
        if hwnd.is_null() || orig == 0 {
            return;
        }
        unsafe {
            let proc_addr = freecam_wndproc as *const () as isize;
            if win32::get_window_long_ptr(hwnd, GWLP_WNDPROC) == proc_addr {
                let _ = win32::set_window_long_ptr(hwnd, GWLP_WNDPROC, orig);
                HOOKED_HWND.store(0, Ordering::Release);
            }
        }
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
mod mouse_win {
    pub fn ensure_hooked() {}
    pub fn unhook_if_top() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_pad_picks_strongest_axis_across_dualsense_and_xbox() {
        let dualsense = FullPad {
            connected: true,
            buttons: pad::BTN_LB,
            lx: -0.8,
            ly: 0.4,
            rx: 0.0,
            ry: 0.7,
            lt: 0.2,
            rt: 0.9,
        };
        let xbox = FullPad {
            connected: true,
            buttons: pad::BTN_RIGHT_THUMB,
            lx: 0.2,
            ly: -0.9,
            rx: 0.6,
            ry: -0.1,
            lt: 0.5,
            rt: 0.1,
        };
        let m = merge_pad(dualsense, xbox);
        assert!(m.connected);
        assert_eq!(m.buttons, pad::BTN_LB | pad::BTN_RIGHT_THUMB);
        assert!((m.lx + 0.8).abs() < 1e-6);
        assert!((m.ly + 0.9).abs() < 1e-6);
        assert!((m.rx - 0.6).abs() < 1e-6);
        assert!((m.ry - 0.7).abs() < 1e-6);
        assert!((m.lt - 0.5).abs() < 1e-6);
        assert!((m.rt - 0.9).abs() < 1e-6);
    }

    #[test]
    fn combine_freecam_input_handles_sticks_triggers_dpad_fov_roll_and_reset_guard() {
        let params = FlightParams::default();
        let mut prev_reset = false;

        // Left stick moves, R2 flies up, L1 slows, D-Pad Right rolls right.
        let p = FullPad {
            connected: true,
            buttons: pad::BTN_LB | pad::BTN_DPAD_RIGHT,
            lx: 1.0,
            ly: 1.0,
            rx: 0.0,
            ry: 0.0,
            lt: 0.0,
            rt: 1.0,
        };
        let inp = combine_freecam_input(KeyboardFlight::default(), p, (12.0, -4.0, 2), &params, &mut prev_reset);
        assert!((inp.move_right - 1.0).abs() < 1e-6);
        assert!((inp.move_forward - 1.0).abs() < 1e-6);
        assert!((inp.move_up - 1.0).abs() < 1e-6);
        assert!(inp.slow_held && !inp.fast_held);
        assert!((inp.roll_rate - 1.0).abs() < 1e-6);
        assert_eq!(inp.mouse_dx, 12.0);
        assert_eq!(inp.fov_wheel_steps, 2);

        // Hold D-Pad Up + Right Stick Up -> zooms in (negative fov_rate) and suppresses pitch!
        let p_zoom = FullPad {
            connected: true,
            buttons: pad::BTN_DPAD_UP,
            ry: 1.0,
            ..FullPad::default()
        };
        let inp_zoom = combine_freecam_input(KeyboardFlight::default(), p_zoom, (0.0, 0.0, 0), &params, &mut prev_reset);
        assert_eq!(inp_zoom.look_pitch_rate, 0.0);
        assert!((inp_zoom.fov_rate + 1.0).abs() < 1e-6);

        // Mouse look disabled suppresses mouse_dx / mouse_dy / wheel cleanly!
        let no_mouse = FlightParams { mouse_look: false, ..params };
        let inp_nm = combine_freecam_input(KeyboardFlight::default(), FullPad::default(), (50.0, 20.0, 3), &no_mouse, &mut prev_reset);
        assert_eq!(inp_nm.mouse_dx, 0.0);
        assert_eq!(inp_nm.mouse_dy, 0.0);
        assert_eq!(inp_nm.fov_wheel_steps, 0);

        // D-Pad Down reset is guarded when user's toggle combo is RB+Down and RB is held!
        let rb_down_params = FlightParams { pad_combo_mask: pad::BTN_RB | pad::BTN_DPAD_DOWN, ..params };
        let p_combo = FullPad {
            connected: true,
            buttons: pad::BTN_RB | pad::BTN_DPAD_DOWN,
            ..FullPad::default()
        };
        let inp_guarded = combine_freecam_input(KeyboardFlight::default(), p_combo, (0.0, 0.0, 0), &rb_down_params, &mut prev_reset);
        assert!(!inp_guarded.reset_edge, "RB+Down toggle combo must not false-trigger view reset");

        // Plain D-Pad Down without RB triggers reset strictly once (edge-triggered)!
        let p_reset = FullPad {
            connected: true,
            buttons: pad::BTN_DPAD_DOWN,
            ..FullPad::default()
        };
        let inp_r1 = combine_freecam_input(KeyboardFlight::default(), p_reset, (0.0, 0.0, 0), &rb_down_params, &mut prev_reset);
        assert!(inp_r1.reset_edge);
        let inp_r2 = combine_freecam_input(KeyboardFlight::default(), p_reset, (0.0, 0.0, 0), &rb_down_params, &mut prev_reset);
        assert!(!inp_r2.reset_edge, "holding D-Pad Down must not re-fire reset edge");
    }
}
