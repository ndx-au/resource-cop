//! Measure the target in the invoking process and keep its ancestor open across admission.
use crate::telemetry::read_tmpfs_statvfs;
use rcop_core::storage::StorageRequest;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

pub struct Destination {
    pub request: StorageRequest,
    ancestor: File,
    suffix: PathBuf,
}

fn directory(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

fn mount_id(dir: &File) -> io::Result<u64> {
    fs::read_to_string(format!("/proc/self/fdinfo/{}", dir.as_raw_fd()))?
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok())
        .ok_or_else(|| io::Error::other("mount ID unavailable"))
}

fn pinned(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

fn free(path: &Path) -> io::Result<u64> {
    read_tmpfs_statvfs(path)
        .map(|s| s.available_bytes)
        .map_err(io::Error::other)
}

impl Destination {
    pub fn inspect(path: &Path, required: Option<&Path>, expected_bytes: u64) -> io::Result<Self> {
        if path.as_os_str().is_empty() || path.components().any(|c| c == Component::ParentDir) {
            return Err(io::Error::other(
                "empty destination or ambiguous parent traversal",
            ));
        }
        let path = std::path::absolute(path)?;
        let mut parent = path.as_path();
        loop {
            match fs::symlink_metadata(parent) {
                Ok(_) => break,
                Err(e) if e.kind() == ErrorKind::NotFound => parent = parent.parent().ok_or(e)?,
                Err(e) => return Err(e),
            }
        }
        let suffix = path.strip_prefix(parent).expect("ancestor").to_owned();
        let resolved = fs::canonicalize(parent)?;
        let ancestor = directory(&resolved)?;
        let id = mount_id(&ancestor)?;
        let required_mount = required.map(fs::canonicalize).transpose()?;
        if let Some(mount) = &required_mount {
            let actual = mount_id(&directory(mount)?)?;
            if actual != id
                || !resolved.starts_with(mount)
                || mount.parent().is_some_and(|p| {
                    directory(p)
                        .and_then(|d| mount_id(&d))
                        .ok()
                        .is_none_or(|mid| mid == actual)
                })
            {
                return Err(io::Error::other(
                    "required mount missing or does not contain destination",
                ));
            }
        }
        let request = StorageRequest {
            destination: resolved.join(&suffix),
            required_mount,
            filesystem: ancestor.metadata()?.dev(),
            mount_id: id,
            expected_bytes,
            available_bytes: free(&pinned(&ancestor))?,
            root_filesystem: fs::metadata("/")?.dev(),
            root_available_bytes: free(Path::new("/"))?,
        };
        Ok(Self {
            request,
            ancestor,
            suffix,
        })
    }

    pub fn recheck(&self, path: &Path, required: Option<&Path>) -> io::Result<Self> {
        let next = Self::inspect(path, required, self.request.expected_bytes)?;
        if next.request.mount_id != self.request.mount_id
            || next.request.filesystem != self.request.filesystem
            || next.request.root_filesystem != self.request.root_filesystem
            || next.request.destination != self.request.destination
            || next.request.required_mount != self.request.required_mount
            || next.suffix != self.suffix
            || next.ancestor.metadata()?.ino() != self.ancestor.metadata()?.ino()
        {
            return Err(io::Error::other(
                "destination or mount changed during admission",
            ));
        }
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn recheck_rejects_changed_mount_id_and_redirected_alias() {
        let root = tempfile::tempdir().unwrap();
        let alias = root.path().join("alias");
        symlink(root.path(), &alias).unwrap();
        let target = alias.join("nested/build");
        let mut dest = Destination::inspect(&target, None, 1).unwrap();
        assert!(dest.recheck(&target, None).is_ok());
        // Simulate remounting even the same device and directory under a new mount ID.
        dest.request.mount_id ^= 1;
        assert!(dest.recheck(&target, None).is_err());
        dest.request.mount_id ^= 1;
        let other = tempfile::tempdir().unwrap();
        symlink(other.path(), root.path().join("replacement")).unwrap();
        fs::rename(root.path().join("replacement"), alias).unwrap();
        assert!(dest.recheck(&target, None).is_err());
        assert!(!other.path().join("nested").exists());
    }
}
