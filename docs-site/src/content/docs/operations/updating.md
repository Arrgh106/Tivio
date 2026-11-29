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

3. **Get the new images.** Pull the pinned images and rebuild Tivio from
   the checkout ([Tivio image](#tivio-image)):

   ```sh
   ./tivio pull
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

## Tivio image

The published image `ghcr.io/arrgh106/tivio` is the
[All-in-One image](/Tivio/install/all-in-one/), not the Tivio service of the
Compose stack. Compose runs a local build of `services/tivio`
(`TIVIO_IMAGE=tivio:local` from `versions.env`):

```sh
docker build -t tivio:local services/tivio
```

Rebuild after every update of the checkout, because `./tivio pull` does not
fetch a local tag. The build needs no Node or Tailwind. A first build takes a
few minutes.

## Time zone rules

The time zone rules for `TIVIO_TIMEZONE` are compiled into the image. When the
rules of your zone change, pull a newer image or rebuild it.
