//! HTTP handlers: upload (private), player + Range stream (public), health.

use std::io::SeekFrom;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use futures_util::StreamExt;
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::id::{new_public_id, parse_public_id};
use crate::storage::{
    cleanup, ensure_clips_dir, hash_file, maybe_faststart, new_meta, published_dir, read_meta,
    tmp_dir, video_path, write_meta, VideoWriter,
};
use crate::{AppError, AppState};

#[derive(Serialize)]
pub struct UploadResponse {
    pub id: String,
    pub url: String,
    pub title: String,
    pub bytes: u64,
}

pub async fn healthz() -> impl IntoResponse {
    (StatusCode::OK, "ok")
}

pub async fn not_found() -> impl IntoResponse {
    AppError::NotFound
}

pub async fn upload(
    State(state): State<AppState>,
    req: Request<Body>,
) -> Result<impl IntoResponse, AppError> {
    let headers = req.headers().clone();
    if !bearer_ok(&headers, &state.token) {
        return Err(AppError::Unauthorized);
    }

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let mime = mime_essence(content_type);

    ensure_clips_dir(&state.data_dir).await?;

    let id = new_public_id();
    let tmp = tmp_dir(&state.data_dir, &id);
    cleanup(&tmp).await;
    tokio::fs::create_dir_all(&tmp)
        .await
        .map_err(AppError::io)?;

    let video = video_path(&tmp);
    let result = async {
        let title = if mime.eq_ignore_ascii_case("multipart/form-data") {
            stream_multipart(&state, &headers, content_type, req.into_body(), &video).await?
        } else if mime.eq_ignore_ascii_case("video/mp4")
            || mime.eq_ignore_ascii_case("application/octet-stream")
        {
            let title = title_from_header(&headers);
            stream_raw(&state, req.into_body(), &video).await?;
            title
        } else {
            return Err(AppError::BadRequest("unsupported content type"));
        };

        maybe_faststart(&video).await;
        let (bytes, sha256) = hash_file(&video).await?;
        if bytes == 0 {
            return Err(AppError::BadRequest("empty upload"));
        }

        let title = if title.trim().is_empty() {
            "clip".to_string()
        } else {
            title
        };
        let meta = new_meta(id.clone(), title.clone(), bytes, sha256);
        write_meta(&tmp, &meta).await?;

        let dest = published_dir(&state.data_dir, &id);
        if tokio::fs::try_exists(&dest).await.unwrap_or(false) {
            return Err(AppError::Internal("id collision".into()));
        }
        tokio::fs::rename(&tmp, &dest).await.map_err(AppError::io)?;

        let url = format!("{}/w/{id}", state.public_base_url);
        Ok(UploadResponse {
            id,
            url,
            title,
            bytes,
        })
    }
    .await;

    match result {
        Ok(body) => Ok((StatusCode::CREATED, Json(body))),
        Err(e) => {
            cleanup(&tmp).await;
            Err(e)
        }
    }
}

async fn stream_raw(state: &AppState, body: Body, dest: &std::path::Path) -> Result<(), AppError> {
    let mut writer = VideoWriter::create(dest, state.max_upload_bytes).await?;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk: Bytes = chunk.map_err(|_| AppError::BadRequest("invalid body"))?;
        writer.write_chunk(&chunk).await?;
    }
    writer.finish().await?;
    Ok(())
}

async fn stream_multipart(
    state: &AppState,
    headers: &HeaderMap,
    content_type: &str,
    body: Body,
    dest: &std::path::Path,
) -> Result<String, AppError> {
    let boundary = multer::parse_boundary(content_type)
        .map_err(|_| AppError::BadRequest("invalid multipart boundary"))?;
    let mut multipart = multer::Multipart::new(body.into_data_stream(), boundary);

    let mut title = title_from_header(headers);
    let mut saw_file = false;

    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|_| AppError::BadRequest("invalid multipart"))?
    {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "file" | "video" => {
                if saw_file {
                    drain_field(&mut field).await?;
                    continue;
                }
                saw_file = true;
                let mut writer = VideoWriter::create(dest, state.max_upload_bytes).await?;
                while let Some(chunk) = field
                    .chunk()
                    .await
                    .map_err(|_| AppError::BadRequest("invalid multipart file"))?
                {
                    writer.write_chunk(&chunk).await?;
                }
                writer.finish().await?;
            }
            "title" => {
                title = read_title_field(&mut field).await?;
            }
            _ => drain_field(&mut field).await?,
        }
    }

    if !saw_file {
        return Err(AppError::BadRequest("empty upload"));
    }
    Ok(title)
}

async fn read_title_field(field: &mut multer::Field<'_>) -> Result<String, AppError> {
    let mut buf = Vec::new();
    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|_| AppError::BadRequest("invalid title"))?
    {
        if buf.len().saturating_add(chunk.len()) > 4096 {
            return Err(AppError::BadRequest("title too long"));
        }
        buf.extend_from_slice(&chunk);
    }
    let raw = String::from_utf8_lossy(&buf);
    Ok(sanitize_title(&raw))
}

async fn drain_field(field: &mut multer::Field<'_>) -> Result<(), AppError> {
    while field
        .chunk()
        .await
        .map_err(|_| AppError::BadRequest("invalid multipart"))?
        .is_some()
    {}
    Ok(())
}

pub async fn watch(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
) -> Result<Response, AppError> {
    let id = parse_public_id(&raw_id).ok_or(AppError::NotFound)?;
    let dir = published_dir(&state.data_dir, &id);
    let meta = read_meta(&dir).await?;
    if !tokio::fs::try_exists(video_path(&dir))
        .await
        .unwrap_or(false)
    {
        return Err(AppError::NotFound);
    }

    let title = escape_html(&meta.title);
    let html = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>{title}</title>\n</head>\n<body>\n<h1>{title}</h1>\n<video controls preload=\"metadata\" src=\"/v/{id}\"></video>\n</body>\n</html>\n"
    );
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        html,
    )
        .into_response())
}

pub async fn video(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let id = parse_public_id(&raw_id).ok_or(AppError::NotFound)?;
    let path = video_path(&published_dir(&state.data_dir, &id));
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|_| AppError::NotFound)?;
    let size = file.metadata().await.map_err(AppError::io)?.len();

    let range_hdr = headers.get(header::RANGE).and_then(|v| v.to_str().ok());

    if let Some(range) = range_hdr {
        let (start, end) = match parse_byte_range(range, size) {
            Ok(span) => span,
            Err(()) => {
                return Ok((
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [
                        (header::CONTENT_RANGE, format!("bytes */{size}")),
                        (header::ACCEPT_RANGES, "bytes".into()),
                        (header::CONTENT_TYPE, "video/mp4".into()),
                    ],
                    Body::empty(),
                )
                    .into_response());
            }
        };
        let length = end - start + 1;
        let mut file = file;
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(AppError::io)?;
        let limited = file.take(length);
        let body = Body::from_stream(ReaderStream::new(limited));
        return Ok((
            StatusCode::PARTIAL_CONTENT,
            [
                (header::CONTENT_TYPE, "video/mp4".into()),
                (header::ACCEPT_RANGES, "bytes".into()),
                (header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}")),
                (header::CONTENT_LENGTH, length.to_string()),
            ],
            body,
        )
            .into_response());
    }

    let body = Body::from_stream(ReaderStream::new(file));
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "video/mp4".to_string()),
            (header::ACCEPT_RANGES, "bytes".to_string()),
            (header::CONTENT_LENGTH, size.to_string()),
        ],
        body,
    )
        .into_response())
}

fn bearer_ok(headers: &HeaderMap, expected: &str) -> bool {
    let Some(val) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let rest = val
        .strip_prefix("Bearer ")
        .or_else(|| val.strip_prefix("bearer "))
        .or_else(|| val.strip_prefix("BEARER "));
    let Some(rest) = rest else {
        return false;
    };
    token_eq(rest.trim(), expected)
}

fn token_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

fn mime_essence(content_type: &str) -> &str {
    content_type
        .split(';')
        .next()
        .unwrap_or(content_type)
        .trim()
}

fn title_from_header(headers: &HeaderMap) -> String {
    headers
        .get("x-title")
        .and_then(|v| v.to_str().ok())
        .map(sanitize_title)
        .unwrap_or_default()
}

fn sanitize_title(s: &str) -> String {
    s.chars()
        .filter(|c| *c != '\r' && *c != '\n')
        .take(200)
        .collect()
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Inclusive start/end. `Err(())` → 416.
fn parse_byte_range(header: &str, size: u64) -> Result<(u64, u64), ()> {
    let spec = header.strip_prefix("bytes=").ok_or(())?;
    let spec = spec.split(',').next().unwrap_or(spec).trim();
    if spec.is_empty() || size == 0 {
        return Err(());
    }
    if let Some(suffix) = spec.strip_prefix('-') {
        let n: u64 = suffix.parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        let start = size.saturating_sub(n);
        return Ok((start, size - 1));
    }
    let (start_s, end_s) = spec.split_once('-').ok_or(())?;
    let start: u64 = start_s.parse().map_err(|_| ())?;
    if start >= size {
        return Err(());
    }
    let end = if end_s.is_empty() {
        size - 1
    } else {
        let end: u64 = end_s.parse().map_err(|_| ())?;
        if end < start {
            return Err(());
        }
        end.min(size - 1)
    };
    Ok((start, end))
}
