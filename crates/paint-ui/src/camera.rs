//! The 3D view's orbit camera. Views use +x right, +y up, +z rear, so a vehicle's nose points to -z.

use std::f32::consts::{FRAC_PI_2, TAU};

use glam::{Mat4, Quat, Vec2, Vec3};
use rayon::prelude::*;

use crate::bvh::Ray;

/// Field of view along the shorter side of the view, in radians.
const FIELD_OF_VIEW: f32 = 0.7;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// The point the camera turns about and looks at.
    target: Vec3,
    /// Turn about the up axis; 0 looks from the rear.
    yaw: f32,
    /// Height above the horizon; a quarter turn looks straight down.
    pitch: f32,
    distance: f32,
    /// Radius of the sphere around the model.
    radius: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    FrontCorner,
    RearCorner,
    Front,
    Rear,
    Left,
    Right,
    Top,
    Bottom,
}

impl View {
    pub const ALL: [(Self, &str); 8] = [
        (Self::FrontCorner, "3/4 front"),
        (Self::RearCorner, "3/4 rear"),
        (Self::Front, "Front"),
        (Self::Rear, "Rear"),
        (Self::Left, "Left"),
        (Self::Right, "Right"),
        (Self::Top, "Top"),
        (Self::Bottom, "Bottom"),
    ];

    /// Yaw and pitch in degrees.
    fn angles(self) -> (f32, f32) {
        match self {
            Self::FrontCorner => (140.0, 18.0),
            Self::RearCorner => (-40.0, 18.0),
            Self::Front => (180.0, 0.0),
            Self::Rear => (0.0, 0.0),
            Self::Left => (-90.0, 0.0),
            Self::Right => (90.0, 0.0),
            Self::Top => (0.0, 90.0),
            Self::Bottom => (0.0, -90.0),
        }
    }
}

impl Camera {
    /// Sees the whole box from the front corner.
    pub fn framing(min: Vec3, max: Vec3) -> Self {
        let (yaw, pitch) = View::FrontCorner.angles();
        let mut camera =
            Self { target: Vec3::ZERO, yaw: yaw.to_radians(), pitch: pitch.to_radians(), distance: 1.0, radius: 1.0 };
        camera.frame(min, max);
        camera
    }

    /// Moves back to where the whole box is visible, keeping the direction.
    pub fn frame(&mut self, min: Vec3, max: Vec3) {
        self.target = (min + max) / 2.0;
        self.radius = ((max - min).length() / 2.0).max(0.01);
        self.distance = self.radius / (FIELD_OF_VIEW / 2.0).sin();
    }

    /// Keeps the height it looks from, and moves to where all `points` are in view, as closely as that goes, whichever of
    /// `steps` turns ([`Self::turned`]) it makes about their middle.
    pub fn fitted_to_turn(mut self, points: &[Vec3], aspect: f32, steps: usize) -> Self {
        const MARGIN: f32 = 0.95;
        let min = points.iter().copied().reduce(Vec3::min).unwrap_or_default();
        let max = points.iter().copied().reduce(Vec3::max).unwrap_or_default();
        self.frame(min, max);
        let half = half_size(aspect) * MARGIN;
        let needed = |step: usize| {
            let to_view = self.turned(step as f32 / steps as f32).rotation().inverse();
            let distance = |&point: &Vec3| {
                let seen = to_view * (point - self.target);
                seen.z + (seen.truncate().abs() / half).max_element()
            };
            points.iter().map(distance).fold(0.0, f32::max)
        };
        let needed = (0..steps).into_par_iter().map(needed).reduce(|| 0.0, f32::max);
        self.distance = needed.max(self.radius / 100.0);
        self
    }

    /// Has gone round the target by a share of a full turn.
    pub fn turned(mut self, share: f32) -> Self {
        self.yaw += share * TAU;
        self
    }

    /// Yaw and pitch in degrees: 0 looks from the rear, 90 from the right side; a pitch of 90 looks straight down.
    pub fn degrees(&self) -> (f32, f32) {
        (self.yaw.to_degrees(), self.pitch.to_degrees())
    }

    /// As [`Self::degrees`] has it.
    pub fn looking(self, yaw: f32, pitch: f32) -> Self {
        Self { yaw: yaw.to_radians(), pitch: pitch.to_radians(), ..self }
    }

    pub fn distance(&self) -> f32 {
        self.distance
    }

    /// Everything looks so many times as large.
    pub fn closer(self, times: f32) -> Self {
        Self { distance: self.distance / times, ..self }
    }

    pub fn look_from(&mut self, view: View) {
        let (yaw, pitch) = view.angles();
        (self.yaw, self.pitch) = (yaw.to_radians(), pitch.to_radians());
    }

    fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(-self.pitch)
    }

    pub fn eye(&self) -> Vec3 {
        self.target + self.rotation() * Vec3::Z * self.distance
    }

    /// Towards the light, which stays above the viewer's right shoulder.
    pub fn light_direction(&self) -> Vec3 {
        (self.rotation() * Vec3::new(0.4, 0.8, 1.0)).normalize()
    }

    pub fn view_projection(&self, aspect: f32) -> Mat4 {
        let near = self.distance / 100.0;
        let far = self.distance + self.radius * 50.0;
        let view = Mat4::from_rotation_translation(self.rotation(), self.eye()).inverse();
        let vertical = half_size(aspect).y.atan() * 2.0;
        glam::camera::rh::proj::directx::perspective(vertical, aspect, near, far) * view
    }

    /// The ray through a point of the view: (-1, -1) is the bottom left corner, (1, 1) the top right one.
    pub fn ray(&self, at: Vec2, aspect: f32) -> Ray {
        let direction = (at * half_size(aspect)).extend(-1.0);
        Ray { origin: self.eye(), direction: self.rotation() * direction }
    }

    /// `drag`: pointer movement in points, y down.
    pub fn orbit(&mut self, drag: Vec2) {
        const RADIANS_PER_POINT: f32 = 0.008;
        self.yaw -= drag.x * RADIANS_PER_POINT;
        self.pitch = (self.pitch + drag.y * RADIANS_PER_POINT).clamp(-FRAC_PI_2, FRAC_PI_2);
    }

    /// Moves so that the target follows the pointer. `width` and `height`: of the view, in points, as `drag`.
    pub fn pan(&mut self, drag: Vec2, width: f32, height: f32) {
        let metres_per_point = 2.0 * self.distance * (FIELD_OF_VIEW / 2.0).tan() / width.min(height);
        self.target += self.rotation() * Vec3::new(-drag.x, drag.y, 0.0) * metres_per_point;
    }

    /// Scales the distance by `factor` while the point under the pointer stays put: `hit` along the ray, or the point at
    /// the target's depth when the pointer is on nothing.
    pub fn zoom(&mut self, factor: f32, ray: Ray, hit: Option<f32>) {
        // the ray's direction has a depth of 1, so distances along it are depths
        let point = ray.origin + ray.direction * hit.unwrap_or(self.distance);
        let distance = (self.distance * factor).clamp(self.radius / 1000.0, self.radius * 40.0);
        self.target = point + (self.target - point) * (distance / self.distance);
        self.distance = distance;
    }
}

/// Half the width and height of what is visible at a depth of 1.
fn half_size(aspect: f32) -> Vec2 {
    Vec2::new(aspect, 1.0) / aspect.min(1.0) * (FIELD_OF_VIEW / 2.0).tan()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASPECT: f32 = 1.5;

    fn on_screen(camera: &Camera, p: Vec3) -> Vec3 {
        camera.view_projection(ASPECT).project_point3(p)
    }

    #[test]
    fn a_whole_turn_stays_in_view_and_fills_it() {
        let points = [Vec3::new(-1.0, 0.0, -4.0), Vec3::new(1.0, 2.0, 5.0), Vec3::new(3.0, 1.0, 0.0)];
        let camera = Camera::framing(Vec3::ZERO, Vec3::ONE).fitted_to_turn(&points, ASPECT, 12);
        let furthest = |step: usize| {
            let camera = camera.turned(step as f32 / 12.0);
            points.iter().map(|&p| on_screen(&camera, p).truncate().abs().max_element()).fold(0.0, f32::max)
        };
        let furthest = (0..12).map(furthest).fold(0.0, f32::max);
        assert!((furthest - 0.95).abs() < 0.001, "{furthest}");
    }

    #[test]
    fn views_show_the_right_way_round() {
        let (nose, right, up) = (Vec3::NEG_Z, Vec3::X, Vec3::Y);
        let mut camera = Camera::framing(Vec3::splat(-2.0), Vec3::splat(2.0));
        // view, what is on the right of the screen, what is at the top
        for (view, x, y) in [
            (View::Right, nose, up),
            (View::Left, -nose, up),
            (View::Front, -right, up),
            (View::Rear, right, up),
            (View::Top, right, nose),
            (View::Bottom, right, -nose),
        ] {
            camera.look_from(view);
            let (px, py) = (on_screen(&camera, x), on_screen(&camera, y));
            assert!(px.x > 0.1 && px.y.abs() < 1e-4 && py.y > 0.1 && py.x.abs() < 1e-4, "{view:?}: {px} {py}");
        }
    }

    #[test]
    fn a_ray_goes_through_what_is_drawn_there() {
        let mut camera = Camera::framing(Vec3::splat(-2.0), Vec3::splat(2.0));
        camera.pan(Vec2::new(30.0, -50.0), 900.0, 600.0);
        let point = Vec3::new(0.5, 1.0, -0.7);
        let ray = camera.ray(on_screen(&camera, point).truncate(), ASPECT);
        assert!((point - ray.origin).normalize().dot(ray.direction.normalize()) > 0.99999);
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let mut camera = Camera::framing(Vec3::splat(-2.0), Vec3::splat(2.0));
        let at = Vec2::new(0.4, -0.3);
        let ray = camera.ray(at, ASPECT);
        let point = ray.origin + ray.direction * 3.0;
        camera.zoom(0.5, ray, Some(3.0));
        assert!((on_screen(&camera, point).truncate() - at).length() < 1e-3);
    }
}
