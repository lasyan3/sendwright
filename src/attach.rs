//! Files of this computer that a request sends.
use anyhow::{Context, Result, bail};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

/// Files are loaded in memory: this is the most one request can send, all files together.
pub const MAX_UPLOAD: u64 = 200 * 1024 * 1024;

/// A file that a request is about to send.
#[derive(Clone, Debug, PartialEq)]
pub struct Attachment {
    /// Full path, links followed.
    pub path: PathBuf,
    /// `None` for a network path, which is not accessed before the user accepts it.
    pub size: Option<u64>,
}

/// Windows path to another computer: merely opening it sends the credentials of the session to that computer.
pub fn is_network_path(path: &str) -> bool {
    let path = path.replace('/', "\\");
    let Some(rest) = path.strip_prefix(r"\\") else { return false };
    // `\\?\C:\…` is only the long form of a local path.
    !rest.strip_prefix(r"?\").is_some_and(|local| local.chars().nth(1) == Some(':')) && !is_device_path(&path)
}

/// Windows device, such as `\\.\PhysicalDrive0`.
pub fn is_device_path(path: &str) -> bool {
    let path = path.replace('/', "\\").to_ascii_lowercase();
    path.starts_with(r"\\.\") || path.starts_with(r"\\?\globalroot")
}

/// Path without the Windows long path prefix.
pub fn shown(path: &Path) -> String {
    let path = path.display().to_string();
    path.strip_prefix(r"\\?\").filter(|p| !p.starts_with("UNC")).map_or_else(|| path.clone(), str::to_owned)
}

impl Attachment {
    /// Finds the file a request names, and refuses what cannot or should not be sent.
    pub fn resolve(path: &str) -> Result<Self> {
        if path.is_empty() {
            bail!("no file chosen");
        }
        if cfg!(windows) && is_device_path(path) {
            bail!("“{path}” is a device, not a file: it cannot be sent");
        }
        if cfg!(windows) && is_network_path(path) {
            return Ok(Self { path: path.into(), size: None });
        }
        // It would depend on the folder the application was started from.
        if !Path::new(path).is_absolute() {
            bail!("“{path}” is not a full path: choose the file again");
        }
        let real = fs::canonicalize(path).with_context(|| format!("file “{path}”"))?;
        let size = regular_size(&real)?;
        Ok(Self { path: real, size: Some(size) })
    }

    /// Reads the file, taking its size from what the request can still send.
    pub fn read(&self, budget: &mut u64) -> Result<Vec<u8>> {
        let name = shown(&self.path);
        // Checked before opening: opening a pipe would wait for a writer.
        regular_size(&self.path)?;
        let file = File::open(&self.path).with_context(|| format!("reading {name}"))?;
        let mut content = vec![];
        // The size given by the system is not trusted: the file can grow, and some report none.
        file.take(*budget + 1).read_to_end(&mut content).with_context(|| format!("reading {name}"))?;
        *budget = budget.checked_sub(content.len() as u64).with_context(|| too_large(&name))?;
        Ok(content)
    }
}

fn too_large(name: &str) -> String {
    format!("“{name}”: a request cannot send more than {} MB of files", MAX_UPLOAD / 1024 / 1024)
}

fn regular_size(path: &Path) -> Result<u64> {
    let name = shown(path);
    let metadata = fs::metadata(path).with_context(|| format!("file “{name}”"))?;
    if !metadata.is_file() {
        bail!("“{name}” is not a regular file (folder, device or pipe): it cannot be sent");
    }
    if metadata.len() > MAX_UPLOAD {
        bail!(too_large(&name));
    }
    Ok(metadata.len())
}
