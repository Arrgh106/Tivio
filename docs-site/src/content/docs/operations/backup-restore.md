---
title: Backup and restore
description: Back up the database (with Tivio) and Storage with ./tivio backup, and restore with ./tivio restore.
---

## Create a backup

```sh
./tivio backup
```

The launcher stops every service except the database, writes the backup,
starts the stack again and runs `./tivio doctor`. Expect a short downtime.

Each backup is a folder under `backups/`, named
`tivio-<time>-<id>`, for example `backups/tivio-20261128T091500Z-a1b2c3`:

| File | Content |
| --- | --- |
| `database.dump` | PostgreSQL data (accounts, app sync data, Storage metadata and the `tivio` schema with sources, accesses, grants, assignments, add-on keys, admins and audit log) |
| `storage.tar.gz` | The uploaded files (avatars, covers) |
| `storage-xattrs.jsonl` | The metadata Storage keeps on each file (Content-Type, Cache-Control), which the archive cannot hold |
| `manifest.env` | Format version, creation time, Git commit, migration count and a key fingerprint |
| `SHA256SUMS` | Checksums of the four files |

The folder and its files are readable only by the owner.

### Keep `.env` safe, separately

The backup does **not** contain `.env`. Source credentials stay encrypted in
the dump with `TIVIO_SECRET_KEY`, which lives in `.env`. Without the same key
they cannot be read after a restore. Store a copy of `.env` in a safe place,
apart from the backups.

Backups contain account records and Storage files. Store them securely.

## All-in-One container

In the [All-in-One container](/Tivio/install/all-in-one/) the same backups
are made with `docker exec tivio-aio tivio backup` and
`docker exec tivio-aio tivio restore NAME --yes`. They land in
`/config/backups`, and the format is the same in both directions, so it is
also the way to move between Compose and All-in-One. The secrets are in
`/config/secrets.env` instead of `.env`: back that file up separately too.
Only restore backups you trust: the restore runs as the database superuser
and the key fingerprint is a compatibility check, not authentication.

## Restore a backup

```sh
./tivio restore backups/tivio-20261128T091500Z-a1b2c3 --yes
```

The restore:

Every check comes before the first change; if one fails, nothing is changed.

1. copies the backup's files once into a private directory, removed
   afterwards: with Compose `backups/.restore.*` next to the backups, in the
   All-in-One container `/run/tivio/restore.*`, which lives in the
   container's writable layer (on Unraid: `docker.img`), not on the
   `/config` disk. That place needs free space for one more copy of the
   backup; the restore checks this first and stops with a message
   otherwise. It then checks there that all files exist and that the
   checksums match. Every later step reads only this copy, so a file changed
   during the restore cannot get past the checks;
2. refuses a backup with another number of migrations: restore into the
   same version;
3. refuses a backup made with other secrets. The key fingerprint covers
   `JWT_SECRET`, `ANON_KEY` and `TIVIO_SECRET_KEY`; it is a salted hash,
   not the keys. Restore into an installation set up with the `.env` of the
   backed-up one. A backup without a fingerprint is refused too;
   it also checks that the Storage archive holds only plain files and
   directories below its root (no symbolic or hard links, devices, FIFOs,
   absolute paths or `..`), and `storage-xattrs.jsonl` line by line against
   the archive. Object names with a line break are restored like any other;
4. creates a **safety backup** of the current state, under `backups/` as well;
5. replaces the data (in one transaction: if that fails, the database stays
   as it was) and the Storage files with their metadata (owners are not
   taken from the archive, set-user/group-ID bits are removed, and anything
   but files and directories after the extraction stops the restore);
6. sets the Content-Type and Cache-Control of every Storage file that still
   lacks them from the restored database (the output line
   `OK  Storage metadata checked for N objects, M files repaired`);
7. starts the stack again, applies the instance settings and runs
   `./tivio doctor`.

Keep the safety backup until you have verified the restore.

### Backups from before format 2

Backups made before this version (format 1, without
`storage-xattrs.jsonl`) are still restored. Their archive lost the file
metadata, so without step 6 every uploaded file answered with HTTP 500
after the restore; the restore now rebuilds it from the database. Launchers
and images older than this version refuse a format-2 backup (`backup
SHA256SUMS must list exactly database.dump, storage.tar.gz and
manifest.env`): restore with the same version that made the backup.

### Uploaded files answer HTTP 500

An installation restored with an older version has files without their
metadata: every uploaded file (custom avatars, covers) answers HTTP 500,
and `doctor` reports `Storage answers HTTP 500 ...`. The repair needs no
backup and only fills in what is missing:

```sh
./tivio storage-repair                       # Compose
docker exec tivio-aio tivio storage-repair   # All-in-One
```

`./tivio up` (also `migrate`, `backup` and `restore`) and the All-in-One
container also run it on every start, before the catalog
avatars are seeded.

Only restore backups you trust: a restore runs as the database superuser,
and the fingerprint is a compatibility check, not a proof of origin.

## Before updating

Always take the backup **before** you update the checkout. `./tivio backup`
restarts the stack from the current Compose files, and on a checkout that is
newer than the running stack it would start Tivio before its migrations have
run. See [Updating](/Tivio/operations/updating/).
