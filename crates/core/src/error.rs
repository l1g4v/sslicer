//! Error types for the sslicer core.
//!
//! Every fallible operation in the library returns [`Result`] with this error
//! type. Library code never panics on bad input files; malformed meshes and
//! profiles are reported as errors with enough context to find the problem.

use thiserror::Error;

/// Maximum accepted size of a single import file (2 GB, per spec section 8).
pub const MAX_FILE_SIZE: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum accepted number of triangles in one mesh (50 million, per spec).
pub const MAX_TRIANGLES: usize = 50_000_000;
/// Maximum accepted uncompressed size of a 3MF payload (4 GB, per spec).
pub const MAX_3MF_UNCOMPRESSED: u64 = 4 * 1024 * 1024 * 1024;

/// All errors returned by [`sslicer_core`](crate).
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    /// I/O error while reading or writing a file.
    #[error("{path}: {source}")]
    Io {
        /// Path being read or written.
        path: String,
        /// The underlying I/O error.
        source: std::io::Error,
    },

    /// The file extension is not one of the supported import formats.
    #[error("{path}: unsupported file format '{ext}' (expected .stl, .obj or .3mf)")]
    UnsupportedFormat {
        /// Path being imported.
        path: String,
        /// The unrecognized extension.
        ext: String,
    },

    /// The file exists but contains no data.
    #[error("{path}: file is empty")]
    EmptyFile {
        /// Path of the empty file.
        path: String,
    },

    /// The file is larger than the configured import limit.
    #[error("{path}: file is {size} bytes, limit is {limit} bytes")]
    FileTooLarge {
        /// Path of the oversized file.
        path: String,
        /// Actual size in bytes.
        size: u64,
        /// Limit in bytes.
        limit: u64,
    },

    /// The mesh content is invalid (empty, non-finite coordinates, bad indices).
    #[error("{path}: {source}")]
    Mesh {
        /// Path of the file the mesh came from.
        path: String,
        /// What is wrong with the mesh.
        source: MeshError,
    },

    /// A 3MF build item or component references an object that does not exist.
    #[error("{path}: build item references missing object id {id} in part '{part}'")]
    Missing3DfObject {
        /// Path of the 3MF file.
        path: String,
        /// Model part inside the archive that should hold the object.
        part: String,
        /// The missing object id.
        id: usize,
    },

    /// GPU slicing was requested but no adapter could be created.
    #[error("GPU slicing is not available: {reason}")]
    NoGpuAdapter {
        /// Why no adapter was found.
        reason: String,
    },

    /// An export was refused or failed (bad profile, mismatched layers, ...).
    #[error("export failed: {0}")]
    Export(String),

    /// The mesh is not a closed, consistently wound 2-manifold.
    #[error(
        "mesh is not manifold ({open_edges} open or misoriented edges, {shared_edges} over-shared edges{detail}); run repair first"
    )]
    NotManifold {
        /// Directed edges without an opposite partner.
        open_edges: usize,
        /// Directed edges used more than once.
        shared_edges: usize,
        /// Extra context from the geometry kernel.
        detail: String,
    },

    /// A model tool was given unusable parameters or cannot produce a result.
    #[error("{0}")]
    Prep(String),

    /// No cut plan makes every part fit the build volume.
    #[error("cannot split model: {0}")]
    Unsplittable(String),

    /// The job was cancelled by the user.
    #[error("cancelled")]
    Cancelled,

    /// A wgpu operation failed during GPU slicing.
    #[error("GPU slicing failed: {0}")]
    Gpu(String),
}

/// Problems found while validating a [`Mesh`](crate::mesh::Mesh).
#[derive(Debug, Clone, PartialEq, Error)]
pub enum MeshError {
    /// The mesh has no vertices at all.
    #[error("mesh has no vertices")]
    NoVertices,
    /// The mesh has vertices but no triangles.
    #[error("mesh has no triangles")]
    NoTriangles,
    /// A vertex coordinate is NaN or infinite.
    #[error("vertex {index} has a non-finite coordinate")]
    NonFiniteVertex {
        /// Index of the offending vertex.
        index: usize,
    },
    /// A triangle references a vertex index that does not exist.
    #[error(
        "triangle {triangle} references vertex {index}, but the mesh has only {count} vertices"
    )]
    IndexOutOfBounds {
        /// Index of the offending triangle.
        triangle: usize,
        /// The out-of-range vertex index.
        index: usize,
        /// Number of vertices in the mesh.
        count: usize,
    },
    /// The mesh exceeds the maximum triangle count.
    #[error("mesh has {count} triangles, limit is {limit}")]
    TooManyTriangles {
        /// Actual triangle count.
        count: usize,
        /// Configured limit.
        limit: usize,
    },
}

impl Error {
    /// Convenience constructor for I/O errors with path context.
    pub fn io(path: impl Into<String>, source: std::io::Error) -> Self {
        Error::Io {
            path: path.into(),
            source,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
