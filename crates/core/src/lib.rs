//! # sslicer-core
//!
//! Shared Rust core for the **sslicer** SLA (resin) printer slicer. Everything
//! downstream — the export formats, support generation, model tools, GUI and
//! MCP server — builds on these types.
//!
//! ## Layout
//! - [`mesh`] — the indexed triangle mesh, validation, procedural primitives
//!   and STL/OBJ/3MF import.
//! - [`scene`] — placed meshes (`SceneObject`) with [`Transform`], grouped into
//!   a [`Scene`].
//! - [`profile`] — [`Printer`] (resolution, pixel pitch, build volume, mirror)
//!   and [`Resin`] (layer height, exposure, bottom layers, lift/retract)
//!   profiles, plus built-in defaults.
//! - [`slice`] — the slicing engine. [`slice::slice`] streams run-length-encoded
//!   grey [`Layer`](slice::Layer)s at printer resolution with anti-aliasing,
//!   on the GPU (wgpu) with automatic CPU fallback, or on either explicitly.
//! - [`project`] — parts, supports and plates: the document behind the GUI and
//!   the MCP server.
//! - [`export`] — `.goo`, `.ctb`, `.sl1` print files (see `docs/EXPORT.md`).
//! - [`error`] — the [`Error`] type returned by every fallible operation.
//!
//! ## Conventions
//! - Units are millimetres and seconds; Z is up; the build plate is at Z=0 and
//!   the origin is at the plate centre.
//! - Mesh winding is counter-clockwise seen from outside (right-hand rule for
//!   the face normal). The slicer uses the non-zero-winding fill rule, so
//!   overlapping parts merge without booleans and reversed-winding inner
//!   shells read as holes.
//! - Coordinates are f32; profiles are plain `serde` data (TOML-serialisable).
//!
//! ## Example
//! ```no_run
//! use sslicer_core::{mesh, profile, scene, slice, Error};
//!
//! let mut scene = scene::Scene::new();
//! scene.add("cube", mesh::primitives::cube(20.0));
//!
//! let printer = profile::builtin_printers()[0].clone();
//! let resin = profile::builtin_resins()[1].clone();
//! let opts = slice::SliceOptions::default();
//! let ctx = slice::JobCtx::new();
//!
//! let stats = slice::slice(
//!     &scene,
//!     &printer,
//!     &resin,
//!     &opts,
//!     &ctx,
//!     &mut |layer: slice::Layer| -> std::result::Result<(), Error> {
//!         // Consume each streamed layer (e.g. write a PNG or an export format).
//!         let _area = layer.area_mm2(printer.pixel_area_mm2());
//!         Ok(())
//!     },
//! )
//! .unwrap();
//! assert!(stats.layer_count > 0);
//! ```

pub mod error;
pub mod export;
pub mod mesh;
pub mod prep;
pub mod profile;
pub mod project;
pub mod scene;
pub mod slice;
pub mod support;

// Convenience re-exports of the most used items at the crate root.
pub use error::{Error, Result};
pub use mesh::Mesh;
pub use mesh::export::export_stl;
pub use mesh::import::{import_3mf, import_obj, import_scene, import_stl};
pub use mesh::primitives::{cube, hollow_box, uv_sphere};
pub use profile::{Printer, Resin};
pub use scene::{Scene, SceneObject, Transform};
pub use slice::{Backend, Device, JobCtx, Layer, Run, SliceGrid, SliceOptions, SliceStats, slice};
