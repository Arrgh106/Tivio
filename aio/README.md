# The Tivio image (developer notes)

`ghcr.io/arrgh106/tivio` runs the whole Tivio backend in one container,
named `tivio` (Unraid template `unraid/tivio-aio.xml`). It is the only way
Tivio is shipped and the target of CI. Its inputs: the pins in
`versions.env`, `database/migrations`, the Edge Functions in
`aio/functions`, the gateway rules in `aio/gateway` and the Tivio build of
`services/tivio`. For quick web UI previews see developer mode
(`aio/dev/run.sh`, CONTRIBUTING.md).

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

- `tivio`: `services/tivio` with its own Dockerfile (cross-compiled, no
  QEMU for Rust; never published on its own);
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
| `storage` | `STORAGE_IMAGE` (Alpine) | `/app`, the image's own `node` and the libraries it links from `/usr/lib` (`libstdc++`, `libgcc_s`, `libatomic`) |
| `imgproxy` | `IMGPROXY_IMAGE` (Ubuntu) | `/opt/imgproxy`, fonts, glibc loader + system libraries |
| `functions` | `FUNCTIONS_IMAGE` (Debian) | `edge-runtime` (not the 260 MB debug file), glibc loader + libraries |
| `caddy` | `CADDY_IMAGE` | `/usr/bin/caddy` (static) |
| `tivio` | bake target `tivio` (distroless) | `/tivio`, glibc loader + libraries (listed via chroot) |
| `s6` | `DB_IMAGE` | s6-overlay `S6_OVERLAY_VERSION`, SHA-256 checked |
| `xattr` | `DB_IMAGE` (+ Node-API headers of `storage`) | `fs-xattr` `FS_XATTR_VERSION` from npm, SHA-512 checked (`FS_XATTR_SHA512`), compiled for the final base: `/usr/local/lib/tivio-aio/node_modules/fs-xattr` (root's, read-only for the services) for Tivio's own scripts |
| `dbip` | `DB_IMAGE` | DB-IP Lite Country `DBIP_COUNTRY_LITE` (monthly file, SHA-256 of the .gz checked against `DBIP_COUNTRY_LITE_SHA256`), unpacked to `/usr/share/tivio/dbip-country-lite.mmdb` for the geo restriction of the Mediathek source |

The glibc programs (imgproxy, Edge Runtime, Tivio, PostgREST on arm64) run unchanged through the
loader of their own image: `/opt/X/glibc/ld.so --library-path /opt/X/glibc
PROGRAM` (`aio/build/collect-glibc.sh`). The last build step runs every
program once (`version`) on the final base.

The upstream images' `ENV` is captured per stage (`image-env/*.env`) and given
to the matching service, as in its own container.

## Runtime

### s6 services (`aio/rootfs/etc/s6-overlay/s6-rc.d`)

```
init (oneshot) -> db -> imgproxy, gateway
                   db -> db-roles (oneshot) -> auth, rest
                        rest + imgproxy + db-roles -> storage
                        gateway -> functions
               all of them -> migrate (oneshot) -> tivio -> seed-avatars (oneshot) -> caddy
```

- `init`: `/config` layout and owners, secrets, settings, `/etc/hosts`.
- `db-roles`: `tivio_set_service_passwords` (`aio/lib/instance.sh`): the
  roles of GoTrue (`supabase_auth_admin`), PostgREST (`authenticator`) and
  Storage (`supabase_storage_admin`) get their own passwords from
  `secrets.env` (`AUTH_`, `REST_`, `STORAGE_DB_PASSWORD`) on every start,
  before those services start, as `supabase_admin` on the socket. The
  Supabase initialisation gave them `POSTGRES_PASSWORD`; only the `db`
  service gets that one now (for `supabase_admin`/`postgres`), and the
  functions no longer get `SUPABASE_DB_URL`. `pgbouncer` and
  `supabase_functions_admin`, which no service uses, get `PASSWORD NULL`.
  Time limit 60 s (`timeout-up`).
- Longruns start through `service NAME` (`usr/local/lib/tivio-aio/service`)
  with `env -i` and only the variables that service needs
  (`tests/unit-aio-env.expected`), as their own user (`tivio-auth`,
  `tivio-rest`, `tivio-storage`, `tivio-imgproxy`, `tivio-functions`,
  `tivio-caddy`, `tivio-tivio`; Postgres as `postgres`).
  Readiness: `s6-notifyoncheck` with `check NAME`, the service's health
  check. Dependents start only after readiness.
- `migrate`: `tivio_migrate` and `tivio_configure_instance` from
  `aio/lib/instance.sh`, after GoTrue and Storage have created their
  schemas (base services first, then migrations). `tivio_migrate` then
  brings the installed extensions to the versions of the image
  (`tivio_update_extensions`; one that cannot be updated is a warning in
  the log and fails `tivio doctor`, never a failed start).
- `seed-avatars`: `tivio_seed_avatars` through the internal gateway.
- `gateway`: `aio/gateway/Caddyfile` with `gateway-entrypoint.sh`, unchanged,
  bound to `127.0.0.1:8000` (`TIVIO_GATEWAY_BIND_OPTION`). Tivio (`GATEWAY_URL`)
  and the functions (`SUPABASE_URL`) use `http://gateway:8000`.
- `caddy`: `aio/edge/Caddyfile` as the public listener
  (`/manage`, `/addon` -> Tivio, the API paths -> gateway).

The service names (`db`, `auth`, `rest`, `storage`, `imgproxy`,
`functions`, `gateway`, `tivio`) resolve to `127.0.0.1` through `/etc/hosts`,
so URLs and the gateway configuration address the services by name. All internal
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

1. `aio/defaults.env` (the documented settings and their defaults),
2. derived from mode and public URL (`tivio_derive_public_settings`),
3. `/config/imported.env` (non-secret settings of an `import.env`),
4. `/config/overrides.env`,
5. container variables with the name of any key of `aio/defaults.env` (and
   `TZ` as `TIVIO_TIMEZONE` unless that is set).

All three user sources share one allowlist: the keys of
`aio/defaults.env`; any other name in `import.env` or `overrides.env` (e.g.
`PATH`) is skipped with a warning naming the key. A container variable whose
value equals the base image's own ENV (`POSTGRES_DB=postgres`) counts as
unset. The result is
`/run/tivio/runtime.env` (root, 0600).

### Secrets

`/config/secrets.env` holds the deployment secrets (`aio/lib/secrets.sh`:
`POSTGRES_PASSWORD`, `JWT_SECRET`, `ANON_KEY`,
`SERVICE_ROLE_KEY`, `S3_PROTOCOL_ACCESS_KEY_*`, `TIVIO_SECRET_KEY`,
`TIVIO_DB_PASSWORD`, `AUTH_DB_PASSWORD`, `REST_DB_PASSWORD`,
`STORAGE_DB_PASSWORD`). On the first start they come from container variables
or `/config/import.env` (the `secrets.env` of another installation); only
missing ones are generated
with the same code (`tivio_fill_secrets`). Present API keys must be signed
with `JWT_SECRET`. After that the file is authoritative: a container variable
with a different value stops the start. `import.env` is renamed to
`import.env.done`.

`secrets.env` belongs to `PUID:PGID` (0600): the owner of the appdata
share can back it up and move it to another installation. Since that user is not root inside the container,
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
| `tivio/` (`setup-code`: the setup code of the Root account, 0600, only until Root is set up; `tiles/`: the tile pictures Tivio makes from logos, a cache) | `tivio-tivio` | 0700 |
| `backups/`, `exports/` | `PUID:PGID` | 0700 |

Owners are corrected on every start (recursively only where something
differs). Use a path on a disk or cache pool, not `/mnt/user` (FUSE).

The uids inside the image: `postgres` 100:101, `tivio-storage` 9103,
`tivio-imgproxy` 9104, `tivio-functions` 9105, `tivio-caddy` 9106,
`tivio-tivio` 9107 (each with a group of the same number). Rules for the trees (`config-dirs.js`):

- `backups/`, `exports/`: any owner but a service is taken over by PUID (a
  changed PUID, a folder made by root on the host). Inside, files of root
  and of the services stay as they are.
- `postgres/`, `storage/`, `caddy/`, `cache/`, `tivio/`: the top directory must belong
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
  ACL only takes access away. `config-dirs.js` uses Tivio's own pinned
  `fs-xattr` for this (stage `xattr`, loaded by its path next to the
  script), never the Storage service's `node_modules`.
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

### Differences to the upstream Supabase containers (not visible to clients)

- One network namespace: services bind to loopback, names via `/etc/hosts`.
- `pg_hba.conf`: loopback TCP and `supabase_admin` on the Unix socket need
  the password (`scram-sha-256`) instead of `trust`, because every service
  connects from loopback and reaches the socket here.
- Postgres listens on `localhost` only; data in `/config/postgres/data`.
- Storage: `/var/lib/storage` is a link to `/config/storage`.
- imgproxy: `IMGPROXY_LOCAL_FILESYSTEM_ROOT=/var/lib/tivio-imgproxy` instead
  of `/`. That directory holds only `var/lib/storage` (a link to
  `/config/storage`), so the `local:///var/lib/storage/...` URLs Storage
  sends resolve as in separate containers, while `/config` (secrets,
  database) is out of reach. The pinned Storage image has no imgproxy
  signing key setting, so imgproxy stays unsigned; it listens on loopback
  only.
- Files a user puts into `/config` (`overrides.env`, `import.env`) are set
  to `PUID:PGID` 0600 on every start; no service user can read them.
- PUID owns `/config` and can swap any single file there at any moment, so
  `init` (root) opens each of `secrets.env`, `overrides.env`, `import.env`,
  `import.env.done` and `imported.env` once, refuses it unless the opened
  file is that path itself (no symbolic link anywhere) and a regular file
  without other hard links, changes owner and mode through that descriptor
  and reads only a root-only copy of it. It also refuses a file that
  belongs to root or to a service user: PUID could have moved such a file
  there (a hard link is ruled out, a rename is not), and handing it to PUID
  would give PUID a file it never owned. The message names the fix for a
  file that really is the user's, `chown PUID:PGID <host folder of
  /config>/FILE` (on Unraid `chown 99:100 ...`); a file copied in as root on
  the host needs exactly that. A file of any other uid (another host user)
  is taken over by PUID. Writes (`secrets.env`,
  `imported.env`, the rename to `import.env.done`) run as PUID: a temporary
  file next to the target, renamed over it (a link there is replaced, not
  followed).
- The same holds for the directories of `/config` (`postgres`, `storage`,
  `caddy`, `cache`, `tivio`, `backups`, `exports`): `init` creates them and sets
  their owners and modes with `config-dirs.js` (the Node binary of the
  Storage image, as root), which opens every directory with `O_DIRECTORY |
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
- No Studio or Realtime.

## Operator tool (`docker exec tivio tivio ...`)

The container is named `tivio` (Unraid template `<Name>`); the examples use
that name. Nothing in the image depends on it.

`/usr/local/bin/tivio` runs `usr/local/lib/tivio-aio/tool` as root with an
empty environment (it refuses other users). The settings come from
`/run/tivio/runtime.env`; nothing under `/config` is sourced or run.

| Command | What it does |
|---|---|
| `doctor [--public]` | s6 state, then `tivio_check_services` through Caddy's port 80 (proxy mode) or the internal listeners plus the HTTPS listener (HTTPS mode); `tivio_check_extensions` (fails on an extension not at the image's version); `--public` also through the public URL; sign-up warning |
| `credentials` | web UI, backend URL, discovery URL, publishable key |
| `setup-code` | while no Root account exists: the setup code of the web UI's setup page, read as `tivio-tivio` from `/config/tivio/setup-code` (the tivio service writes it, `TIVIO_SETUP_CODE_FILE`, and logs it once as `TIVIO EINRICHTUNGSCODE`); only a code of the expected form is printed. With Root: says so. The file is not part of a backup; a new one is made on every start without Root |
| `root-password [--generate]` | a new Root password: `tivio root-password` of the tivio binary as `tivio-tivio` with `DATABASE_URL` (role `tivio_app`) in its environment, the password on its stdin only (typed twice without echo with `docker exec -it`, otherwise the first line of stdin; `--generate` makes one and prints it once); signs every Root session out and clears the Root login brake |
| `backup` | stops every service but `db` (`s6-rc -d change`), writes a backup to `/config/backups/tivio-…`, starts them again (`s6-rc -u change user`: `migrate` and `seed-avatars` run again), prints `Backup written to …`, then runs `doctor` (an extension not at the image's version is only a WARN there) |
| `restore BACKUP --yes` | `BACKUP` is a name in `/config/backups`, a path relative to `/config`, or an absolute path; needs only `db` running (so it also works after a failed restore); checks first, then safety backup, data, start, `Restore complete …`, `doctor` (extensions only a WARN, as in `backup`) |
| `storage-repair` | sets the Content-Type/Cache-Control that Storage files lack from `storage.objects` (objects served as `application/octet-stream` with `no-cache` after a restore with an older version; HTTP 500 with Storage 1.60 and older); also runs on every start in the `seed-avatars` oneshot, never fatal there and skipped (with a log line) while a `backup`, `restore` or `storage-repair` holds the tool lock |
| `import-account [...]` | `aio/lib/import-account.sh` against `http://gateway:8000` (needs `docker exec -it`) |
| `prepare-rollback --yes` | before switching back to an image from before the services' own database passwords on the same `/config`: stops every service but `db`, gives `supabase_auth_admin`, `authenticator` and `supabase_storage_admin` `POSTGRES_PASSWORD` again (`tivio_rollback_service_passwords`, through stdin); takes `db-roles` down, so the next start of the services (container restart, `restore`; `backup` refuses while they are stopped) gives them their own passwords again |

Backup and restore use `aio/lib/backup.sh` (also the format of the former
launcher, so its backups are restored as well). One backup or restore runs
at a time (`flock`).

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
  number of applied migrations, Storage and GoTrue schemas not newer than
  this image can migrate to (`STORAGE_MIGRATION_LEVEL`: highest id in
  `storage.migrations`, `AUTH_MIGRATION_LEVEL`: highest version in
  `auth.schema_migrations`, recorded from the database at backup time;
  compared with `/usr/local/lib/tivio-aio/image-levels.env`, the newest
  migrations the image ships, written at build time, so the safety backup
  of a failed restore stays restorable; older ones are accepted and
  re-migrated by Storage and GoTrue at the start, backups without these
  fields skip the check), the key fingerprint, and the Storage
  archive (only plain files and directories, no links, devices, FIFOs,
  absolute or `..` paths: judged from busybox tar's own listings, every tar
  error fatal, and from `storage-xattrs.js archive|check`, which reads the
  tar headers itself, so names with line breaks are exact, and refuses
  headers that busybox and GNU tar would read differently; the tar listing
  check stays required) with its
  `storage-xattrs.jsonl` (every line, and each path a regular file of the
  archive). The extraction does not take owners
  from the archive, removes set-id bits and refuses links or special files
  afterwards.
  A failed check
  leaves the services running and writes nothing.
- **Storage metadata**: Storage keeps each object's Content-Type and
  Cache-Control in `user.*` extended attributes of its file, which busybox
  tar drops. `aio/lib/storage-xattrs.js` (the Node binary of the Storage
  image with Tivio's own `fs-xattr`, as `tivio-storage`, without following
  links) writes them
  to `storage-xattrs.jsonl` on backup and sets them again after the
  archive is extracted and checked; then it sets whatever a file still lacks
  from `storage.objects.metadata` (format-1 backups). `doctor` GETs one
  catalog avatar and names `tivio storage-repair` when it is not served as
  `image/png` (or answers HTTP 500).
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
  `pg_dump`/`pg_restore`); only `docker stop` shuts it down.

Moving an installation to a new container: copy its `/config/secrets.env`
to `/config/import.env` and the backup directory to `/config/backups/` of
the new, not yet started container, both owned by `PUID:PGID` (init refuses
an `import.env` of root, see above; the tool reads backups as PUID), start
it, then `docker exec tivio tivio restore NAME --yes`
(`tests/smoke-aio-move.sh`). The user steps are on the docs site
(Backup and restore, Move to another host).

## Health check

`usr/local/lib/tivio-aio/healthcheck`: every longrun up and ready in s6,
`/manage/healthz`, the gateway's discovery answer and Caddy on port 80.

## Tests and publishing

The `aio` job of `.github/workflows/validate.yml` builds the amd64 image
(and Tivio of the same checkout, tagged `tivio-server:ci`) with
`aio/build.sh` and runs, against `AIO_IMAGE=tivio:ci`:

- `tests/aio-database-bootstrap.sh`: the database after its initdb scripts
  (only the init and db services started), `tests/assert-schema.sh
  database`, and the sign-up defaults of a new installation.
- `tests/smoke-aio.sh`: the smoke suite (the same asserts as before the
  move to one image), through `tests/lib/target.sh` (settings and keys the
  container resolved from `/config`, exec wrapper `tests/lib/aio-exec`, the
  tool in the container). The container uses the host network (ports 80,
  3000, 3001, 5000, 5001, 5432, 8000, 8080, 9000, 9999 must be free); the
  migration upgrade case starts with every migration but the latest.
- `tests/aio-config-hardening.sh`: the settings-file hardening.
- `tests/aio-review-focus.sh`: clean `docker stop` and restart without
  recovery, refused restore of another installation's backup, `/config`
  owned by PUID 99 / PGID 100.
- `tests/smoke-aio-move.sh`: one container → a new one (secrets as
  `import.env`) → back, with tokens, Tivio session and Storage metadata.
- `tests/smoke-aio-upgrade.sh`: the previous published image (pinned by
  digest) on a populated `/config`, then this image on the same `/config`.

`tests/unit-aio-env.sh` (static job, no image) checks the environment every
service of the `service` script gets against `tests/unit-aio-env.expected`
(first written from the former multi-container setup), and that
every variable the script reads is a key of `aio/defaults.env`, a secret or
one of init's own.

`.github/workflows/publish-aio.yml` builds linux/amd64 and linux/arm64 and
pushes `ghcr.io/arrgh106/tivio:sha-<commit>` (and `:latest` while that commit
is the tip of `main`) after a green Validate run of a push to `main`; it checks
that only the `aio` target is pushed and that the published image is this
image for both platforms. No other workflow publishes an image. Renovate
(`renovate.json`) proposes updates of the pins in `versions.env` and of the
GitHub Actions; nothing is merged automatically.
