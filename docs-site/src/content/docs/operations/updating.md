---
title: Updating
description: Back up first, update the checkout, pull or build the image, then run ./tivio up.
---

## The update procedure

1. **Back up first**, while the checkout still matches the running stack:

   ```sh
   ./tivio backup
   ```

2. **Update the checkout:**

   ```sh
   git pull --ff-only
   ```

3. **Get the new images.** With the published image (the default,
   `TIVIO_IMAGE=ghcr.io/arrgh106/tivio:latest`):

   ```sh
   ./tivio pull
   ```

   With a local build (`TIVIO_IMAGE=tivio:local`), rebuild it instead:

   ```sh
   docker build -t tivio:local services/tivio
   ```

4. **Start:**

   ```sh
   ./tivio up
   ```

   `./tivio up` starts the backend services first, applies pending
   migrations, sets the database role of Tivio and only then starts Tivio and
   Caddy. It runs the health checks at the end.

Run `./tivio up` after updating, before other commands such as
`./tivio backup`.

## Rollback

A backup can only be restored into the same version it was made with:
`./tivio restore` refuses a backup whose number of database migrations differs
from the current database. To go back to an earlier version, check out the
previous version, start with a fresh database, run `./tivio up`, and then
restore:

```sh
./tivio restore BACKUP --yes
```

## Image from GHCR

`ghcr.io/arrgh106/tivio` is built for `linux/amd64` and `linux/arm64` and
published on every push to `main` that changes the Tivio service.

If `./tivio pull` fails with `unauthorized` or `denied`, the package is not
public (yet). Log in with a GitHub token that may read packages:

```sh
docker login ghcr.io -u <github-user>   # password: a token with read:packages
```

or build the image locally.

## Local image

```sh
docker build -t tivio:local services/tivio
```

Then set `TIVIO_IMAGE=tivio:local` in `.env` and run `./tivio up`. Rebuild
after every update of the checkout, because `./tivio pull` cannot fetch a
local tag. The build needs no Node or Tailwind. A first build takes a few
minutes.

## Time zone rules

The time zone rules for `TIVIO_TIMEZONE` are compiled into the image. When the
rules of your zone change, pull a newer image or rebuild it.
