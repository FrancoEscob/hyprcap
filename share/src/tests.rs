//! Share service HTTP tests (SPEC §8.1). Temp `DATA_DIR`; no VPS.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

use crate::{app, AppState};

const TOKEN: &str = "test-token";

fn state(dir: &TempDir, max_upload_bytes: u64) -> AppState {
    AppState {
        token: TOKEN.into(),
        data_dir: dir.path().to_path_buf(),
        public_base_url: "http://127.0.0.1:8787".into(),
        max_upload_bytes,
    }
}

async fn send(state: AppState, req: Request<Body>) -> (StatusCode, Vec<u8>, axum::http::HeaderMap) {
    let resp = app(state).oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes()
        .to_vec();
    (status, bytes, headers)
}

fn raw_upload(auth: Option<&str>, body: Vec<u8>, title: &str) -> Request<Body> {
    let mut b = Request::builder()
        .method("POST")
        .uri("/api/upload")
        .header(header::CONTENT_TYPE, "video/mp4")
        .header("X-Title", title);
    if let Some(a) = auth {
        b = b.header(header::AUTHORIZATION, a);
    }
    b.body(Body::from(body)).expect("request")
}

async fn upload_ok(dir: &TempDir, payload: &[u8], title: &str) -> Value {
    let (status, body, _) = send(
        state(dir, 1024 * 1024),
        raw_upload(Some(&format!("Bearer {TOKEN}")), payload.to_vec(), title),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    serde_json::from_slice(&body).expect("json")
}

fn published_ids(dir: &TempDir) -> Vec<String> {
    let clips = dir.path().join("clips");
    let Ok(rd) = std::fs::read_dir(&clips) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if ent.path().is_dir() {
            ids.push(name);
        }
    }
    ids
}

#[tokio::test]
async fn s1_upload_without_authorization_is_401() {
    let dir = TempDir::new().unwrap();
    let (status, _, _) = send(state(&dir, 1024), raw_upload(None, vec![1, 2, 3], "t")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(published_ids(&dir).is_empty(), "no clip on 401");
}

#[tokio::test]
async fn s2_upload_wrong_bearer_is_401() {
    let dir = TempDir::new().unwrap();
    let (status, _, _) = send(
        state(&dir, 1024),
        raw_upload(Some("Bearer wrong-token"), vec![1, 2, 3], "t"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(published_ids(&dir).is_empty());
}

#[tokio::test]
async fn s3_s6_upload_writes_meta_and_video() {
    let dir = TempDir::new().unwrap();
    let payload = b"fake-mp4-payload-for-share-tests";
    let json = upload_ok(&dir, payload, "demo-clip").await;

    let id = json["id"].as_str().expect("id");
    assert_eq!(id.len(), 26);
    assert!(
        !id.contains("rec-"),
        "public id must not be a local filename"
    );
    assert_eq!(
        json["url"].as_str(),
        Some(format!("http://127.0.0.1:8787/w/{id}").as_str())
    );
    assert_eq!(json["title"].as_str(), Some("demo-clip"));
    assert_eq!(json["bytes"].as_u64(), Some(payload.len() as u64));

    let clip = dir.path().join("clips").join(id);
    let video = clip.join("video.mp4");
    let meta_path = clip.join("meta.json");
    assert!(video.is_file(), "video.mp4 missing");
    assert!(std::fs::metadata(&video).unwrap().len() > 0);
    let meta: Value = serde_json::from_slice(&std::fs::read(&meta_path).unwrap()).unwrap();
    for key in [
        "id",
        "title",
        "created_at",
        "bytes",
        "sha256",
        "content_type",
    ] {
        assert!(meta.get(key).is_some(), "meta.json missing {key}: {meta}");
    }
    assert_eq!(meta["id"], id);
    assert_eq!(meta["title"], "demo-clip");
    assert_eq!(meta["content_type"], "video/mp4");
    assert_eq!(meta["bytes"].as_u64(), Some(payload.len() as u64));
    let sha = meta["sha256"].as_str().unwrap();
    assert_eq!(sha.len(), 64);
    assert!(sha.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(sha, sha.to_ascii_lowercase());
    let created = meta["created_at"].as_str().unwrap();
    assert!(
        created.ends_with('Z'),
        "created_at should be UTC RFC3339: {created}"
    );
}

#[tokio::test]
async fn s3_multipart_upload_accepted() {
    let dir = TempDir::new().unwrap();
    let boundary = "----hyprcapTestBoundary";
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Disposition: form-data; name=\"title\"\r\n\r\n");
    body.extend_from_slice(b"from-form\r\n");
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"file\"; filename=\"clip.mp4\"\r\n",
    );
    body.extend_from_slice(b"Content-Type: video/mp4\r\n\r\n");
    body.extend_from_slice(b"multipart-bytes");
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let req = Request::builder()
        .method("POST")
        .uri("/api/upload")
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap();
    let (status, bytes, _) = send(state(&dir, 1024 * 1024), req).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["title"], "from-form");
    assert_eq!(
        json["bytes"].as_u64(),
        Some(b"multipart-bytes".len() as u64)
    );
}

#[tokio::test]
async fn s4_missing_clip_is_404() {
    let dir = TempDir::new().unwrap();
    let missing = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    for uri in [format!("/w/{missing}"), format!("/v/{missing}")] {
        let req = Request::builder().uri(&uri).body(Body::empty()).unwrap();
        let (status, _, _) = send(state(&dir, 1024), req).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn s5_range_header_returns_206() {
    let dir = TempDir::new().unwrap();
    let payload: Vec<u8> = (0u8..64).collect();
    let json = upload_ok(&dir, &payload, "range").await;
    let id = json["id"].as_str().unwrap();

    let req = Request::builder()
        .uri(format!("/v/{id}"))
        .header(header::RANGE, "bytes=0-10")
        .body(Body::empty())
        .unwrap();
    let (status, body, headers) = send(state(&dir, 1024 * 1024), req).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body.len(), 11);
    assert_eq!(body, &payload[0..=10]);
    assert_eq!(
        headers
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok()),
        Some("bytes 0-10/64")
    );
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("video/mp4")
    );
}

#[tokio::test]
async fn s7_oversize_is_413_and_unpublished() {
    let dir = TempDir::new().unwrap();
    let (status, _, _) = send(
        state(&dir, 8),
        raw_upload(Some(&format!("Bearer {TOKEN}")), vec![0u8; 16], "big"),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(published_ids(&dir).is_empty());
    let clips = dir.path().join("clips");
    if clips.is_dir() {
        for ent in std::fs::read_dir(&clips).unwrap().flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            assert!(
                !name.starts_with(".tmp-") || !ent.path().exists(),
                "temp dir leaked: {name}"
            );
        }
    }
}

#[tokio::test]
async fn s8_invalid_id_is_404_no_escape() {
    let dir = TempDir::new().unwrap();
    // Path-escape and local filenames must never become filesystem lookups.
    for uri in ["/w/../etc", "/w/..", "/w/rec-20260820-203000", "/v/../etc"] {
        let Ok(req) = Request::builder().uri(uri).body(Body::empty()) else {
            continue;
        };
        let (status, _, _) = send(state(&dir, 1024), req).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn healthz_ok() {
    let dir = TempDir::new().unwrap();
    let req = Request::builder()
        .uri("/healthz")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(state(&dir, 1024), req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"ok");
}

#[tokio::test]
async fn watch_page_has_title_and_video() {
    let dir = TempDir::new().unwrap();
    let json = upload_ok(&dir, b"player-bytes", "Watch <Title>").await;
    let id = json["id"].as_str().unwrap();
    let req = Request::builder()
        .uri(format!("/w/{id}"))
        .body(Body::empty())
        .unwrap();
    let (status, body, headers) = send(state(&dir, 1024 * 1024), req).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .starts_with("text/html"));
    let html = String::from_utf8(body).unwrap();
    assert!(html.contains("Watch &lt;Title&gt;"));
    assert!(html.contains(&format!(
        "<video controls preload=\"metadata\" src=\"/v/{id}\">"
    )));
    assert!(!html.to_lowercase().contains("dashboard"));
}

#[tokio::test]
async fn empty_body_is_400() {
    let dir = TempDir::new().unwrap();
    let (status, _, _) = send(
        state(&dir, 1024),
        raw_upload(Some(&format!("Bearer {TOKEN}")), Vec::new(), "empty"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(published_ids(&dir).is_empty());
}
