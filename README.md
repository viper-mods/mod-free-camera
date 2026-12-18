# Free Camera (`viper_free_camera`)

A lightweight, **zero-conflict** standalone 60–240 Hz Free Camera mod for GTA VI (VIper).

Designed specifically to coexist cleanly alongside appearance, body, animation, and gameplay mods:
- **Zero ped / outfit / skeleton / cloth / body-shape / world-pool hooks or scans.**
- **Chained camera hook (`0x05DB_2BD0`):** Chains safely in front of other camera hooks (such as Appearance Menu's Studio Camera) instead of clobbering them, with a **1-instruction atomic fast-path** (`ACTIVE == false`) straight to the original handler when Free Camera is off.
- **Zero-stutter DualSense & Xbox support:** Reads native DualSense / DualSense Edge (`PAD_DEVICES` + `GameInput`) and Xbox (`XInput` with 2 s disconnected-slot probe backoff to prevent Windows 11 HID stalls) alongside Keyboard & Mouse simultaneously.

## Controls

| Action | DualSense / Xbox | Keyboard & Mouse |
|---|---|---|
| **Toggle Free Camera** | `L1 + R3` / `LB + R3` *(configurable)* | `F9` *(rebindable)* |
| **Move (Forward / Back / Strafe)** | Left Stick | `W A S D` |
| **Look (Yaw / Pitch)** | Right Stick | Mouse *(toggleable)* |
| **Fly Up / Down** | `R2` / `RT` (Up), `L2` / `LT` (Down) | `Space` / `E` (Up), `Ctrl` / `Q` (Down) |
| **Precision Slow / Turbo Fast** | Hold `L1` / `LB` (Slow), Hold `R1` / `RB` (Fast) | Hold `Alt` (Slow), Hold `Shift` (Fast) |
| **Camera Roll** | `D-Pad Left` / `D-Pad Right` | `,` / `.` |
| **Smooth FOV Zoom** | Hold `D-Pad Up` + Right Stick Y | `+` / `-` or Mouse Wheel |
| **Reset Roll & FOV** | `D-Pad Down` | `R` |
| **Teleport Player to Camera** | Mod Menu item | Unbound *(bind `teleport_to_camera` in the Launcher)* |
| **Open Settings Menu** | VIper Mod Menu | Key Bindings tab *(auto-assigned F5–F12)* |

## Features
- **True 60–240 Hz render-frame integration** with frame-rate-independent exponential damping and automatic script-camera fallback.
- **Streaming focus sync** (`set_streaming_focus`) so textures and LODs stay sharp wherever you fly.
- **Freeze Player While in Free Cam** (toggleable, default ON): blocks the player's movement/combat input while flying, so an emote or animation keeps playing; the ped's tasks are never cleared.
- **Teleport Player to Camera** (mappable action + menu item): moves the player (or the vehicle they're in) to the camera, standing on the first surface below it (floor, roof or terrain), refusing spots without headroom; optionally exits Free Camera afterwards (default ON).
- **Follow-Player Offset Mode** (toggleable): locks the camera to an adjustable offset relative to the player so you can inspect moving locomotion and animations smoothly.
- **Hide HUD** (toggleable): hides gameplay HUD movies cleanly while Free Camera is active and restores them immediately on exit.
- **Full Launcher Configure UI (`viper_free_camera.ui.html`)** and **in-game Mod Menu** for every binding, speed, sensitivity, deadzone, damping, invert-Y, and toggle option.

## Building

```sh
rustup target add x86_64-pc-windows-msvc
cargo build --release
```

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
