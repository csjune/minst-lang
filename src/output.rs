//! Publish completed outputs without truncating existing files or their hard links.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) fn reserve_output(dir: &Path, output: &Path, suffix: &str) -> io::Result<PathBuf> {
    // Batches can keep many siblings staged in the same directory.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    loop {
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".minst_out.{serial}{suffix}"));
        if path == output {
            continue;
        }
        match fs::File::create_new(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

pub(crate) fn output_parent(output: &Path) -> &Path {
    output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub(crate) struct StagedOutput {
    path: PathBuf,
    sibling: PathBuf,
    published: bool,
}

impl StagedOutput {
    fn new(path: &Path) -> io::Result<Self> {
        let sibling = reserve_output(output_parent(path), path, "")?;
        Ok(Self {
            path: path.to_owned(),
            sibling,
            published: false,
        })
    }

    /// Follow an existing symlink and keep the target's permission bits.
    pub(crate) fn text(output: &Path, text: &str) -> io::Result<Self> {
        let permissions = match output.metadata() {
            Ok(meta) if !meta.is_file() => return Err(io::ErrorKind::InvalidInput.into()),
            Ok(meta) if meta.permissions().readonly() => {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(meta) => Some(meta.permissions()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let resolved;
        let dest = if output.is_symlink() {
            resolved = output.canonicalize()?;
            &resolved
        } else {
            output
        };
        let stage = Self::new(dest)?;
        if let Some(mode) = permissions {
            fs::set_permissions(&stage.sibling, mode)?;
        }
        fs::write(&stage.sibling, text)?;
        Ok(stage)
    }

    pub(crate) fn publish(mut self) -> io::Result<()> {
        fs::rename(&self.sibling, &self.path)?;
        self.published = true;
        Ok(())
    }
}

impl Drop for StagedOutput {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_file(&self.sibling);
        }
    }
}

pub(crate) fn replace_output(
    output: &Path,
    write: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let stage = StagedOutput::new(output)?;
    write(&stage.sibling)?;
    stage.publish()
}
