# Hyprcap Share MVP — Spec

**Status:** `done` (code + tests; VPS deploy still needs CONFIRM)  
**Parent:** `SPEC.md` v1 (daemon-on-demand, GUI is a client view)  
**Date decisions closed:** 2026-08-20  
**Project path:** `~/Projects/record-ui`  
**Branch:** `feat/share-mvp`

This document is the **normative product + architecture slice** for Share MVP only. It does **not** rewrite the v1 recorder spec. Where this file and runtime code disagree on Share intent, **this file wins**.

Hyprcap remains the recorder. Share is a **separate HTTP service** in-repo (`share/`) plus a thin GUI/config client.

---

## 1. Problem

After a recording, Hyprcap copies a **local path** (`~/Videos/rec-YYYYMMDD-HHMMSS.mp4`) and offers Open file / Open folder. That is enough for the author, not for sending a clip to someone else.

The user wants a **Loom-like but local OSS** loop:

1. Record on Hyprland.
2. Click **Share**.
3. Clip is uploaded to **their** VPS.
4. Anyone with the URL sees a **minimal browser player** (title + video).

No SaaS. No reuse of Cap, SendRec, Chibisafe, Zipline, PicoShare, PictShare, or the existing VPS Filebrowser (`filedrop` at `/opt/filedrop`). Do **not** store video blobs in Convex.

---

## 2. Goals

| ID | Goal |
|----|------|
| G1 | After a successful recording, GUI **Share** uploads the last file to the user’s share service. |
| G2 | Upload is authenticated (bearer/token). Public pages have **no listing**. |
| G3 | Public URL uses an **opaque id** (ULID). Never the local `rec-YYYYMMDD-…` filename. |
| G4 | `GET /w/<id>` is a minimal HTML player: title + `<video controls>` → `/v/<id>`. |
| G5 | `GET /v/<id>` streams MP4 with HTTP **Range** (seek). |
| G6 | Upload is streamed (do not load the whole MP4 in RAM). Max size ~500MB. |
| G7 | If `ffmpeg` is available, remux with `-movflags +faststart` (no transcode). |
| G8 | Share is optional: missing config → button disabled / no upload path. |
| G9 | GUI upload must **not** block the session server or recording loop (background thread / existing worker pattern). |
| G10 | Deploy-later docs (Docker + bind `127.0.0.1`, Cloudflare hostname later). **No VPS mutation in this slice.** |

---

## 3. Non-goals (not now)

- Dashboard, library, search, delete UI, accounts, comments.
- Edit, trim, captions, transcription, AI summary.
- Transcoding / quality ladders / HLS / DASH.
- Replacing Filebrowser / filedrop.
- Auto-deploy, `docker compose up` on the VPS, cloudflared hostname apply.
- Convex (or any cloud blob store) for video bytes.
- Sharing from CLI (`hyprcap share`) — GUI only in MVP (CLI can be a later ticket).
- Rewriting the v1 recorder process model.

---

## 4. Product flow

```
Idle + last_path + share config
        │
        ▼
   [ Share ]  ──background upload──►  POST /api/upload
        │                                      │
        │                                      ▼
        │                              data/clips/<ulid>/
        │                                video.mp4
        │                                meta.json
        │                                      │
        ▼                                      ▼
  copy PUBLIC_BASE_URL/w/<id>            GET /w/<id>  (anyone)
  show URL in GUI                        GET /v/<id>  (Range)
```

**Enablement:** Share is enabled iff `last_path` is set **and** both `share_base_url` and `share_token` are non-empty after trim.

**Title:** default = file stem of `last_path` (e.g. `rec-20260820-203000`). Title is display-only; it is **not** the public id.

**Success:** copy the watch URL to the clipboard (`wl-copy`, best effort) and show it in the GUI (selectable). Recording success path still copies the **file path** as today; Share copies the **URL** after upload.

**Failure:** status label with a clear error; last file and Open file / Open folder unchanged.

---

## 5. Architecture

### 5.1 Process model (unchanged)

Hyprcap v1 process model still applies:

- Session **server** owns `Recorder` and `wf-recorder`.
- GUI is a **client view**. Closing the window does not stop recording.
- Share upload is a **GUI-side** HTTP client on a worker thread. It must not send IPC that blocks the accept loop, and must not run on the GTK thread.

### 5.2 Components

| Component | Location | Role |
|-----------|----------|------|
| `hyprcap-share` | `share/` | Tiny Rust HTTP service (axum). Owns disk layout + player. |
| Hyprcap config | `src/config.rs` | Optional `share_base_url`, `share_token`. |
| Hyprcap share helpers | `src/share.rs` | Pure URL join / enablement + streaming upload (unit-tested without network). |
| Hyprcap GUI | `src/ui.rs` | Share button + status; enqueue upload on existing worker pattern. |

Language: **Rust** for the share service (matches the repo). Do not add TypeScript/Convex.

### 5.3 Trust boundary

- `POST /api/upload` is **private**: requires `Authorization: Bearer <SHARE_TOKEN>`.
- `GET /w/<id>` and `GET /v/<id>` are **public** if the id is known (capability URL).
- No index, no directory listing, no `/api/list`.
- Guessing ids is hard (ULID, 128-bit entropy). Still: treat URLs as secrets-ish; do not log tokens.

---

## 6. Share service (normative)

### 6.1 Config (environment)

| Variable | Required | Default | Meaning |
|----------|----------|---------|---------|
| `SHARE_TOKEN` | **yes** | — | Bearer token for upload. Refuse to start if empty. |
| `DATA_DIR` | no | `./data` | Root for `clips/`. Created if missing. |
| `LISTEN` | no | `127.0.0.1:8787` | Bind address. Production: loopback only. |
| `PUBLIC_BASE_URL` | no | `http://<LISTEN>` | Origin used in JSON `url` (no trailing slash). |
| `MAX_UPLOAD_BYTES` | no | `524288000` (500 MiB) | Hard cap while streaming. |

Example token in docs only: `replace-me`. Never commit a real token.

### 6.2 Public id

- Generate a **ULID** (Crockford base32, 26 chars) at accept time.
- Validate inbound ids: Crockford charset, length 26. Anything else → 404 (do not probe the filesystem with raw user strings).
- **Never** use the local filename as the URL id.

### 6.3 Filesystem layout

```
$DATA_DIR/clips/<id>/
  video.mp4      # original (or faststart remux), immutable after publish
  meta.json      # see §6.4
```

Write path (crash-safe):

1. Create `$DATA_DIR/clips/.tmp-<id>/`.
2. Stream body → `.tmp-<id>/video.mp4` (hash + byte count while writing).
3. Optional ffmpeg remux into `.tmp-<id>/video.faststart.mp4`, then replace `video.mp4`.
4. Write `.tmp-<id>/meta.json`.
5. `rename` `.tmp-<id>` → `clips/<id>` (same filesystem).
6. On any failure: best-effort `remove_dir_all` of the temp dir; no published id.

`video.mp4` is immutable after publish. No overwrite of an existing `<id>` (ULID collision is treated as 500 + cleanup).

### 6.4 `meta.json` shape

```json
{
  "id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "title": "rec-20260820-203000",
  "created_at": "2026-08-20T23:00:00Z",
  "bytes": 1234567,
  "sha256": "hex-lowercase-64",
  "content_type": "video/mp4"
}
```

All fields required. `created_at` is RFC 3339 UTC. `sha256` is of the **published** `video.mp4` (after remux if remux ran).

### 6.5 HTTP API

#### `POST /api/upload`

**Auth:** `Authorization: Bearer <SHARE_TOKEN>`. Missing/wrong → `401`.

**Bodies (either):**

1. **Multipart:** file field named `file` or `video`. Optional text field `title`.
2. **Raw:** `Content-Type: video/mp4` (or `application/octet-stream`) + streamed body. Title from `X-Title` header (optional).

**Limits:** reject if streamed bytes exceed `MAX_UPLOAD_BYTES` → `413`. Empty body → `400`.

**Success `201`:**

```json
{
  "id": "<ulid>",
  "url": "<PUBLIC_BASE_URL>/w/<id>",
  "title": "<title>",
  "bytes": 1234567
}
```

**Remux:** if `ffmpeg` is on `PATH`, run argv-only (never `sh -c`):

```
ffmpeg -y -i <tmp/video.mp4> -c copy -movflags +faststart <tmp/video.faststart.mp4>
```

On remux failure: keep the original stream as `video.mp4` and still publish (log a warning). Do **not** transcode.

#### `GET /w/<id>`

HTML page, `text/html; charset=utf-8`.

- Document title = clip title (HTML-escaped).
- Visible `<h1>` = clip title (escaped).
- One `<video controls preload="metadata" src="/v/<id>">`.
- Nothing else: no dashboard, no “more clips”, no upload form, no branding requirement.

Missing / invalid id → `404` text/plain.

#### `GET /v/<id>`

- `Content-Type: video/mp4`
- Support `Range` (`206` + `Content-Range` / `Accept-Ranges: bytes`).
- Unsatisfiable range → `416`.
- Missing / invalid id → `404`.

#### Other

- `GET /healthz` → `200` `ok` (ops). No auth.
- Unknown paths → `404`.
- **No** `GET /` index of clips.

### 6.6 Docker (ship files, do not deploy)

- `share/Dockerfile` — multi-stage Rust build, runtime with `ffmpeg` (for remux).
- `share/docker-compose.yml` — service `hyprcap-share`, bind **`127.0.0.1:8787:8787`**, volume for `DATA_DIR`, env from `.env` (not committed).
- Document later Cloudflare Tunnel hostname (example: `cap.francoescob.com`) in this spec and `share/README.md`. **Do not** apply cloudflared or `compose up` on the VPS.

vps-ops: mutations (`compose up`, cloudflared, apt/install) need explicit user **CONFIRM**. This slice writes files only.

---

## 7. Hyprcap client (normative)

### 7.1 Config (`~/.config/hyprcap/config.toml`)

New optional keys (absent = Share disabled):

```toml
# share_base_url = "http://127.0.0.1:8787"
# share_token = "replace-me"
```

| Key | Default | Meaning |
|-----|---------|---------|
| `share_base_url` | unset | Origin of the share service (no trailing slash required; join must tolerate both). |
| `share_token` | unset | Bearer token. Empty/whitespace = unset. |

Do not invent a settings page. File-only, same as v1. GUI save of monitor/FPS/audio **must not wipe** share keys (load → mutate → save already rewrites the snapshot; share fields must live on `Config`).

### 7.2 Enablement + URL join (pure)

```text
share_enabled(base, token) =
    trim(base) nonempty AND trim(token) nonempty

join_watch_url(base, id) =
    trim_end_matches(base, '/') + "/w/" + id
```

Unit-test these. No network in unit tests.

### 7.3 GUI

- Add **Share** next to **Open file** / **Open folder** (same row or immediately adjacent).
- Sensitive when `share_enabled` **and** `last_path` is Some.
- Tooltip when disabled for missing config: `Set share_base_url and share_token in ~/.config/hyprcap/config.toml`.
- Click:
  1. Freeze Share (in-flight).
  2. Status: `Uploading…` (byte progress optional).
  3. Worker thread: stream file to `POST {base}/api/upload` with bearer auth; title = file stem.
  4. Success: `wl-copy` the returned `url`; status shows the URL (selectable label).
  5. Error: status shows `Share failed: …`; re-enable Share.

Must not block recording start/stop or the subscribe hold.

### 7.4 Upload client

- Stream from `File` / reader; do not `read_to_end` the MP4.
- Prefer raw body + `X-Title` + `Content-Type: video/mp4` (simpler than multipart).
- Timeout: generous (large files on a home uplink). Document ~10 minutes as a starting point.
- Dependency: keep it small (`ureq` or equivalent). No Convex.

---

## 8. Testing

### 8.1 Share service (automated)

| ID | Scenario | Expect |
|----|----------|--------|
| S1 | Upload without `Authorization` | 401; no `clips/<id>` |
| S2 | Upload with wrong bearer | 401 |
| S3 | Upload small MP4 (raw or multipart) | 201; `meta.json` has required keys; `video.mp4` size > 0 |
| S4 | `GET /w/<missing>` and `GET /v/<missing>` | 404 |
| S5 | `GET /v/<id>` with `Range: bytes=0-10` | 206; 11 bytes; `Content-Range` |
| S6 | `meta.json` shape | `id`, `title`, `created_at`, `bytes`, `sha256`, `content_type` |
| S7 | Oversize (set a tiny `MAX_UPLOAD_BYTES` in test) | 413; no published clip |
| S8 | Invalid id charset (`/w/../etc`) | 404; no path escape |

Use a temp `DATA_DIR`. Do not require a real VPS.

### 8.2 Hyprcap (unit, no network)

| ID | Scenario | Expect |
|----|----------|--------|
| C1 | Config parse: both share keys | values loaded; `share_enabled` true |
| C2 | Partial TOML without share keys | defaults unset; `share_enabled` false |
| C3 | Whitespace-only token/url | treated as unset |
| C4 | `join_watch_url` trailing slash / no slash | single `/w/<id>` |
| C5 | Share button enablement table | last_path × config matrix |

Do **not** require GTK widget trees or a live Wayland session.

### 8.3 Manual acceptance (local)

| ID | Criterion |
|----|-----------|
| M1 | `SHARE_TOKEN=dev cargo run -p hyprcap-share` serves `/healthz` |
| M2 | Record a short clip → Share → URL opens in a browser and the video seeks |
| M3 | Share with empty config stays disabled |
| M4 | Recording start/stop still works while a (slow) upload would run |

---

## 9. Deploy later (docs only)

Intended production shape ( **not applied** in this slice):

1. Build/push or build-on-VPS the `share/Dockerfile`.
2. `docker compose` on the VPS with `LISTEN` / published port **`127.0.0.1:8787`**.
3. Cloudflare Tunnel hostname example: `cap.francoescob.com` → `http://127.0.0.1:8787`.
4. Hyprcap config on the desktop:

```toml
share_base_url = "https://cap.francoescob.com"
share_token = "replace-me"
```

Do not SSH-mutate. Do not run `compose up` remotely. Do not create the tunnel hostname until the user CONFIRMs.

---

## 10. Out of scope recap

| Item | Mitigation in MVP |
|------|-------------------|
| Dashboard / accounts | Capability URLs only |
| Transcode | Remux faststart only |
| CLI share | GUI button |
| VPS deploy | Compose + README; no mutation |
| Filebrowser reuse | Separate `share/` service |
| Convex blobs | Local filesystem |

---

## 11. Suggested implementation slices

1. This spec + tickets.  
2. `hyprcap-share` crate: upload, layout, player, Range, tests.  
3. Hyprcap config + pure helpers + tests.  
4. GUI Share button + background upload.  
5. Dockerfile / compose / deploy-later docs.

---

## 12. Success criteria (MVP done)

1. S1–S6 pass locally.  
2. C1–C5 pass (`cargo test`).  
3. Manual M1–M3 on the author’s machine (local bind).  
4. No VPS changes.  
5. Public URL never contains `rec-YYYYMMDD`.
