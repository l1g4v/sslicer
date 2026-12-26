//! Arranging objects on the build plate.

use glam::{Vec2, Vec3};

use crate::error::{Error, Result};
use crate::scene::{Scene, Transform};

/// Lays all objects out on a `plate` (mm, centred on the origin) with `gap` mm
/// between them, resting on Z=0. Objects may be turned 90° about Z. The scene is
/// left untouched if they do not all fit.
// ponytail: bounding-box shelf packing; hull nesting when plates get crowded.
pub fn arrange(scene: &mut Scene, plate: [f32; 2], gap: f32) -> Result<()> {
    let mut items = Vec::new();
    for (i, o) in scene.objects.iter().enumerate() {
        let b = o
            .world_mesh()
            .bounds()
            .ok_or_else(|| Error::Prep(format!("object '{}' is empty", o.name)))?;
        let s = b.size();
        // Long side along X when the plate allows it.
        let turn = (s.y > s.x && s.y <= plate[0] && s.x <= plate[1])
            || ((s.x > plate[0] || s.y > plate[1]) && s.y <= plate[0] && s.x <= plate[1]);
        let size = if turn {
            Vec2::new(s.y, s.x)
        } else {
            s.truncate()
        };
        if size.x > plate[0] || size.y > plate[1] {
            return Err(Error::Prep(format!(
                "object '{}' is larger than the plate; split it first",
                o.name
            )));
        }
        items.push((i, b, size, turn));
    }
    items.sort_by(|a, b| b.2.y.total_cmp(&a.2.y).then(a.0.cmp(&b.0)));

    let (mut x, mut y, mut row, mut used) = (0.0f32, 0.0f32, 0.0f32, Vec2::ZERO);
    let mut places = Vec::new();
    for (i, b, size, turn) in items {
        if x > 0.0 && x + size.x > plate[0] {
            (x, y, row) = (0.0, y + row + gap, 0.0);
        }
        if y + size.y > plate[1] {
            return Err(Error::Prep("objects do not all fit on one plate".into()));
        }
        places.push((i, b, turn, Vec2::new(x, y) + size * 0.5));
        used = used.max(Vec2::new(x + size.x, y + size.y));
        x += size.x + gap;
        row = row.max(size.y);
    }
    for (i, b, turn, centre) in places {
        let base = Vec3::new(b.center().x, b.center().y, b.min.z);
        let angle = if turn {
            std::f32::consts::FRAC_PI_2
        } else {
            0.0
        };
        let o = &mut scene.objects[i];
        o.transform = Transform::translation((centre - used * 0.5).extend(0.0))
            .then(Transform::rotate(Vec3::Z, angle))
            .then(Transform::translation(-base))
            .then(o.transform);
    }
    Ok(())
}
