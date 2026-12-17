# Changelog

## v0.1.1
- **Silky 60–240 Hz Camera (`S_CAM_TO_VIEW` `0x00A8_1B08` + `S_CAM_FINAL_SET` `0x05DB_2BD0`)**: Added a safely chained (`detour_or_chain`) ABI-exact mid-function render hook at `S_CAM_TO_VIEW` sharing a serialized `>= 1.5 ms`-gated integrator and seqlock stamp cache with `S_CAM_FINAL_SET`, and removed the fighting backing script camera whenever both render hooks are active (zero choppiness, full coexistence with Appearance Menu's Studio Camera).
- **Zero 2 s DualSense Stutters**: Raised disconnected-XInput-slot re-probe and `GameInput` miss backoff inside the 60–240 Hz render hooks from `2 s` to `30 s` to eliminate periodic Windows 11 HID enumeration stalls.
- **Rock-Solid `Freeze Player Controls`**: Raised the `controls::disable_all_for` lease from `120 ms` to `1,500 ms` (with per-action defense-in-depth blocking) so DualSense/Xbox sticks never leak through `200–500 ms` script tick gaps, and explicitly release (`disable_all_for(0)`) the instant Free Camera toggles off so normal movement resumes on the next frame.
- **Calm Streaming Focus Cadence**: Refreshes `set_streaming_focus` every `1,200 ms` (or when moving `>= 15 m`) with a `2,500 ms` hold instead of spamming every `100 ms`.
- **Canonical Hotkey Recorder in Launcher UI**: Added interactive click-to-bind key capture and normalization in `viper_free_camera.ui.html` so Numpad `*` (`NumpadMultiply`), `/`, `+`, `-`, `.`, `0..9`, and symbol keys always save valid canonical VIper key names (and validated `keys.toggle` labels in-game).

## v0.1.0
- Initial standalone release of **Free Camera** (`viper_free_camera.dll`).
- Zero-conflict architecture: no ped, outfit, skeleton, cloth, body-shape, or world-pool hooks or scans.
- Cross-DLL `detour_or_chain` hook on `S_CAM_FINAL_SET` (`0x05DB_2BD0`) with a 1-instruction atomic fast-path when inactive, full 60–240 Hz camera integration when active, and automatic script-camera fallback.
- Mappable keyboard toggle action (default `F9`), standardized Mod Menu (`menu`), and optional unbound actions (`reset_view`, `toggle_follow`, `toggle_hud`).
- Mappable DualSense / Xbox controller toggle combo (default `L1 + R3` / `LB + R3`) plus presets (`L1 + D-Pad Up`, `L1 + R1 + R3`, `R1 + D-Pad Down`, `L3 + R3`, `Disabled`) and full Xbox/PlayStation alias parsing.
- Zero-stutter unified controller reader (`PAD_DEVICES` + `GameInput` + `XInput` with 2 s disconnected-slot backoff) combined with Keyboard & optional raw `WM_INPUT` Mouse Look.
- Silky 60–240 Hz flight controls: Left Stick/`WASD` movement, Right Stick/Mouse look, analog `R2`/`L2` (`Space`/`E`/`Ctrl`/`Q`) vertical flight, `L1`/`R1` (`Alt`/`Shift`) slow/turbo speed modifiers, `D-Pad Left`/`Right` (`,`/`.`) roll, `D-Pad Up` + Right Stick Y (`+`/`-`/Mouse Wheel) smooth FOV zoom, and `D-Pad Down`/`R` roll & FOV reset.
- Optional Player Control Freeze (default ON), Follow-Player Offset mode, Hide HUD toggle, streaming focus sync, and custom VIper Launcher Configure UI (`viper_free_camera.ui.html`).
