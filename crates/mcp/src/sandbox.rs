//! File access rules: only inside the allowed folders, after resolving symlinks
//! and `..`.
// ponytail: checks happen before the file is opened, so another local process
// that swaps a folder for a symlink in between is not stopped. Use openat2
// (RESOLVE_BENEATH) if the folders are ever shared with untrusted users.

use std::path::{Path, PathBuf};

pub struct Sandbox {
    /// Canonical folders; relative paths are taken from the first.
    roots: Vec<PathBuf>,
}

impl Sandbox {
    /// Uses `dirs`, or the default projects folder when there are none.
    pub fn new(dirs: &[PathBuf]) -> Result<Self, String> {
        let roots = if dirs.is_empty() {
            vec![default_dir()?]
        } else {
            dirs.to_vec()
        };
        let roots = roots
            .iter()
            .map(|d| match d.canonicalize() {
                Ok(c) if c.is_dir() => Ok(c),
                Ok(_) => Err(format!("{} is not a folder", d.display())),
                Err(e) => Err(format!("{}: {e}", d.display())),
            })
            .collect::<Result<_, _>>()?;
        Ok(Sandbox { roots })
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    fn denied(&self, path: &str) -> String {
        let roots: Vec<_> = self.roots.iter().map(|r| r.display().to_string()).collect();
        // The same text for "missing" and "outside", so nothing leaks about
        // files elsewhere.
        format!(
            "{path}: not found inside the allowed folders ({})",
            roots.join(", ")
        )
    }

    fn resolve(&self, path: &Path) -> Option<PathBuf> {
        let real = self.roots[0].join(path).canonicalize().ok()?;
        self.roots
            .iter()
            .any(|r| real.starts_with(r))
            .then_some(real)
    }

    /// An existing regular file to read.
    pub fn read(&self, path: &str) -> Result<PathBuf, String> {
        self.resolve(Path::new(path))
            .filter(|p| p.is_file())
            .ok_or_else(|| self.denied(path))
    }

    /// A file to create, or to replace when `overwrite` is set. Its folder must exist.
    pub fn write(&self, path: &str, overwrite: bool) -> Result<PathBuf, String> {
        let given = Path::new(path);
        let name = given
            .file_name()
            .ok_or_else(|| format!("{path}: not a file name"))?;
        if cfg!(windows) && name.to_string_lossy().contains(':') {
            return Err(format!("{path}: not a file name"));
        }
        let parent = given.parent().unwrap_or(Path::new(""));
        let target = self
            .resolve(parent)
            .filter(|p| p.is_dir())
            .ok_or_else(|| self.denied(path))?
            .join(name);
        match target.symlink_metadata() {
            Err(_) => Ok(target),
            Ok(m) if !m.is_file() => Err(format!("{path}: exists and is not a regular file")),
            Ok(_) if !overwrite => Err(format!(
                "{path}: already exists; pass overwrite: true to replace it"
            )),
            Ok(_) => Ok(target),
        }
    }
}

/// `sslicer/projects` in the user data folder, created on first use and readable
/// only by the user.
fn default_dir() -> Result<PathBuf, String> {
    let var = |k| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let data = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|h| h.join(".local/share")))
    };
    let dir = data
        .ok_or("no user data folder found; pass --allow-dir")?
        .join("sslicer")
        .join("projects");
    let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&dir).map_err(fail)?;
    if dir.symlink_metadata().map_err(fail)?.is_symlink() {
        return Err(format!(
            "{} is a symlink; pass its target with --allow-dir",
            dir.display()
        ));
    }
    // It may have existed with wider permissions.
    #[cfg(unix)]
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .map_err(fail)?;
    Ok(dir)
}
