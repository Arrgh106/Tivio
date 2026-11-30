---
title: Backup and restore
description: Back up the database (with Tivio) and Storage with tivio backup, restore with tivio restore, and move Tivio to another host.
---

## Create a backup

```sh
docker exec tivio tivio backup
```

The tool stops every service except the database, writes the backup,
starts them again and runs `doctor`. Expect a short downtime.

Each backup is a folder under `/config/backups/`, named
`tivio-<time>-<id>`, for example `tivio-20261128T091500Z-a1b2c3`:

| File | Content |
| --- | --- |
| `database.dump` | PostgreSQL data (accounts, app sync data, Storage metadata and the `tivio` schema with sources, accesses, grants, assignments, add-on keys and audit log, and the Root account with its user name and password hash, without its sessions) |
| `storage.tar.gz` | The uploaded files (avatars, covers) |
| `storage-xattrs.jsonl` | The metadata Storage keeps on each file (Content-Type, Cache-Control), which the archive cannot hold |
| `manifest.env` | Format version, creation time, Git commit of the image, migration count, the migration levels of Storage and Auth, and a key fingerprint |
| `SHA256SUMS` | Checksums of the four files |

The folder and its files are readable only by `PUID`.

### Keep `secrets.env` safe, separately

The backup does **not** contain the secrets. Source credentials stay
encrypted in the dump with `TIVIO_SECRET_KEY`, which lives in
`/config/secrets.env`. Without the same key they cannot be read after a
restore, and the restore refuses a backup made with other secrets. Store a
copy of `secrets.env` in a safe place, apart from the backups.

Backups contain account records and Storage files. Store them securely, and
copy them off the server: `/config/backups` is on the same disk as the data.

## Restore a backup

```sh
docker exec tivio tivio restore tivio-20261128T091500Z-a1b2c3 --yes
```

`BACKUP` is a name in `/config/backups`, a path relative to `/config` or an
absolute path inside the container. The restore needs only the database
running, so it also works after a failed restore.

Every check comes before the first change; if one fails, nothing is changed.
The restore:

1. copies the backup's files once into a private directory,
   `/run/tivio/restore.*`, removed afterwards. It lives in the container's
   writable layer (on Unraid: `docker.img`), not on the `/config` disk, and
   needs free space for one more copy of the backup; the restore checks this
   first and stops with a message otherwise. It then checks there that all
   files exist and that the checksums match. Every later step reads only this
   copy, so a file changed during the restore cannot get past the checks;
2. refuses a backup with another number of migrations: restore into the
   same version. It also refuses a backup whose Storage or Auth database
   schema is newer than this image can handle (made by a newer image), with a
   message naming both levels, before it changes anything. A backup with an
   older Storage or Auth schema is restored; Storage and Auth bring it up to
   date at the next start. Backups made before these levels were recorded
   are checked by the migration count only, as before;
3. refuses a backup made with other secrets. The key fingerprint covers
   `JWT_SECRET`, `ANON_KEY` and `TIVIO_SECRET_KEY`; it is a salted hash,
   not the keys. Restore into an installation set up with the secrets of the
   backed-up one (see [Move to another host](#move-to-another-host)). A
   backup without a fingerprint is refused too. It also checks that the
   Storage archive holds only plain files and directories below its root (no
   symbolic or hard links, devices, FIFOs, absolute paths or `..`), and
   `storage-xattrs.jsonl` line by line against the archive. Object names
   with a line break are restored like any other;
4. creates a **safety backup** of the current state, under `/config/backups/`
   as well;
5. replaces the data (in one transaction: if that fails, the database stays
   as it was) and the Storage files with their metadata (owners are not
   taken from the archive, set-user/group-ID bits are removed, and anything
   but files and directories after the extraction stops the restore);
6. sets the Content-Type and Cache-Control of every Storage file that still
   lacks them from the restored database (the output line
   `OK  Storage metadata checked for N objects, M files repaired`);
7. starts the services again, applies the instance settings and runs
   `doctor`.

Keep the safety backup until you have verified the restore. If the database
step fails, the services stay stopped and the message names the safety
backup, which `tivio restore NAME --yes` restores right away.

Only restore backups you trust: a restore runs as the database superuser,
and the fingerprint is a compatibility check, not a proof of origin.

### Backups from before format 2

Backups made before format 2 (without `storage-xattrs.jsonl`) are still
restored. Their archive lost the file metadata, so without step 6 every
uploaded file answered with HTTP 500 after the restore; the restore now
rebuilds it from the database. Images older than format 2 refuse a format-2
backup (`backup SHA256SUMS must list exactly database.dump, storage.tar.gz
and manifest.env`): restore with the same version that made the backup.

### Uploaded files lose their Content-Type

An installation restored with an older version has files without their
metadata: every uploaded file (custom avatars, covers) is served as
`application/octet-stream` with `Cache-Control: no-cache` (Storage 1.60
and older: HTTP 500), and `doctor` reports
`Storage serves avatars/... as application/octet-stream, not image/png ...`.
The repair needs no
backup and only fills in what is missing:

```sh
docker exec tivio tivio storage-repair
```

The container also runs it on every start, before the catalog avatars are
seeded.

## Move to another host

There are two ways to move Tivio to another host, or to set it up again on a
new server. Keep the same domain, so devices stay signed in.

### Copy the whole `/config`

The simplest way, when the old host still works:

1. Stop the container (`docker stop tivio`).
2. Copy the `/config` folder to the new host **as root, with owners kept**,
   for example `rsync -a` or `tar` as root. The service folders inside
   (`postgres`, `storage`, …) belong to the users of the image, see
   [Owners in `/config`](/Tivio/install/all-in-one/#owners-in-config).
3. Start the same image version on the new host with this folder as
   `/config`, the same domain and the same `PUID`/`PGID`.

### Restore a backup on a new server

This works with nothing but a backup and the old `secrets.env`, for example
after the old server was lost. The new container must take over the secrets
on its **first** start: once it has generated its own `secrets.env`, it
ignores an `import.env`.

1. **Use the same version** as the backup. The restore refuses a backup with
   another number of migrations. `GIT_COMMIT=` in the backup's
   `manifest.env` names the version; its image is
   `ghcr.io/arrgh106/tivio:sha-<commit>`. The former image
   `ghcr.io/arrgh106/tivio-aio` (backups made before commit `e90faab`) is no
   longer published; use any `tivio` image with the same number of migrations.
   If the latest image is already
   newer, start that tag, restore, and update afterwards.
2. **Prepare an empty `/config`** before the first start. Put the old
   `secrets.env` there as `import.env` and the backup folder into
   `backups/`. Both must belong to `PUID`: the container refuses an
   `import.env` that belongs to root or to a service user, and the tool reads
   backups as `PUID`. Files you copy as root (as in an Unraid terminal) belong
   to root, so hand them over. On Unraid (`PUID` 99, `PGID` 100):

   ```sh
   mkdir -p /mnt/cache/appdata/tivio-aio/backups
   cp /path/to/old/secrets.env /mnt/cache/appdata/tivio-aio/import.env
   cp -R /path/to/old/backups/tivio-20261128T091500Z-a1b2c3 /mnt/cache/appdata/tivio-aio/backups/
   chown 99:100 /mnt/cache/appdata/tivio-aio/import.env
   chown -R 99:100 /mnt/cache/appdata/tivio-aio/backups
   ```

   On another host use its `PUID:PGID`. `import.env` must be a regular file,
   not a link. Settings you kept in `overrides.env` can be copied the same
   way.
3. **Start the container** with the same domain as before. On the first start
   it takes the secrets from `import.env`, keeps any other settings of it in
   `imported.env` and renames the file to `import.env.done`. Wait until
   `docker exec tivio tivio doctor` reports no failure.
4. **Restore the data:**

   ```sh
   docker exec tivio tivio restore tivio-20261128T091500Z-a1b2c3 --yes
   ```

5. **Point the reverse proxy** at the new container, then check it:

   ```sh
   docker exec tivio tivio doctor --public
   ```

   Sign in to `/manage` and open a Nuvio app: it should still be signed in
   and show its profiles and progress.
