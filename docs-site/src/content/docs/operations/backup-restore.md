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
| `database.dump` | PostgreSQL data (accounts, app sync data, Storage metadata and the `tivio` schema with sources, offers, assignments, add-on keys, admins and audit log) |
| `storage.tar.gz` | The uploaded files (avatars, covers) |
| `manifest.env` | Format version, creation time, Git commit and migration count |
| `SHA256SUMS` | Checksums of the three files |

The folder and its files are readable only by the owner.

### Keep `.env` safe, separately

The backup does **not** contain `.env`. Source credentials stay encrypted in
the dump with `TIVIO_SECRET_KEY`, which lives in `.env`. Without the same key
they cannot be read after a restore. Store a copy of `.env` in a safe place,
apart from the backups.

Backups contain account records and Storage files. Store them securely.

## Restore a backup

```sh
./tivio restore backups/tivio-20261128T091500Z-a1b2c3 --yes
```

The restore:

1. checks that all four files exist and that the checksums match;
2. refuses a backup from a newer database schema (update the checkout first);
3. creates a **safety backup** of the current state, under `backups/` as well;
4. replaces the data and the Storage files;
5. starts the stack again, applies any newer migrations and runs
   `./tivio doctor`.

Keep the safety backup until you have verified the restore.

Backups made before the rename from Nuvio self-host are called `nuvio-…`. They
have the same layout and are restored the same way. A backup from before
Tivio restores with empty Tivio tables.

## Before updating

Always take the backup **before** you update the checkout. `./tivio backup`
restarts the stack from the current Compose files, and on a checkout that is
newer than the running stack it would start Tivio before its migrations have
run. See [Updating](/Tivio/operations/updating/).
