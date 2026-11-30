---
title: Updating
description: Back up first, pull the new image and recreate the container; migrations run at start.
---

## The update procedure

1. **Back up first:**

   ```sh
   docker exec tivio tivio backup
   ```

2. **Pull the new image and recreate the container** with the same
   settings:

   - **Unraid:** on the Docker page, **Check for Updates**, then
     **apply update**.
   - **`docker run`:** pull the image, remove the container and run the same
     `docker run` command as before (the data stays in `/config`):

     ```sh
     docker pull ghcr.io/arrgh106/tivio:latest
     docker stop tivio && docker rm tivio
     ```

     Then start it again with the same command as before, see
     [With `docker run`](/Tivio/install/all-in-one/#with-docker-run).

   - **`compose.yml`:** `docker compose pull && docker compose up -d`.

3. **Check it:** on the start, the container applies pending database
   migrations and updates the database extensions to the versions of the
   image before it starts Tivio. Then run:

   ```sh
   docker exec tivio tivio doctor
   ```

:::note[Update to the Root account]
The first start of a version with the Root account puts the web UI into
setup mode, and the former admin account becomes an ordinary account. Its
sources that use an internal address, or a host name that resolves into the
home network, stop delivering streams right away, until Root creates them
again as Root sources. Order: update → setup code from the log → set up Root
→ create the home servers again as Root sources and assign them → delete the
old sources → remove `TIVIO_BOOTSTRAP_ADMIN_EMAIL`. See
[Upgrading from an older version](/Tivio/guides/administration/#upgrading-from-an-older-version).
:::

## Image tags

`ghcr.io/arrgh106/tivio:latest` is the current version of `main`. Every
version is also published as `ghcr.io/arrgh106/tivio:sha-<commit>`, for
example to stay on one version or to go back to it.

## Rollback

A backup can only be restored into the same version it was made with: the
restore refuses a backup whose number of database migrations differs from
the current database. The database of a newer version cannot simply be used
by an older image either. To go back:

1. Find the version of the backup you made before the update: the line
   `GIT_COMMIT=` in its `manifest.env`.
2. Stop the container and move its `/config` folder aside (keep it).
3. Start the image `ghcr.io/arrgh106/tivio:sha-<that commit>` with a new,
   empty `/config` that holds the secrets and the backup, and restore it,
   as in [Move to another host](/Tivio/operations/backup-restore/#move-to-another-host).
   On Unraid, enter that image in the template's **Repository** field.
   The former image `ghcr.io/arrgh106/tivio-aio` (backups made before commit
   `e90faab`) is no longer published; use any `tivio` image with the same
   number of migrations.

Going back across the update to the Root account only works this way: with
the backup made before that update, restored into the older image. Its
database cannot be used by an older image on the same `/config`.

For other updates, if you switch the image back on the same `/config`
instead, without a restore, run this in the running container first:

```sh
docker exec tivio tivio prepare-rollback --yes
```

Auth, the REST API and Storage sign in to the database with their own
passwords (`AUTH_DB_PASSWORD`, `REST_DB_PASSWORD`, `STORAGE_DB_PASSWORD` in
`secrets.env`). Images from before these passwords sign them in with
`POSTGRES_PASSWORD`, so they would not start. The command gives the three
database roles that password again and stops the services; then stop the
container and start the older image. To stay on the current version after
all, restart the container instead: its start gives the roles their own
passwords again. With a new, empty `/config` (the steps above) this is not
needed.

## Time zone rules

The time zone rules for `TIVIO_TIMEZONE` are compiled into the image. When the
rules of your zone change, pull a newer image.
