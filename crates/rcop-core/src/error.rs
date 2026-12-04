use thiserror::Error;

/// Core domain and configuration errors for `resource-cop`.
#[derive(Debug, Error)]
pub enum CoreError {
    /// Failed to read a configuration or system file.
    #[error("I/O error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },

    /// Failed to parse TOML configuration.
    #[error("invalid TOML configuration in {path}: {message}")]
    TomlParse { path: String, message: String },

    /// Configuration failed semantic validation.
    #[error("invalid configuration: {0}")]
    Validation(String),

    /// Platform hardware detection failed.
    #[error("hardware detection error: {0}")]
    HardwareDetection(String),
}
