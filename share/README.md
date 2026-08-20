# hyprcap-share

Tiny HTTP service for Hyprcap Share MVP: bearer upload, opaque ULID ids, a one-page player.

Normative contract: [`../docs/share-mvp/SPEC.md`](../docs/share-mvp/SPEC.md).

Hyprcap stays the recorder. This crate does not talk to Filebrowser / filedrop / Convex.

## Local run (no Docker)

```bash
# from repo root
SHARE_TOKEN=replace-me \
DATA_DIR=./share/data \
LISTEN=127.0.0.1:8787 \
PUBLIC_BASE_URL=http://127.0.0.1:8787 \
cargo run -p hyprcap-share
```

- `GET http://127.0.0.1:8787/healthz` → `ok`
- Upload: `POST /api/upload` with `Authorization: Bearer replace-me`
- Watch: `GET /w/<ulid>` · stream: `GET /v/<ulid>` (Range)

## Hyprcap GUI

`~/.config/hyprcap/config.toml`:

```toml
share_base_url = "http://127.0.0.1:8787"
share_token = "replace-me"
```

Record → **Share**. The watch URL is copied to the clipboard.

## Docker (files only — do not deploy to the VPS from this slice)

```bash
cd share
cp .env.example .env   # edit SHARE_TOKEN
docker compose up --build
```

Compose publishes **`127.0.0.1:8787`** only. Inside the container `LISTEN=0.0.0.0:8787`.

### Later (needs explicit CONFIRM)

1. Run the same compose on the VPS, still bound to loopback.
2. Cloudflare Tunnel hostname example: `cap.francoescob.com` → `http://127.0.0.1:8787`.
3. Desktop config: `share_base_url = "https://cap.francoescob.com"`.

Do not apply cloudflared or remote `compose up` unless the user CONFIRMs.

## Env

| Variable | Default | Notes |
|----------|---------|--------|
| `SHARE_TOKEN` | *(required)* | Bearer for upload |
| `DATA_DIR` | `./data` | `clips/<id>/{video.mp4,meta.json}` |
| `LISTEN` | `127.0.0.1:8787` | Bind. Container: `0.0.0.0:8787` |
| `PUBLIC_BASE_URL` | `http://<LISTEN>` | Origin in JSON `url` |
| `MAX_UPLOAD_BYTES` | `524288000` | 500 MiB stream cap |

## Tests

```bash
cargo test -p hyprcap-share
```
