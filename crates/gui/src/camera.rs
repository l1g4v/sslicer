//! Orbit camera and screen/world conversions.

use eframe::egui::{Pos2, Rect, Vec2};
use glam::{Mat4, Vec3, Vec4Swizzles};

const FOV: f32 = 0.6;

#[derive(Clone, Copy)]
pub struct Camera {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
}

impl Camera {
    /// Looks at a build volume from the front, slightly above.
    pub fn for_volume([x, y, z]: [f32; 3]) -> Self {
        Camera {
            target: Vec3::Z * z * 0.25,
            yaw: -1.1,
            pitch: 0.45,
            distance: (x + y).max(z) * 1.55,
        }
    }

    fn back(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(cy * cp, sy * cp, sp)
    }

    pub fn eye(&self) -> Vec3 {
        self.target + self.back() * self.distance
    }

    pub fn matrix(&self, rect: Rect) -> Mat4 {
        let near = (self.distance * 0.01).max(0.05);
        let proj = glam::camera::rh::proj::directx::perspective(
            FOV,
            (rect.width() / rect.height()).max(0.01),
            near,
            self.distance * 20.0 + 2000.0,
        );
        proj * glam::camera::rh::view::look_at_mat4(self.eye(), self.target, Vec3::Z)
    }

    /// Ray through a screen position: `(origin, unit direction)`.
    pub fn ray(&self, rect: Rect, p: Pos2) -> (Vec3, Vec3) {
        let x = (p.x - rect.center().x) / (rect.width() * 0.5);
        let y = (rect.center().y - p.y) / (rect.height() * 0.5);
        let far = self.matrix(rect).inverse() * glam::Vec4::new(x, y, 0.9, 1.0);
        let eye = self.eye();
        (eye, (far.xyz() / far.w - eye).normalize())
    }

    /// Screen position of a world point, if it is in front of the camera.
    pub fn project(&self, rect: Rect, p: Vec3) -> Option<Pos2> {
        let c = self.matrix(rect) * p.extend(1.0);
        (c.w > 0.0).then(|| {
            rect.center()
                + Vec2::new(
                    c.x / c.w * rect.width() * 0.5,
                    -c.y / c.w * rect.height() * 0.5,
                )
        })
    }

    /// Where the pointer ray meets the horizontal plane at `z`.
    pub fn on_plane(&self, rect: Rect, p: Pos2, z: f32) -> Option<Vec3> {
        let (o, d) = self.ray(rect, p);
        let t = (z - o.z) / d.z;
        (t.is_finite() && t > 0.0 && t < 1e5).then(|| o + d * t)
    }

    pub fn orbit(&mut self, d: Vec2) {
        self.yaw -= d.x * 0.008;
        self.pitch = (self.pitch + d.y * 0.008).clamp(-1.5, 1.5);
    }

    pub fn pan(&mut self, rect: Rect, d: Vec2) {
        let scale = 2.0 * self.distance * (FOV * 0.5).tan() / rect.height();
        let right = Vec3::Z.cross(self.back()).normalize();
        let up = self.back().cross(right);
        self.target += (up * d.y - right * d.x) * scale;
    }

    pub fn zoom(&mut self, factor: f32) {
        self.distance = (self.distance / factor).clamp(1.0, 5000.0);
    }

    pub fn focus(&mut self, center: Vec3, size: f32) {
        self.target = center;
        self.distance = (size * 2.2).clamp(5.0, 5000.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rays_and_projection_agree() {
        let rect = Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(800.0, 600.0));
        let camera = Camera::for_volume([150.0, 80.0, 160.0]);
        let p = Vec3::new(20.0, -10.0, 0.0);
        let on_screen = camera.project(rect, p).unwrap();
        assert!(rect.contains(on_screen));
        let back = camera.on_plane(rect, on_screen, 0.0).unwrap();
        assert!(back.distance(p) < 0.05, "{back}");
    }
}
