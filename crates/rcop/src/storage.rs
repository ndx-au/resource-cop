#[cfg(not(target_os = "linux"))]
use rcop_core::storage::StorageRequest;
use std::path::PathBuf;

#[derive(Debug, clap::Args)]
pub struct StorageArgs {
    /// Place private job scratch below this Linux destination.
    #[arg(long)]
    pub destination: Option<PathBuf>,
    /// Expected build storage usage (bytes, K, M, G or T).
    #[arg(long, requires = "destination")]
    pub expected_bytes: Option<String>,
    /// Require an actual mount point containing the destination.
    #[arg(long, requires = "destination")]
    pub required_mount: Option<PathBuf>,
}

#[cfg(target_os = "linux")]
pub use rcop_linux::storage::Destination;
#[cfg(not(target_os = "linux"))]
pub struct Destination {
    pub request: StorageRequest,
}

impl StorageArgs {
    pub fn inspect(&self, need_disk: Option<u64>) -> Result<Option<Destination>, String> {
        let Some(path) = self.destination.as_deref() else {
            return Ok(None);
        };
        if need_disk.is_some() && self.expected_bytes.is_some() {
            return Err("choose --expected-bytes or --need-disk".into());
        }
        let estimate = self
            .expected_bytes
            .as_deref()
            .map(crate::parse_byte_size)
            .transpose()?
            .or(need_disk)
            .filter(|n| *n > 0)
            .ok_or("--destination requires a positive --expected-bytes")?;
        #[cfg(target_os = "linux")]
        return Destination::inspect(path, self.required_mount.as_deref(), estimate)
            .map(Some)
            .map_err(|err| format!("storage check failed: {err}"));
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (path, estimate);
            Err("destination admission requires Linux".into())
        }
    }
}
