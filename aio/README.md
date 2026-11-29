# All-in-One image (developer notes)

`ghcr.io/arrgh106/tivio` runs the whole Tivio backend of the Compose
stack in one container, for platforms that want exactly one container
(Unraid Community Apps). Compose stays the variant for development and CI;
both use the same pins (`versions.env`), migrations, Edge Functions, gateway
rules and Tivio build.

User documentation lives in the docs site; this file is about how the image
is built and how it works.

## Build

```sh
aio/build.sh --load                               # this machine's platform
AIO_PLATFORMS=linux/arm64 aio/build.sh --load     # arm64 (QEMU or arm64 builder)
AIO_TAGS=ghcr.io/arrgh106/tivio:test AIO_PLATFORMS=linux/amd64,linux/arm64 aio/build.sh --push
```

`aio/build.sh` exports every line of `versions.env` and runs
`docker buildx bake -f aio/docker-bake.hcl`. The bake file has two targets:

- `tivio`: `services/tivio` with its own Dockerfile, the image Compose runs
  (cross-compiled, no QEMU for Rust; never published on its own);
- `aio`: `aio/Dockerfile`, which gets `tivio` as the named context
  `tivio-server`. A plain `docker build -f aio/Dockerfile .` does not work.

The build context is the repository root, narrowed by
`aio/Dockerfile.dockerignore`.

### Stages

| Stage | Source | What the image takes |
|---|---|---|
| final | `DB_IMAGE` (supabase/postgres, Alpine/musl, Postgres from Nix) | base, `docker-entrypoint.sh`, initdb |
| `auth` | `AUTH_IMAGE` | `/usr/local/bin/auth` (static), its migrations |
| `rest` / `rest-files` | `REST_IMAGE` | `/bin/postgrest`: amd64 static (musl) with its `/nix/store` OpenSSL config; arm64 an Ubuntu build, so glibc loader + libraries (listed via chroot) and a wrapper `/usr/local/bin/postgrest` |
| `storage` | `STORAGE_IMAGE` (Alpine) | `/app`, the image's own `node` and its `libstdc++`/`libgcc_s` |
| `imgproxy` | `IMGPROXY_IMAGE` (Ubuntu) | `/opt/imgproxy`, fonts, glibc loader + system libraries |
| `functions` | `FUNCTIONS_IMAGE` (Debian) | `edge-runtime` (not the 260 MB debug file), glibc loader + libraries |
| `caddy` | `CADDY_IMAGE` | `/usr/bin/caddy` (static) |
| `tivio` | bake target `tivio` (distroless) | `/tivio`, glibc loader + libraries (listed via chroot) |
| `s6` | `DB_IMAGE` | s6-overlay `S6_OVERLAY_VERSION`, SHA-256 checked |

The glibc programs (imgproxy, Edge Runtime, Tivio, PostgREST on arm64) run unchanged through the
loader of their own image: `/opt/X/glibc/ld.so --library-path /opt/X/glibc
PROGRAM` (`aio/build/collect-glibc.sh`). The last build step runs every
program once (`version`) on the final base.

The upstream images' `ENV` is captured per stage (`image-env/*.env`) and given
to the matching service, as in its own container.

## Runtime

### s6 services (`aio/rootfs/etc/s6-overlay/s6-rc.d`)

```
init (oneshot) -> db -> auth, rest, imgproxy, gateway
                        rest + imgproxy -> storage
                        gateway -> functions
               all of them -> migrate (oneshot) -> tivio -> seed-avatars (oneshot) -> caddy
```

- `init`: `/config` layout and owners, secrets, settings, `/etc/hosts`.
- Longruns start through `service NAME` (`usr/local/lib/tivio-aio/service`)
  with `env -i` and only the variables their Compose service gets, as their
  own user (`tivio-auth`, `tivio-rest`, `tivio-storage`, `tivio-imgproxy`,
  `tivio-functions`, `tivio-caddy`, `tivio-tivio`; Postgres as `postgres`).
  Readiness: `s6-notifyoncheck` with `check NAME`, the healthcheck of the
  Compose service. Dependents start after readiness, like
  `condition: service_healthy`.
- `migrate`: `tivio_migrate` and `tivio_configure_instance` from
  `scripts/lib/instance.sh`, after GoTrue and Storage have created their
  schemas (as `./tivio up` does: base services first, then migrations).
- `seed-avatars`: `tivio_seed_avatars` through the internal gateway.
- `gateway`: `volumes/api/Caddyfile` with `gateway-entrypoint.sh`, unchanged,
  bound to `127.0.0.1:8000` (`TIVIO_GATEWAY_BIND_OPTION`). Tivio (`KONG_URL`)
  and the functions (`SUPABASE_URL`) use `http://gateway:8000`.
- `caddy`: `volumes/proxy/caddy/Caddyfile` as the public listener
  (`/manage`, `/addon` -> Tivio, the API paths -> gateway).

The Compose service names (`db`, `auth`, `rest`, `storage`, `imgproxy`,
`functions`, `gateway`, `tivio`) resolve to `127.0.0.1` through `/etc/hosts`,
so URLs and the gateway configuration stay as in Compose. All internal
services listen on loopback only; only Caddy's 80/443 are reachable from
outside the container.

Shutdown (`docker stop`): s6 stops the services in reverse dependency order.
Postgres depends on nothing but `init` and everything depends on it, so it
stops last, with `SIGINT` (fast shutdown, checkpoint, no recovery on the
next start). The other services are killed after 2 s at the latest
(`timeout-kill`) so that the database is down within Docker's default 10 s
(about 1 s on amd64, 2 s on arm64 under QEMU). A shorter stop timeout kills
Postgres mid-shutdown (it then recovers from its WAL on the next start); the
template should set `--stop-timeout 60`. The base image's `STOPSIGNAL SIGINT`
is reset to `SIGTERM` (s6 reads SIGINT as a reboot request).

### Modes

| Variable | Proxy mode (default) | HTTPS mode |
|---|---|---|
| `TIVIO_PROXY_MODE` | `external` | `bundled` |
| Ports | container 80 (host e.g. 8080) | 80 and 443 |
| Public URL | `https://TIVIO_DOMAIN` or `TIVIO_PUBLIC_URL` | `https://TIVIO_DOMAIN`, ACME certificate in `/config/caddy` |
| `TIVIO_PROXY_HOPS` | 2 (proxy + Caddy) | 1 (Caddy) |

`TIVIO_PUBLIC_URL` (`scheme://host[:port]`, no path) is for installations
without a domain, e.g. `http://192.168.1.10:8080`; without a proxy in front,
set `TIVIO_PROXY_HOPS=1`. The domain or URL is evaluated on every start
(issuer, discovery, redirect URLs); devices have to sign in again after a
change.

### Settings

Later layers win:

1. `.env.example` (defaults of the Compose stack),
2. derived from mode and public URL (as `./tivio set-domain`),
3. `/config/imported.env` (non-secret settings of an `import.env`),
4. `/config/overrides.env`,
5. container variables with the name of any `.env` key (and `TZ` as
   `TIVIO_TIMEZONE` unless that is set).

Compose-only keys (`COMPOSE_FILE`, host ports, `TIVIO_PROXY_NETWORK`,
`*_IMAGE`, `POSTGRES_HOST`/`POSTGRES_PORT`) are ignored. All three user
sources share one allowlist: the keys of `.env.example` plus
`TIVIO_PUBLIC_URL`; any other name in `import.env` or `overrides.env` (e.g.
`PATH`) is skipped with a warning naming the key. A container variable whose
value equals the base image's own ENV (`POSTGRES_DB=postgres`) counts as
unset. The result is
`/run/tivio/runtime.env` (root, 0600).

### Secrets

`/config/secrets.env` holds the keys that `scripts/generate-secrets.sh` writes
into the Compose `.env` (`POSTGRES_PASSWORD`, `JWT_SECRET`, `ANON_KEY`,
`SERVICE_ROLE_KEY`, `S3_PROTOCOL_ACCESS_KEY_*`, `TIVIO_SECRET_KEY`,
`TIVIO_DB_PASSWORD`). On the first start they come from container variables
or `/config/import.env` (a Compose `.env`); only missing ones are generated
with the same code (`tivio_fill_secrets`). Present API keys must be signed
with `JWT_SECRET`. After that the file is authoritative: a container variable
with a different value stops the start. `import.env` is renamed to
`import.env.done`.

`secrets.env` belongs to `PUID:PGID` (0600), like the Compose `.env` belongs
to the host user: the owner of the appdata share can back it up and move it
to another installation. Since that user is not root inside the container,
the file is treated as untrusted input. Only the secret key names are read
from it, and `runtime.env` has a final allowlist: the settings keys, the
secrets and `TIVIO_CADDY_ADDRESS`. So `PATH`, `LD_*`, `IFS`, `ENV` or the
scripts' own `TIVIO_*` variables can never come from there. On top of that,
the root scripts set `PATH` from a literal after loading the settings, and
their path variables are `readonly`.

### /config

| Path | Owner | Mode |
|---|---|---|
| `/config` | `PUID:PGID` (default 99:100) | 0755 |
| `secrets.env`, `imported.env`, `import.env.done` | `PUID:PGID` | 0600 |
| `overrides.env` (optional, written by the user) | `PUID:PGID` | 0600 (enforced on every start) |
| `postgres/data` | `postgres` | 0700 |
| `postgres/pgsodium_root.key` | `postgres` | 0600 |
| `storage/` | `tivio-storage` | 0750 |
| `caddy/` (ACME data) | `tivio-caddy` | 0700 |
| `cache/functions` (Deno cache) | `tivio-functions` | 0700 |
| `backups/`, `exports/` | `PUID:PGID` | 0700 |

Owners are corrected on every start (recursively only where something
differs). Use a path on a disk or cache pool, not `/mnt/user` (FUSE).

The uids inside the image: `postgres` 100:101, `tivio-storage` 9103,
`tivio-imgproxy` 9104, `tivio-functions` 9105, `tivio-caddy` 9106 (each with
a group of the same number). Rules for the trees (`config-dirs.js`):

- `backups/`, `exports/`: any owner but a service is taken over by PUID (a
  changed PUID, a folder made by root on the host). Inside, files of root
  and of the services stay as they are.
- `postgres/`, `storage/`, `caddy/`, `cache/`: the top directory must belong
  to that service (or to root, when init created it in this run). A tree of
  anyone else (root, PUID, a host user) that holds nothing but directories
  (an interrupted first start, folders the user made in advance) is removed
  bottom-up through the held parent descriptors and created again by root.
  It is not taken over, because a directory of PUID's could carry its POSIX
  ACLs (a default ACL every new file of the service would inherit) or a
  process of PUID's working inside it. Any other tree stops the start: PUID
  could rename the real tree aside and put its own there (a cluster with
  `archive_command`, a Caddy configuration), which would then run as the
  service. A foreign mount point there cannot be created again and is
  refused.
- POSIX ACLs (`system.posix_acl_access`, `system.posix_acl_default`) are
  removed, through the descriptor, from every directory and file of a
  service's tree on every start, and checked afterwards. PUID can give
  `/config` itself a default ACL that a new directory inherits. Removing an
  ACL only takes access away. `config-dirs.js` uses the Storage service's
  `fs-xattr` for this (`NODE_PATH`).
- Inside a service's tree, root's entries are handed to the service (the
  directories init creates), another service's stay as they are (warning),
  and an entry of PUID or of any other user stops the start. Skipping it
  would not be enough, because the service could still read it.
- A tree that belongs to another service (a directory of `/config` renamed
  into another's place) stops the start too.
- The refusals name the host command for a tree that really is the
  service's: `chown -R UID:GID <host folder of /config>/DIR`. That is the
  fix after `/config` was copied by a tool running as `nobody:users` (every
  tree 99:100) or from another host whose uids differ (also when such a uid
  happens to be another service's here). Copying as root with owners kept
  (`cp -a`, `rsync -a`) needs no fix.
- The service uids come from `/etc/passwd` of the image. When they cannot
  be read (or an owner of the spec is missing among them, or PUID is one of
  them) the start stops instead of running without that protection.
- The walk is iterative. It holds one descriptor per directory level, and a
  tree too deep for the open file limit stops the start with a message.

### Differences to Compose (not visible to clients)

- One network namespace: services bind to loopback, names via `/etc/hosts`.
- `pg_hba.conf`: loopback TCP needs the password (`scram-sha-256`) instead of
  `trust`, because every service connects from loopback here.
- Postgres listens on `localhost` only; data in `/config/postgres/data`.
- Storage: `/var/lib/storage` is a link to `/config/storage`.
- imgproxy: `IMGPROXY_LOCAL_FILESYSTEM_ROOT=/var/lib/tivio-imgproxy` instead
  of `/`. That directory holds only `var/lib/storage` (a link to
  `/config/storage`), so the `local:///var/lib/storage/...` URLs Storage
  sends resolve as in Compose, while `/config` (secrets, database) is out of
  reach. The pinned Storage image has no imgproxy signing key setting, so
  imgproxy stays unsigned as in Compose; it listens on loopback only.
- Files a user puts into `/config` (`overrides.env`, `import.env`) are set
  to `PUID:PGID` 0600 on every start; no service user can read them.
- PUID owns `/config` and can swap any single file there at any moment, so
  `init` (root) opens each of `secrets.env`, `overrides.env`, `import.env`,
  `import.env.done` and `imported.env` once, refuses it unless the opened
  file is that path itself (no symbolic link anywhere) and a regular file
  without other hard links, changes owner and mode through that descriptor
  and reads only a root-only copy of it. Writes (`secrets.env`,
  `imported.env`, the rename to `import.env.done`) run as PUID: a temporary
  file next to the target, renamed over it (a link there is replaced, not
  followed).
- The same holds for the directories of `/config` (`postgres`, `storage`,
  `caddy`, `cache`, `backups`, `exports`): `init` creates them and sets
  their owners and modes with `config-dirs.js` (Node of the Storage
  service, as root), which opens every directory with `O_DIRECTORY |
  O_NOFOLLOW` relative to its opened parent and changes it through that
  descriptor. Below it, only regular files without other hard links change
  owner, through their own descriptor (opened `O_NOFOLLOW`); links and
  anything else stay as they are. Files of another service (and, in PUID's
  `backups`/`exports`, of root) are never handed over. A tree that may not
  be taken over (see the rules under `/config` above) stops the start
  before anything is created or changed. A directory
  swapped for a link stops the start with a message and its target stays
  unchanged. `migrate` sets the mode of the database
  directory as `postgres`, not as root.
- imgproxy runs without its `entrypoint.sh` (only relevant for
  `IMGPROXY_MALLOC=jemalloc|tcmalloc`, which the image refuses).
- No Studio, Realtime, Supavisor or Kong (as in Compose).

## Operator tool (`docker exec tivio tivio ...`)

The container is named `tivio` (Unraid template `<Name>`); the examples use
that name. Nothing in the image depends on it.

`/usr/local/bin/tivio` runs `usr/local/lib/tivio-aio/tool` as root with an
empty environment (it refuses other users). The settings come from
`/run/tivio/runtime.env`; nothing under `/config` is sourced or run.

| Command | What it does |
|---|---|
| `doctor [--public]` | s6 state, then `tivio_check_services` through Caddy's port 80 (proxy mode) or the internal listeners plus the HTTPS listener (HTTPS mode); `--public` also through the public URL; sign-up warning |
| `credentials` | web UI, backend URL, discovery URL, publishable key (as `./tivio credentials`) |
| `backup` | stops every service but `db` (`s6-rc -d change`), writes a backup to `/config/backups/tivio-…`, starts them again (`s6-rc -u change user`: `migrate` and `seed-avatars` run again), runs `doctor` |
| `restore BACKUP --yes` | `BACKUP` is a name in `/config/backups`, a path relative to `/config`, or an absolute path; needs only `db` running (so it also works after a failed restore); checks first, then safety backup, data, start, `doctor` |
| `storage-repair` | sets the Content-Type/Cache-Control that Storage files lack from `storage.objects` (objects answering HTTP 500 after a restore with an older version); also runs on every start in the `seed-avatars` oneshot, never fatal there and skipped (with a log line) while a `backup`, `restore` or `storage-repair` holds the tool lock |
| `import-account [...]` | `scripts/lib/import-account.sh` against `http://gateway:8000` (needs `docker exec -it`) |

Backup and restore share `scripts/lib/backup.sh` with `./tivio`, so the
format is the same in both directions (Compose → AIO for the move, AIO →
Compose back). One backup or restore runs at a time (`flock`).

- **One read of every file**: the owner of `/config` can change the files
  of a backup at any time, so the tool reads each of them once (as that
  owner, opened once, a regular file reached directly, exactly the size it
  had) into a directory of root under `/run/tivio` (the container's
  writable layer needs free space for a copy of the backup, checked with
  `df` before copying; stages of killed restores are removed by the next
  restore and on every start); the checksums are verified there and every
  check and the restore itself use only that copy.
- **Checks before any change** (`tivio_verify_backup`,
  `tivio_check_storage_archive`): regular files only,
  `SHA256SUMS` lists exactly the files of the backup's format and matches
  (format 2, or format 1 without `storage-xattrs.jsonl`), the same
  number of applied migrations, the key fingerprint, and the Storage
  archive (only plain files and directories, no links, devices, FIFOs,
  absolute or `..` paths: judged from busybox tar's own listings, every tar
  error fatal, and from `storage-xattrs.js archive|check`, which reads the
  tar headers itself, so names with line breaks are exact, and refuses
  headers that busybox and GNU tar would read differently; the tar listing
  check stays required) with its
  `storage-xattrs.jsonl` (every line, and each path a regular file of the
  archive). The extraction (shared with `./tivio`) does not take owners
  from the archive, removes set-id bits and refuses links or special files
  afterwards.
  A failed check
  leaves the services running and writes nothing.
- **Storage metadata**: Storage keeps each object's Content-Type and
  Cache-Control in `user.*` extended attributes of its file, which busybox
  tar drops. `scripts/lib/storage-xattrs.js` (Node and fs-xattr of the
  Storage service, as `tivio-storage`, without following links) writes them
  to `storage-xattrs.jsonl` on backup and sets them again after the
  archive is extracted and checked; then it sets whatever a file still lacks
  from `storage.objects.metadata` (format-1 backups). `doctor` GETs one
  catalog avatar and names `tivio storage-repair` on an HTTP 500.
- **Key fingerprint** (`KEY_FINGERPRINT=v1:SALT:HMAC` in `manifest.env`):
  HMAC-SHA256, keyed with a random 16-byte salt, over `JWT_SECRET`,
  `ANON_KEY` and `TIVIO_SECRET_KEY`, the secrets without which restored
  sessions, the apps' publishable key and stored source credentials would be
  unusable. A restore into an installation with other secrets stops. The
  pgsodium root key is not covered: no backed-up schema holds data encrypted
  with it (each installation keeps its own; `tests/unit-backup.sh` fails if a
  migration starts using pgsodium or Vault).
- **A backup without a fingerprint** is refused. The fingerprint is a
  compatibility check, not authentication: only restore backups you trust
  (`pg_restore` runs as the database superuser).
- **Identities:** the backup files are read and written as the owner of
  `/config` (`s6-applyuidgid`, i.e. `PUID:PGID`), the Storage files are
  archived, deleted and extracted as `tivio-storage`; the database is dumped
  and restored through the local socket. Root never reads or writes a file
  under `/config/backups` itself (it only checks file types there).
- **Atomic database step:** the TRUNCATE and the whole dump run in one
  transaction (`pg_restore -f -` into one psql session, COMMIT only after
  the whole dump was read). A failure leaves the database unchanged; the
  services stay stopped and the message names the safety backup, which
  `tivio restore NAME --yes` can restore right away.
- **Storage files:** after extraction `/config/storage` is reset to 0750,
  set-id bits are removed, and any link or special file stops the restore.
- Postgres keeps running during backup and restore (a logical
  `pg_dump`/`pg_restore`, as in Compose); only `docker stop` shuts it down.

Moving a Compose installation: `./tivio backup`, copy its `.env` to
`/config/import.env` and the backup directory to `/config/backups/` of a new
container, start it, then `docker exec tivio tivio restore NAME --yes`.
Moving an All-in-One installation works the same way with its
`/config/secrets.env` as `import.env` (`tests/smoke-aio-move.sh`).

## Health check

`usr/local/lib/tivio-aio/healthcheck`: every longrun up and ready in s6,
`/manage/healthz`, the gateway's discovery answer and Caddy on port 80.

## Tests and publishing

The `aio` job of `.github/workflows/validate.yml` builds the amd64 image
(and the Tivio image of the same checkout, `tivio:ci`) with `aio/build.sh`
and runs, against `AIO_IMAGE=tivio-aio:ci`:

- `tests/aio-database-bootstrap.sh`: the database after its initdb scripts
  (only the init and db services started), `tests/assert-schema.sh
  database`, and the sign-up defaults of a new installation.
- `tests/smoke-aio.sh`: the smoke suite with the asserts of the former
  Compose job, through `tests/lib/target.sh` (settings and keys the
  container resolved from `/config`, exec wrapper `tests/lib/aio-exec`, the
  tool in the container). The container uses the host network (ports 80,
  3000, 3001, 5000, 5001, 5432, 8000, 8080, 9000, 9999 must be free); the
  migration upgrade case starts with every migration but the latest.
- `tests/aio-config-hardening.sh`: the settings-file hardening.
- `tests/aio-review-focus.sh`: clean `docker stop` and restart without
  recovery, refused restore of another installation's backup, `/config`
  owned by PUID 99 / PGID 100.
- `tests/smoke-aio-move.sh`: All-in-One → new container (secrets as
  `import.env`) → back, with tokens, Tivio session and Storage metadata.
- `tests/smoke-aio-upgrade.sh`: the previous published image (pinned by
  digest) on a populated `/config`, then this image on the same `/config`.

`tests/unit-aio-env.sh` (static job, no image) checks that every service of
the `service` script gets the environment of its Compose service.

`.github/workflows/publish-aio.yml` builds linux/amd64 and linux/arm64 and
pushes `ghcr.io/arrgh106/tivio:sha-<commit>` (and `:latest` while that commit
is the tip of `main`) after a green Validate run of a push to `main`; it checks
that only the `aio` target is pushed and that the published image is the
All-in-One image for both platforms. No other workflow publishes an image. Renovate (`renovate.json`) proposes updates
of the pins in `versions.env` and of the GitHub Actions; nothing is merged
automatically.
