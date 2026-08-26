//! Environment config for the share service (SPEC §6.1).

use std::env;
use std::path::{Path, PathBuf};

/// Default bind address (loopback). Docker compose overrides to `0.0.0.0:8787`.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:8787";
/// 500 MiB hard cap while streaming.
pub const DEFAULT_MAX_UPLOAD_BYTES: u64 = 524_288_000;

/// Process config loaded from the environment.
#[derive(Debug, Clone)]
pub struct Config {
    pub token: String,
    pub data_dir: PathBuf,
    pub listen: String,
    pub public_base_url: String,
    pub max_upload_bytes: u64,
}

impl Config {
    /// Load from env. Refuses to start if `SHARE_TOKEN` is missing or empty.
    pub fn from_env() -> Result<Self, String> {
        let token = env::var("SHARE_TOKEN").unwrap_or_default();
        let token = token.trim().to_string();
        if token.is_empty() {
            return Err("SHARE_TOKEN is required and must be non-empty".into());
        }

        let data_dir = env::var("DATA_DIR")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "./data".into());

        let listen = env::var("LISTEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_LISTEN.into());

        let public_base_url = env::var("PUBLIC_BASE_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("http://{listen}"));

        let max_upload_bytes = match env::var("MAX_UPLOAD_BYTES") {
            Ok(s) if !s.trim().is_empty() => s
                .trim()
                .parse::<u64>()
                .map_err(|_| "MAX_UPLOAD_BYTES must be a positive integer".to_string())?,
            _ => DEFAULT_MAX_UPLOAD_BYTES,
        };

        Ok(Self {
            token,
            data_dir: PathBuf::from(data_dir),
            listen,
            public_base_url,
            max_upload_bytes,
        })
    }

    pub fn clips_dir(&self) -> PathBuf {
        clips_dir(&self.data_dir)
    }
}

pub fn clips_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("clips")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_env_requires_token() {
        // Isolated: only check the empty-token branch via a direct struct of the error path.
        // Full env mutation is process-global; HTTP tests cover runtime wiring.
        let prev = env::var("SHARE_TOKEN").ok();
        env::remove_var("SHARE_TOKEN");
        let err = Config::from_env().unwrap_err();
        assert!(err.contains("SHARE_TOKEN"), "{err}");
        match prev {
            Some(v) => env::set_var("SHARE_TOKEN", v),
            None => env::remove_var("SHARE_TOKEN"),
        }
    }

    #[test]
    fn clips_dir_is_under_data() {
        assert_eq!(
            clips_dir(Path::new("/var/lib/share")),
            PathBuf::from("/var/lib/share/clips")
        );
    }
}
