//! Share helpers and GUI-side upload client.
//!
//! Pure enablement / URL join are unit-tested without network.
//! [`upload_file`] is a blocking HTTP call — run it on a worker thread only.

use std::fs::File;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

/// True when both share origin and token are configured (non-empty after trim).
pub fn share_enabled(base_url: Option<&str>, token: Option<&str>) -> bool {
    nonempty(base_url) && nonempty(token)
}

fn nonempty(s: Option<&str>) -> bool {
    s.map(str::trim).filter(|s| !s.is_empty()).is_some()
}

/// `{base}/w/{id}` with a single slash even if `base` already ends with `/`.
pub fn join_watch_url(base: &str, id: &str) -> String {
    format!("{}/w/{}", base.trim().trim_end_matches('/'), id.trim())
}

/// `{base}/api/upload` — same slash rule as [`join_watch_url`].
pub fn join_upload_url(base: &str) -> String {
    format!("{}/api/upload", base.trim().trim_end_matches('/'))
}

/// Display title for a clip: file stem, or `"clip"` if missing.
pub fn title_from_path(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("clip")
        .to_string()
}

/// JSON body returned by `POST /api/upload` on success.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UploadResponse {
    pub id: String,
    pub url: String,
    pub title: String,
    pub bytes: u64,
}

/// Stream `path` to the share service. Blocking. Do not call on the GTK thread.
///
/// Uses a raw `video/mp4` body + `X-Title` (SPEC §7.4). Does not `read_to_end`.
pub fn upload_file(
    base_url: &str,
    token: &str,
    path: &Path,
    title: &str,
) -> Result<UploadResponse, String> {
    let url = join_upload_url(base_url);
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let title = sanitize_title_header(title);

    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(600))
        .build();

    let resp = agent
        .post(&url)
        .set("Authorization", &format!("Bearer {}", token.trim()))
        .set("Content-Type", "video/mp4")
        .set("X-Title", &title)
        .send(file)
        .map_err(|e| format!("upload: {e}"))?;

    let status = resp.status();
    if !(200..300).contains(&status) {
        let body = resp.into_string().unwrap_or_default();
        let snippet: String = body.chars().take(200).collect();
        return Err(format!("HTTP {status}: {snippet}"));
    }

    let parsed: UploadResponse = resp
        .into_json()
        .map_err(|e| format!("decode upload response: {e}"))?;
    if parsed.url.trim().is_empty() {
        if parsed.id.trim().is_empty() {
            return Err("upload response missing url and id".into());
        }
        return Ok(UploadResponse {
            url: join_watch_url(base_url, &parsed.id),
            ..parsed
        });
    }
    Ok(parsed)
}

/// Strip CR/LF so `X-Title` cannot split headers.
fn sanitize_title_header(title: &str) -> String {
    title
        .chars()
        .filter(|c| *c != '\r' && *c != '\n')
        .take(200)
        .collect()
}

/// Best-effort `wl-copy` of `text`. Soft-fail; never panics.
pub fn copy_text_wl(text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut child = Command::new("wl-copy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("wl-copy: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| format!("wl-copy write: {e}"))?;
    }
    match child.wait() {
        Ok(st) if st.success() => Ok(()),
        Ok(st) => Err(format!("wl-copy exit {st}")),
        Err(e) => Err(format!("wl-copy wait: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn c4_join_watch_url_slash_variants() {
        assert_eq!(
            join_watch_url("http://127.0.0.1:8787", "01ARZ3NDEKTSV4RRFFQ69G5FAV"),
            "http://127.0.0.1:8787/w/01ARZ3NDEKTSV4RRFFQ69G5FAV"
        );
        assert_eq!(
            join_watch_url("http://127.0.0.1:8787/", "01ARZ3NDEKTSV4RRFFQ69G5FAV"),
            "http://127.0.0.1:8787/w/01ARZ3NDEKTSV4RRFFQ69G5FAV"
        );
        assert_eq!(
            join_watch_url("https://cap.example.com///", "abc"),
            "https://cap.example.com/w/abc"
        );
        assert_eq!(
            join_upload_url("http://127.0.0.1:8787/"),
            "http://127.0.0.1:8787/api/upload"
        );
    }

    #[test]
    fn c5_share_enabled_matrix() {
        let cases: &[(Option<&str>, Option<&str>, bool)] = &[
            (None, None, false),
            (Some(""), Some("tok"), false),
            (Some("http://x"), Some(""), false),
            (Some("   "), Some("tok"), false),
            (Some("http://x"), Some("   "), false),
            (Some("http://x"), Some("tok"), true),
            (Some(" http://x "), Some(" tok "), true),
            (Some("http://x"), None, false),
            (None, Some("tok"), false),
        ];
        for &(base, token, want) in cases {
            assert_eq!(
                share_enabled(base, token),
                want,
                "base={base:?} token={token:?}"
            );
        }
    }

    #[test]
    fn title_from_path_uses_stem() {
        assert_eq!(
            title_from_path(Path::new("/home/u/Videos/rec-20260820-203000.mp4")),
            "rec-20260820-203000"
        );
        assert_eq!(title_from_path(Path::new("clip")), "clip");
        assert_eq!(title_from_path(&PathBuf::from("")), "clip");
    }

    #[test]
    fn sanitize_title_strips_newlines() {
        assert_eq!(sanitize_title_header("a\r\nb"), "ab");
        assert_eq!(sanitize_title_header("ok"), "ok");
    }
}
