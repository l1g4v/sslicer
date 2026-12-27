//! Scene model: transforms and a collection of placed meshes.
//!
//! A [`Scene`] is the unit the slicer consumes. Each [`SceneObject`] owns a
//! [`Mesh`] plus a [`Transform`] placing it in world space (mm, Z up, plate at
//! Z=0, origin at plate centre).

use glam::{Affine3A, Vec3};

use crate::mesh::{Aabb, Mesh};

/// A rigid/affine transform applied to a mesh.
///
/// Wraps [`glam::Affine3A`] (f32, millimetres). Points transform as
/// `transform_point`; the transform composes with `*` (right operand first).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform(pub Affine3A);

impl Default for Transform {
    fn default() -> Self {
        Transform::identity()
    }
}

impl Transform {
    /// The identity transform.
    pub fn identity() -> Self {
        Transform(Affine3A::IDENTITY)
    }

    /// Translation by `t` mm.
    pub fn translation(t: Vec3) -> Self {
        Transform(Affine3A::from_translation(t))
    }

    /// Uniform scale about the origin.
    pub fn scale(s: f32) -> Self {
        Transform(Affine3A::from_scale(Vec3::splat(s)))
    }

    /// Non-uniform scale about the origin.
    pub fn scale_nonuniform(s: Vec3) -> Self {
        Transform(Affine3A::from_scale(s))
    }

    /// Rotation of `angle_rad` radians about `axis`.
    pub fn rotate(axis: Vec3, angle_rad: f32) -> Self {
        Transform(Affine3A::from_axis_angle(axis.normalize(), angle_rad))
    }

    /// Mirror (reflect) about the plane whose normal is `axis` through the origin.
    pub fn mirror(axis: Vec3) -> Self {
        // Reflection R = I - 2 a a^T for unit normal a; its columns are
        // R e_i = e_i - 2 a a_i.
        let a = axis.normalize();
        let column = |e: Vec3, ai: f32| e - a * (2.0 * ai);
        let mat3 = glam::Mat3::from_cols(
            column(Vec3::X, a.x),
            column(Vec3::Y, a.y),
            column(Vec3::Z, a.z),
        );
        Transform(Affine3A::from_mat3(mat3))
    }

    /// Composes two transforms: `self * other` applies `other` first.
    pub fn then(self, other: Transform) -> Transform {
        Transform(self.0 * other.0)
    }

    /// Transforms a point.
    pub fn apply_point(&self, p: Vec3) -> Vec3 {
        self.0.transform_point3(p)
    }

    /// Transforms a direction (ignores translation).
    pub fn apply_vector(&self, v: Vec3) -> Vec3 {
        self.0.transform_vector3(v)
    }

    /// The underlying [`Affine3A`].
    pub fn matrix(&self) -> Affine3A {
        self.0
    }
}

/// One placed mesh inside a [`Scene`].
#[derive(Debug, Clone)]
pub struct SceneObject {
    /// Human-readable name (from the file, or generated).
    pub name: String,
    /// The mesh in local coordinates.
    pub mesh: Mesh,
    /// Placement in world space.
    pub transform: Transform,
}

impl SceneObject {
    /// Creates an object with the given name, mesh and transform.
    pub fn new(name: impl Into<String>, mesh: Mesh, transform: Transform) -> Self {
        SceneObject {
            name: name.into(),
            mesh,
            transform,
        }
    }

    /// Moves the object by `d` mm.
    pub fn move_by(&mut self, d: Vec3) {
        self.transform = Transform::translation(d).then(self.transform);
    }

    /// Applies `t` (rotation, scale or mirror) about the world-space centre of
    /// the object's bounding box.
    pub fn transform_about_center(&mut self, t: Transform) {
        if let Some(b) = self.world_mesh().bounds() {
            self.transform = Transform::translation(b.center())
                .then(t)
                .then(Transform::translation(-b.center()))
                .then(self.transform);
        }
    }

    /// Rests the object on the plate (Z=0).
    pub fn drop_to_plate(&mut self) {
        if let Some(b) = self.world_mesh().bounds() {
            self.move_by(Vec3::new(0.0, 0.0, -b.min.z));
        }
    }

    /// The mesh transformed into world space.
    pub fn world_mesh(&self) -> Mesh {
        self.mesh.transformed(&self.transform)
    }
}

/// A collection of scene objects.
#[derive(Debug, Clone, Default)]
pub struct Scene {
    /// Objects in insertion order.
    pub objects: Vec<SceneObject>,
}

impl crate::prep::history::Snapshot for Scene {}

impl Scene {
    /// An empty scene.
    pub fn new() -> Self {
        Scene::default()
    }

    /// Adds a mesh with an identity transform; returns the object index.
    pub fn add(&mut self, name: impl Into<String>, mesh: Mesh) -> usize {
        self.add_transformed(name, mesh, Transform::identity())
    }

    /// Adds a mesh with a specific transform; returns the object index.
    pub fn add_transformed(
        &mut self,
        name: impl Into<String>,
        mesh: Mesh,
        transform: Transform,
    ) -> usize {
        self.objects.push(SceneObject::new(name, mesh, transform));
        self.objects.len() - 1
    }

    /// Number of objects.
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// True when the scene has no objects.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    /// Total triangles across all objects.
    pub fn total_triangles(&self) -> usize {
        self.objects.iter().map(|o| o.mesh.triangle_count()).sum()
    }

    /// World-space bounding box of the whole scene, or `None` when empty.
    pub fn bounds(&self) -> Option<Aabb> {
        let mut acc: Option<Aabb> = None;
        for o in &self.objects {
            if o.mesh.vertices.is_empty() {
                continue;
            }
            // Transformed vertices, correct under any affine transform.
            let world = aabb_of_transformed_mesh(o);
            acc = Some(match acc {
                Some(a) => a.merge(world),
                None => world,
            });
        }
        acc
    }

    /// Iterator over `(name, world-space mesh)` for every object.
    pub fn world_meshes(&self) -> impl Iterator<Item = (&str, Mesh)> + '_ {
        self.objects
            .iter()
            .map(|o| (o.name.as_str(), o.world_mesh()))
    }
}

/// World-space AABB of one object, computed from all transformed vertices
/// (correct under rotation, unlike transforming the local AABB corners).
fn aabb_of_transformed_mesh(o: &SceneObject) -> Aabb {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for v in &o.mesh.vertices {
        let w = o.transform.apply_point(*v);
        min = min.min(w);
        max = max.max(w);
    }
    Aabb { min, max }
}
