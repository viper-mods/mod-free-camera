//! "Teleport Player to Camera": moves the player (or the vehicle they sit in) to the free camera's
//! spot, standing on the first surface below the camera (floor, roof, terrain), never inside
//! geometry.

use viper::query::Hits;
use viper::{Game, Vec3};

/// How long a teleport waits for the collision below the camera to load before giving up.
pub const WAIT_MS: u64 = 3_000;
/// The probe starts this far above the camera, so a camera resting on a floor still finds it.
const PROBE_LIFT_M: f32 = 0.25;
/// A camera higher than this above the first surface below it is refused (nothing loaded there).
const MAX_DROP_M: f32 = 1_500.0;
/// Room a standing ped needs above the surface (checked for walls, ceilings, props, vehicles).
const HEADROOM_FROM_M: f32 = 0.2;
const HEADROOM_TO_M: f32 = 1.8;
/// The player's position is its root, about a metre above its feet.
pub const PED_ROOT_ABOVE_FEET_M: f32 = 1.0;

/// Where the player can stand below the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    /// Feet position on the surface below the camera.
    Ready(Vec3),
    /// No collision below the camera yet (asked for; try again next tick).
    Wait,
    /// The surface below has no room to stand (a ceiling, wall or object right above it).
    NoRoom,
}

/// Picks the standing spot from the surface height found below the camera. Pure, for tests.
pub fn choose(cam: Vec3, ground_z: Option<f32>, headroom_blocked: bool) -> Placement {
    let Some(z) = ground_z.filter(|z| z.is_finite()) else {
        return Placement::Wait;
    };
    if z > cam.z + PROBE_LIFT_M + 0.05 || cam.z - z > MAX_DROP_M {
        return Placement::Wait;
    }
    if headroom_blocked {
        return Placement::NoRoom;
    }
    Placement::Ready(Vec3::new(cam.x, cam.y, z))
}

/// Finds the standing spot below `cam` in the live game. `ignore` is the player (or its vehicle),
/// so its own capsule never counts as an obstacle.
pub fn resolve(g: &Game<'_>, cam: Vec3, ignore: Option<&viper::Entity<'_>>) -> Placement {
    if !cam.is_finite() {
        return Placement::Wait;
    }
    viper_rt::engine::request_collision_at(cam);
    let ground = viper_rt::engine::ground_z(Vec3::new(cam.x, cam.y, cam.z + PROBE_LIFT_M));
    let blocked = match ground {
        Some(z) => {
            let from = Vec3::new(cam.x, cam.y, z + HEADROOM_FROM_M);
            let to = Vec3::new(cam.x, cam.y, z + HEADROOM_TO_M);
            matches!(g.raycast(from, to, Hits::MAP | Hits::OBJECTS | Hits::VEHICLES, ignore), Ok(Some(_)))
        }
        None => false,
    };
    choose(cam, ground, blocked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stands_on_the_first_surface_below_the_camera() {
        let cam = Vec3::new(10.0, 20.0, 35.0);
        assert_eq!(choose(cam, Some(12.5), false), Placement::Ready(Vec3::new(10.0, 20.0, 12.5)));
        // A camera resting on the floor (probe starts slightly above it).
        assert_eq!(choose(cam, Some(35.2), false), Placement::Ready(Vec3::new(10.0, 20.0, 35.2)));
    }

    #[test]
    fn waits_for_missing_or_implausible_ground() {
        let cam = Vec3::new(0.0, 0.0, 50.0);
        assert_eq!(choose(cam, None, false), Placement::Wait);
        assert_eq!(choose(cam, Some(f32::NAN), false), Placement::Wait);
        assert_eq!(choose(cam, Some(60.0), false), Placement::Wait, "a surface above the camera");
        assert_eq!(choose(Vec3::new(0.0, 0.0, 2_000.0), Some(0.0), false), Placement::Wait);
    }

    #[test]
    fn refuses_spots_without_headroom() {
        assert_eq!(choose(Vec3::new(0.0, 0.0, 5.0), Some(4.0), true), Placement::NoRoom);
    }
}
