# Changelog

## v0.1.0
- Initial standalone release of **Free Camera** (`viper_free_camera.dll`).
- Zero-conflict architecture: no ped, outfit, skeleton, cloth, body-shape, or world-pool hooks or scans.
- Cross-DLL `detour_or_chain` hook on `S_CAM_FINAL_SET` (`0x05DB_2BD0`) with a 1-instruction atomic fast-path when inactive, full 60–240 Hz camera integration when active, and automatic script-camera fallback.
- Mappable keyboard toggle action (default `F9`), standardized Mod Menu (`menu`), and optional unbound actions (`reset_view`, `toggle_follow`, `toggle_hud`).
- Mappable DualSense / Xbox controller toggle combo (default `L1 + R3` / `LB + R3`) plus presets (`L1 + D-Pad Up`, `L1 + R1 + R3`, `R1 + D-Pad Down`, `L3 + R3`, `Disabled`) and full Xbox/PlayStation alias parsing.
- Zero-stutter unified controller reader (`PAD_DEVICES` + `GameInput` + `XInput` with 2 s disconnected-slot backoff) combined with Keyboard & optional raw `WM_INPUT` Mouse Look.
- Silky 60–240 Hz flight controls: Left Stick/`WASD` movement, Right Stick/Mouse look, analog `R2`/`L2` (`Space`/`E`/`Ctrl`/`Q`) vertical flight, `L1`/`R1` (`Alt`/`Shift`) slow/turbo speed modifiers, `D-Pad Left`/`Right` (`,`/`.`) roll, `D-Pad Up` + Right Stick Y (`+`/`-`/Mouse Wheel) smooth FOV zoom, and `D-Pad Down`/`R` roll & FOV reset.
- Optional Player Control Freeze (default ON), Follow-Player Offset mode, Hide HUD toggle, streaming focus sync, and custom VIper Launcher Configure UI (`viper_free_camera.ui.html`).
