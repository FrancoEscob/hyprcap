# Hyprcap Share MVP — Tickets

Normative product: [`SPEC.md`](./SPEC.md).  
GitHub issues: [T1](https://github.com/FrancoEscob/hyprcap/issues/1) · [T2](https://github.com/FrancoEscob/hyprcap/issues/2) · [T3](https://github.com/FrancoEscob/hyprcap/issues/3) · [T4](https://github.com/FrancoEscob/hyprcap/issues/4) · [T5](https://github.com/FrancoEscob/hyprcap/issues/5) · [T6](https://github.com/FrancoEscob/hyprcap/issues/6) · [T7](https://github.com/FrancoEscob/hyprcap/issues/7) · [T8](https://github.com/FrancoEscob/hyprcap/issues/8).

| # | Title | Area |
|---|--------|------|
| 1 | Spec: Share MVP (local Loom-like upload + player) | Docs |
| 2 | Share service: HTTP upload with bearer auth (streamed) | `share/` |
| 3 | Share service: filesystem layout + meta.json | `share/` |
| 4 | Share service: public player `/w/<id>` + Range `/v/<id>` | `share/` |
| 5 | Hyprcap: share config keys + enablement helpers | Client |
| 6 | Hyprcap GUI: Share button + background upload | Client |
| 7 | Tests: share API + Hyprcap config/helpers | Tests |
| 8 | Deploy-later: Dockerfile, compose, Cloudflare notes (no VPS mutate) | Docs / Docker |

---

## T1 — Spec: Share MVP

**Problem:** Share is a new product surface. The v1 recorder spec must stay intact; implementers need a dedicated contract.

**Acceptance:**

- [x] `docs/share-mvp/SPEC.md` exists (problem, goals, non-goals, API, layout, GUI, tests, deploy-later).
- [x] Public id is ULID; local `rec-*` filename is never the URL id.
- [x] VPS mutation and Convex blobs are explicitly out of scope.
- [x] GitHub issue: https://github.com/FrancoEscob/hyprcap/issues/1

---

## T2 — Share service: HTTP upload with bearer auth (streamed)

**Problem:** Hyprcap needs a private upload endpoint on a tiny in-repo service.

**Acceptance:**

- [x] Crate `share/` (`hyprcap-share`) listens on `LISTEN`.
- [x] `POST /api/upload` requires `Authorization: Bearer $SHARE_TOKEN` (401 otherwise).
- [x] Body is streamed to disk (no full-file `Vec<u8>`).
- [x] Accepts multipart (`file`/`video` + optional `title`) **or** raw + `X-Title`.
- [x] Oversize → 413. Empty → 400. Success → 201 JSON `{id,url,title,bytes}`.
- [x] Optional `ffmpeg -c copy -movflags +faststart` remux; never transcode.

---

## T3 — Share service: filesystem layout + meta.json

**Problem:** Clips must be durable, inspectable, and crash-safe.

**Acceptance:**

- [x] Layout: `$DATA_DIR/clips/<id>/{video.mp4,meta.json}`.
- [x] Temp dir + atomic rename; failed uploads leave no published id.
- [x] `meta.json` fields: `id`, `title`, `created_at`, `bytes`, `sha256`, `content_type`.
- [x] `video.mp4` immutable after publish.

---

## T4 — Share service: public player + Range stream

**Problem:** Recipients need a one-page player that can seek.

**Acceptance:**

- [x] `GET /w/<id>`: title + `<video controls>` pointing at `/v/<id>` only.
- [x] `GET /v/<id>`: `video/mp4` + HTTP Range (`206` / `416`).
- [x] Missing/invalid id → 404. No public listing.

---

## T5 — Hyprcap: share config keys + enablement helpers

**Problem:** Share must be optional and file-configured like the rest of Hyprcap.

**Acceptance:**

- [x] `share_base_url` / `share_token` in `Config` + `PartialConfig` merge.
- [x] Missing or whitespace-only → Share disabled.
- [x] GUI persist of other keys does not wipe share keys.
- [x] Pure `share_enabled` + `join_watch_url` helpers with unit tests (no network).
- [x] GitHub issue: https://github.com/FrancoEscob/hyprcap/issues/5

---

## T6 — Hyprcap GUI: Share button + background upload

**Problem:** After record, users need one click to get a public URL.

**Acceptance:**

- [x] Share button next to Open file / Open folder.
- [x] Enabled iff `last_path` and share config are set.
- [x] Upload on a worker thread (does not block session server / recording).
- [x] Success: copy watch URL (`wl-copy`) and show it (selectable).
- [x] Failure: status error; last file actions unchanged.
- [x] GitHub issue: https://github.com/FrancoEscob/hyprcap/issues/6

---

## T7 — Tests: share API + Hyprcap config/helpers

**Problem:** Auth, 404, meta shape, and config enablement must not regress.

**Acceptance:**

- [x] Service: S1 auth missing, S2 bad token, S3 upload+meta, S4 404, S5 Range if feasible, S6 meta shape.
- [x] Client: C1–C5 (parse, defaults, whitespace, URL join, enablement matrix).
- [x] `cargo test -p hyprcap-share` and `cargo test --lib` (hyprcap) pass. No network in Hyprcap unit tests.

---

## T8 — Deploy-later docs (no VPS mutation)

**Problem:** VPS deploy is wanted later but must not happen in this slice.

**Acceptance:**

- [x] `share/Dockerfile` + `share/docker-compose.yml` bind `127.0.0.1:<port>`.
- [x] README: env vars, local run, later `cap.francoescob.com` tunnel note.
- [x] **No** SSH, `compose up` on the VPS, or cloudflared apply.

---
