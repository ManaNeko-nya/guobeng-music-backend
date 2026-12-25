<p align="center">
  <img src="assets/icon.png" alt="Guobeng Music Server" width="200">
</p>

<p align="center">
  Artwork by <a href="https://www.pixiv.net/artworks/110598995">無题</a> on pixiv · Character: <b>Scaramouche</b> (<i>Genshin Impact</i>)<br>
  The character is © HoYoverse. The name comes from his true name 雷电国崩 — <code>guobeng</code> is the pinyin of 国崩
</p>

# Guobeng Music Server

<p align="center">
  <a href="README.md">简体中文</a> · <b>English</b>
</p>

---

> **AI写作警告！讨厌AI的请及时退出！**
>
> Code and documentation in this repository are written with AI assistance. If that is not acceptable to you,
> please stop using this project now.

> **Testing stage**: current version `0.2.15`. The project is under testing and the API may change at any
> time; the server makes no backward-compatibility adapters, so clients must follow the server. `/api/v1` and
> `/api/v2` version buffers only start after a stable release.

The **backend** of a personal music library: one executable and one JSON API.

It models the `Artist → Album → Track` hierarchy, LRC lyrics, favorite lists, comments, play history and accounts
as one clear REST contract. A frontend only deals with JSON and static media, and never needs to know how the
database is shaped or where files live.

## Philosophy

**The backend does two things: keep data and permissions straight, and document the API precisely.**

- **The library is the truth; files are attachments.** Metadata lives in the database, while local audio and
  artwork are just referenced files. You can author metadata from scratch or point a track at an external URL.
- **The contract is the product; the code is the implementation.** Only fields defined by the DTOs are exposed,
  so the database can change freely. Every response — errors included — uses the same `{ code, message, data }`
  envelope.
- **Boundaries are enforced, not assumed.** A private album looks like 404 to anyone unauthorized (not 403, so
  existence does not leak). 422 pinpoints the field, 416 follows the RFC, 401 and 403 mean different things, and
  pagination limits are validated instead of silently clamped.
- **Permissions are decided in one place.** Visibility and role rules live once in the domain layer and every
  endpoint reuses them.
- **One binary, zero dependencies.** No Python, Node, JVM or external database — drop it in a folder and run,
  including on a phone.

## Features

**Library**

- Full CRUD for artists, albums and tracks, with covers, descriptions, release dates, scores and tags
- A track can credit several artists in display order; collaborators are merged into the album's artist list
- Public / private albums. A private album is visible only to admins, and tracks, lyrics, comments,
  favorites and history all inherit that rule
- Content (artists / albums / tracks / lyrics) can be uploaded, created, edited, deleted, replaced and reordered by
  admins only
- Audio uploads up to 1GB per file, supporting mp3 / flac / wav / m4a / aac / ogg / opus. The server computes
  SHA-256 and return it as `sha256`; `/files/upload?kind=audio`, album uploads and audio replacement all reject
  duplicates by SHA-256 with 409, naming the existing track ID. Generic uploads support an `Idempotency-Key`
  header for safe retries. Upload rate limits (10 per IP per minute by default, 429 when exceeded) and the global
  concurrency gate (2 uploads) apply to regular users only; `admin` / `root` are exempt for batch uploads. Uploads
  are rejected with 507 when the media quota or the disk free watermark is reached (applies to all roles)
- Or store just an external `http(s)` audio URL and keep the bytes off the server
- Tracks can move between albums, change artists and tags, and be reordered; `order_index` is compacted
  automatically with no gaps
- Dedicated audio replacement endpoint that keeps the track ID, lyrics, comments, favorites and history intact
- Unified search `/search` across tracks, albums and artists with `fuzzy` / `exact` / `contains`. Fuzzy search
  ranks by match ratio with titles first, and an empty match returns an empty list; the candidate cap is
  configurable via `search_max_candidates` (default 5000)
- List endpoints support keyset cursor pagination (`next_cursor` / `cursor`) while keeping `page` / `page_size`

**Playback**

- `/media` supports `Range` (206) and `HEAD`: seeking, resume and progressive streaming work out of the box
- Play-history reporting with progress, real duration and completion (≥95% marks it finished), plus resume support
- Media files can be served through short-lived signed links, so long-lived access tokens never appear in URLs

**Lyrics**

- Stored as LRC text on the track and validated for timestamp format on write
- Multiple timestamps per line and `[ti:] [ar:] [al:] [by:] [offset:]` tags are supported
- No third-party lyric scraping; the server stores exactly what you provide

**Comments & favorites**

- Comments live on tracks: a thread plus one level of replies
- Every favorite belongs to at least one user-created list, and a track may be in several lists
- Both list order and track order within a list are user-defined
- Batch favorite check for up to 200 tracks in one request

**Accounts & permissions**

- Register / login / refresh / logout / change password
- Access tokens are 30-minute JWTs; refresh tokens live 7 days, rotate on every refresh, and only a digest is stored
- Changing a password immediately invalidates all refresh tokens of that account
- Login throttling: 8 failures per IP + account within 5 minutes locks it for 5 minutes and locked
  attempts are rejected outright; 32 failures per IP within 5 minutes also lock the IP
- Three roles with fixed boundaries:

| Role | Capabilities |
|---|---|
| `root` | Can do anything. The only role allowed to bypass `config.json` switches and the only role that can manage accounts |
| `admin` | Manages all content: upload, create, edit and delete artists / albums / tracks / lyrics, replace audio, clear comments, view private albums. Cannot manage accounts, and is bound by config switches |
| `user` | Reads public content and maintains own data only: favorite lists and favorites, list order and membership, play history, comments, avatar, nickname, password; bound by config switches |

- Root-only account management: paginated listing and name search, account creation (also when
  `allow_registration=false`), setting role to `admin` or `user`, and physical account deletion (root itself cannot
  be deleted or demoted)
- Artists, albums and tracks have no owner relation; `is_public` only decides whether ordinary users can see them
- `allow_registration` and `allow_guest` are hot-reloaded within about one second, without restart
- With `allow_guest=false`, every endpoint except login / register / refresh requires a token (the `/health`
  and `/healthz` probes are always public)
- Requests without an `Authorization` header are treated as guests; a present but invalid or expired token
  always returns 401 instead of silently falling back to guest
- Login / registration / password-change rate-limit state lives in SQLite, so restarts do not reset it and
  multiple instances sharing one database share counters
- Batch favorite checks accept at most 200 track IDs; invalid IDs or more than 200 return 422 instead of silent truncation
- Passwords use Argon2id (standard PHC strings); legacy PBKDF2-HMAC-SHA256 hashes still log in and are
  automatically rehashed to Argon2id on successful login
- Minimum password length defaults to 12 (configurable 8–128) via `password_min_length` in `config.json` or
  `MUSIC_SERVER_PASSWORD_MIN_LENGTH` (environment variable wins)

**Operations**

- One binary plus `config.json` and a `data/` directory
- Missing keys in `config.json` are written back with defaults, so every option stays visible
- `/health` liveness probe: always public and carries only status for guests; only a valid admin token gets
  version and library stats (`--debug` no longer exposes them to anonymous or regular users)
- `/healthz` minimal probe: permanently public, reads no database and parses no token; suitable for Docker
  HEALTHCHECK / Kubernetes probes
- Database schema is managed by versioned migrations in `migrations/`, applied automatically on startup
  (including dropping the legacy `owner_id` columns left over from 2.13.0)
- Interface documentation is maintained as Markdown under [`docs/api/`](docs/api/README.md), split by module
- API version: every response carries `X-API-Version: v1`; clients may send `X-API-Version` (unsupported returns
  406). Before the first stable 1.x release the API is in testing: every addition, change or removal lands directly
  in `/api/v1`, with no old-interface copies and no backward-compatibility adapters. The contract may change at any
  time, so clients and docs must follow the server. Parallel v1/v2 buffering starts only after 1.x
- Error responses carry a stable `error` code and `request_id` (also exposed as `X-Request-ID`) for programmatic
  handling and troubleshooting
- Structured logs: written to `data/server.log`; setting `LOG_FORMAT=json` emits one JSON object per line
- Runtime metrics: request counts, status classes, latency histogram, database pool, storage usage, uploads and
  password-hash time are periodically written to `data/metrics.json`. **Logs and metrics are local files only:
  there is no `/metrics` or any HTTP endpoint for them** (privacy boundary)
- Maintenance commands: `--backfill-hashes` computes SHA-256 for existing local audio; `--export-backup <DIR>`
  writes a consistent DB snapshot, media copies and a checksummed `manifest.json`; `--import-backup <DIR>` verifies
  everything and restores into an empty target
- Browser cross-origin calls are denied by default; configure allowed Origins with `MUSIC_SERVER_CORS_ORIGINS`
- Media hygiene: admins can detect and clean unreferenced media files through `/api/v1/media/orphans`
- **Public deployment warning**: defaults allow anonymous access to all public content (`allow_guest=true`) and
  listen on loopback only. Before exposing to the public network, set `allow_guest=false` and avoid `*` in
  `MUSIC_SERVER_CORS_ORIGINS`.

## Usage

### Run

Place the executable anywhere and start it:

```bash
./guobeng-music-server
```

- On first launch it creates `config.json`, `data/` and a root account in the executable's directory; the random
  root password is written to `data/root_password.txt` as the bare password (safe to `cat`), while the username and
  notice go to `data/root_password.notice.txt`; both are also printed to the terminal
- Default listeners are `127.0.0.1:8000` and `[::1]:8000`
- External dual-stack: `--host 0.0.0.0 --host-ipv6 ::`
- IPv4 only: `--host-ipv6 ""`
- Other flags: `--port`, `--base-dir`, `--data-dir`, `--debug`, `--init-only`, `--backfill-hashes`,
  `--export-backup <DIR>`, `--import-backup <DIR>` (the three maintenance commands run once and exit without
  starting the HTTP server)
- Before upgrading, export a backup with `./guobeng-music-server --base-dir <dir> --export-backup /path/to/empty-dir`;
  restore with `--base-dir <new-dir> --import-backup /path/to/backup-dir` (the target must be empty and all
  checksums must match)

Build from source:

```bash
cargo build --release
```

Or use Docker:

```bash
docker run -d --name guobeng-music \
  -p 8000:8000 \
  -v guobeng-music-data:/app/data \
  -v /path/to/config.json:/app/config.json:ro \
  ghcr.io/mananeko-nya/guobeng-music-backend:latest
```

The image listens on `0.0.0.0:8000` and `[::]:8000`, keeping configuration and data under `/app`.

### Configuration

`config.json` and `data/` live next to the executable by default and are created on first launch:

```json
{
  "allow_registration": true,
  "allow_guest": true,
  "password_min_length": 12,
  "log_format": "text",
  "search_max_candidates": 5000,
  "upload_rate_limit_per_minute": 10,
  "media_quota_mb": 0,
  "disk_min_free_mb": 256,
  "metrics_interval_seconds": 60,
  "backend_port": 8000,
  "host": "127.0.0.1",
  "host_ipv6": "::1"
}
```

- `allow_registration`: whether registration is open. When disabled, anonymous registration returns 403, while root
  can still call the register endpoint with its token to create accounts
- `allow_guest`: whether guests may access the API. When disabled, every endpoint except login / register / refresh
  requires a token (the `/health` and `/healthz` probes are always public)
- `password_min_length`: minimum password length (8–128, default 12); can also be set with
  `MUSIC_SERVER_PASSWORD_MIN_LENGTH`, which takes precedence
- `log_format`: `text` (default) or `json`; `LOG_FORMAT` takes precedence; logs always go to `data/server.log` only
- `search_max_candidates`: fuzzy search candidate cap (100–100000, default 5000); `MUSIC_SERVER_SEARCH_MAX_CANDIDATES` wins
- `upload_rate_limit_per_minute`: uploads per IP per minute for regular users (0–600, 0 disables, default 10;
  `admin` / `root` are exempt); `MUSIC_SERVER_UPLOAD_RATE_LIMIT` wins
- `media_quota_mb`: media directory quota in MB (0 = unlimited); `MUSIC_SERVER_MEDIA_QUOTA_MB` wins
- `disk_min_free_mb`: minimum free disk space required for uploads in MB (0 disables, default 256);
  `MUSIC_SERVER_DISK_MIN_FREE_MB` wins
- `metrics_interval_seconds`: `data/metrics.json` write interval in seconds (default 60, 0 disables, range 0 or 5–3600);
  `MUSIC_SERVER_METRICS_INTERVAL_SECONDS` wins
- The two switches are hot-reloaded within about one second; all other settings are read at startup only
- `host` accepts an IPv4 address and `host_ipv6` an IPv6 address; an empty string disables that address family, but
  not both

Environment variables: `MUSIC_SERVER_HOST`, `MUSIC_SERVER_HOST_IPV6`, `MUSIC_SERVER_PORT`, `MUSIC_SERVER_SECRET_KEY`,
`MUSIC_SERVER_SECRET_KEY_PREVIOUS`, `MUSIC_SERVER_PASSWORD_MIN_LENGTH`, `MUSIC_SERVER_CORS_ORIGINS`,
`MUSIC_SERVER_DEBUG`, `MUSIC_SERVER_DATA_DIR`, `LOG_FORMAT`, `MUSIC_SERVER_SEARCH_MAX_CANDIDATES`,
`MUSIC_SERVER_UPLOAD_RATE_LIMIT`, `MUSIC_SERVER_MEDIA_QUOTA_MB`, `MUSIC_SERVER_DISK_MIN_FREE_MB`,
`MUSIC_SERVER_METRICS_INTERVAL_SECONDS`.

Key rotation: access tokens carry a `kid` in the JWT header (first 16 hex chars of the key fingerprint). During
rotation, put old keys in `MUSIC_SERVER_SECRET_KEY_PREVIOUS` (comma-separated) or `data/secret.previous.key`;
both old and new keys verify tokens during the transition, while only the current key signs new ones.

### Quick start

All business endpoints live under `/api/v1` and share one response envelope:

```json
{ "code": 0, "message": "ok", "data": { } }
```

Error responses also carry a stable `error` code and `request_id`, and every response has `X-API-Version: v1`.
See [`docs/api/`](docs/api/README.md) for the full contract (including the error-code dictionary and versioning /
deprecation policy).

Log in to obtain tokens:

```bash
curl -X POST http://127.0.0.1:8000/api/v1/auth/login \
  -H "Content-Type: application/json" \
  -d '{"account":"root","password":"<password from root_password.txt>"}'
```

Then send `Authorization: Bearer <access_token>` on each request. Access tokens expire after 30 minutes; exchange the
refresh token for a new pair. The old refresh token is invalidated immediately, so send the user to login if a
refresh fails.

Root account management examples:

```bash
# List / search accounts
curl "http://127.0.0.1:8000/api/v1/users?page=1&page_size=20&q=alice" \
  -H "Authorization: Bearer <root_access_token>"

# Create an account even while registration is disabled (default role: user)
curl -X POST http://127.0.0.1:8000/api/v1/auth/register \
  -H "Authorization: Bearer <root_access_token>" \
  -H "Content-Type: application/json" \
  -d '{"username":"alice","password":"<password>"}'

# Set role to admin or user
curl -X PATCH http://127.0.0.1:8000/api/v1/users/<uuid> \
  -H "Authorization: Bearer <root_access_token>" \
  -H "Content-Type: application/json" \
  -d '{"role":"admin"}'

# Physically delete an account
curl -X DELETE http://127.0.0.1:8000/api/v1/users/<uuid> \
  -H "Authorization: Bearer <root_access_token>"
```

For the complete contract, fields and error codes see [`docs/api/`](docs/api/README.md), split by module.

## Icon copyright

The project icon `assets/icon.png` is **copyright of the original artist, 無题**.

- Original artwork: <https://www.pixiv.net/artworks/110598995>
- The character is **Scaramouche** from *Genshin Impact*; the character is © HoYoverse
- Scope of use: project identity and documentation only, non-commercial, no modifications made
- This project claims no rights to the image; all rights remain with the original artist

**If you are the rights holder and object to this use**, open an issue titled "Icon copyright" with your identity and
request — we will remove `assets/icon.png` and every reference to it promptly.

## License

Released under the **MIT** license — full text in [LICENSE](LICENSE). Anyone is free to use, modify, redistribute and
sell this software without asking for permission; the only requirement is keeping the copyright and permission notices.
No warranty of any kind.

The project icon `assets/icon.png` is **not covered by MIT**; all rights belong to the original artist, see the
copyright section above.
