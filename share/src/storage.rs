//! Crash-safe clip layout: stream to `.tmp-<id>/`, then rename to `clips/<id>/`.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::config::clips_dir;
use crate::AppError;

/// On-disk `meta.json` (SPEC §6.4). All fields required.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipMeta {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub bytes: u64,
    pub sha256: String,
    pub content_type: String,
}

pub fn tmp_dir(data_dir: &Path, id: &str) -> PathBuf {
    clips_dir(data_dir).join(format!(".tmp-{id}"))
}

pub fn published_dir(data_dir: &Path, id: &str) -> PathBuf {
    clips_dir(data_dir).join(id)
}

pub fn video_path(dir: &Path) -> PathBuf {
    dir.join("video.mp4")
}

pub fn meta_path(dir: &Path) -> PathBuf {
    dir.join("meta.json")
}

/// Streaming writer: hashes and counts bytes while flushing to disk.
/// Never buffers the whole video.
pub struct VideoWriter {
    file: tokio::fs::File,
    hasher: Sha256,
    bytes: u64,
    max: u64,
}

impl VideoWriter {
    pub async fn create(path: &Path, max: u64) -> Result<Self, AppError> {
        let file = tokio::fs::File::create(path).await.map_err(AppError::io)?;
        Ok(Self {
            file,
            hasher: Sha256::new(),
            bytes: 0,
            max,
        })
    }

    pub async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), AppError> {
        let added = chunk.len() as u64;
        let new_total = self.bytes.saturating_add(added);
        if new_total > self.max {
            return Err(AppError::PayloadTooLarge);
        }
        self.file.write_all(chunk).await.map_err(AppError::io)?;
        self.hasher.update(chunk);
        self.bytes = new_total;
        Ok(())
    }

    pub async fn finish(mut self) -> Result<(u64, String), AppError> {
        self.file.flush().await.map_err(AppError::io)?;
        let _ = self.file.sync_all().await;
        if self.bytes == 0 {
            return Err(AppError::BadRequest("empty upload"));
        }
        Ok((self.bytes, hex::encode(self.hasher.finalize())))
    }
}

/// SHA-256 + size of a file by streaming (used after optional remux).
pub async fn hash_file(path: &Path) -> Result<(u64, String), AppError> {
    let mut file = tokio::fs::File::open(path).await.map_err(AppError::io)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut bytes = 0u64;
    loop {
        let n = file.read(&mut buf).await.map_err(AppError::io)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        bytes += n as u64;
    }
    Ok((bytes, hex::encode(hasher.finalize())))
}

/// If `ffmpeg` is on PATH, remux with `+faststart` (copy only). On failure keep original.
pub async fn maybe_faststart(video: &Path) -> bool {
    let dest = video.with_file_name("video.faststart.mp4");
    let result = Command::new("ffmpeg")
        .arg("-y")
        .arg("-i")
        .arg(video)
        .arg("-c")
        .arg("copy")
        .arg("-movflags")
        .arg("+faststart")
        .arg(&dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .status()
        .await;

    match result {
        Ok(status) if status.success() => match tokio::fs::metadata(&dest).await {
            Ok(meta) if meta.len() > 0 => {
                if let Err(e) = tokio::fs::rename(&dest, video).await {
                    tracing::warn!("faststart replace failed: {e}");
                    let _ = tokio::fs::remove_file(&dest).await;
                    return false;
                }
                true
            }
            _ => {
                tracing::warn!("ffmpeg remux produced an empty file; keeping original");
                let _ = tokio::fs::remove_file(&dest).await;
                false
            }
        },
        Ok(status) => {
            tracing::warn!("ffmpeg remux failed ({status}); keeping original");
            let _ = tokio::fs::remove_file(&dest).await;
            false
        }
        Err(e) => {
            tracing::warn!("ffmpeg not available or failed to spawn: {e}");
            let _ = tokio::fs::remove_file(&dest).await;
            false
        }
    }
}

pub async fn write_meta(dir: &Path, meta: &ClipMeta) -> Result<(), AppError> {
    let json = serde_json::to_vec_pretty(meta).map_err(|e| AppError::Internal(e.to_string()))?;
    let path = meta_path(dir);
    let mut file = tokio::fs::File::create(&path).await.map_err(AppError::io)?;
    file.write_all(&json).await.map_err(AppError::io)?;
    file.flush().await.map_err(AppError::io)?;
    let _ = file.sync_all().await;
    Ok(())
}

pub async fn read_meta(dir: &Path) -> Result<ClipMeta, AppError> {
    let raw = tokio::fs::read(meta_path(dir))
        .await
        .map_err(|_| AppError::NotFound)?;
    serde_json::from_slice(&raw).map_err(|_| AppError::NotFound)
}

pub fn new_meta(id: String, title: String, bytes: u64, sha256: String) -> ClipMeta {
    ClipMeta {
        id,
        title,
        created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        bytes,
        sha256,
        content_type: "video/mp4".into(),
    }
}

pub async fn cleanup(dir: &Path) {
    if let Err(e) = tokio::fs::remove_dir_all(dir).await {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!("cleanup {}: {e}", dir.display());
        }
    }
}

pub async fn ensure_clips_dir(data_dir: &Path) -> Result<(), AppError> {
    tokio::fs::create_dir_all(clips_dir(data_dir))
        .await
        .map_err(AppError::io)
}
