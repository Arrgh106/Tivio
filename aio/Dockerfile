# syntax=docker/dockerfile:1
# Tivio All-in-One image: the whole backend of the Compose stack in one
# container, supervised by s6-overlay. Build it with aio/build.sh (or
# docker buildx bake -f aio/docker-bake.hcl), which passes the pins of
# versions.env as build arguments and builds Tivio from services/tivio as the
# named context "tivio-server". See aio/README.md.
#
# Every program is the unchanged binary from its pinned upstream image. The
# base is supabase/postgres (Alpine/musl with a Nix-built Postgres). GoTrue,
# PostgREST and Caddy are static; Storage brings the Node runtime of its own
# image; imgproxy, the Edge Runtime and Tivio are glibc programs and run with
# the loader and system libraries of their own images
# (aio/build/collect-glibc.sh).

ARG DB_IMAGE
ARG AUTH_IMAGE
ARG REST_IMAGE
ARG STORAGE_IMAGE
ARG IMGPROXY_IMAGE
ARG FUNCTIONS_IMAGE
ARG CADDY_IMAGE

# --- Upstream images ----------------------------------------------------------

FROM ${AUTH_IMAGE} AS auth
USER root
RUN mkdir /out && export -p | grep -Ev '^export (HOME|HOSTNAME|OLDPWD|PWD|SHLVL)=' > /out/image.env

# PostgREST differs per platform: amd64 is a static binary with a /nix/store
# (no shell), arm64 an Ubuntu image with a dynamically linked binary.
FROM ${REST_IMAGE} AS rest

FROM ${DB_IMAGE} AS rest-files
COPY --from=rest / /rest-root/
COPY aio/build/collect-glibc.sh /usr/local/bin/collect-glibc.sh
RUN set -eu; \
    mkdir -p /out/bin /out/nix/store; \
    cp -L /rest-root/bin/postgrest /out/bin/postgrest; \
    if [ -d /rest-root/nix/store ]; then cp -a /rest-root/nix/store/. /out/nix/store/; fi; \
    sh /usr/local/bin/collect-glibc.sh --optional --root /rest-root /out/glibc /bin/postgrest; \
    mkdir -p /out/glibc

FROM ${STORAGE_IMAGE} AS storage
RUN set -eu; \
    mkdir -p /out/lib; \
    export -p | grep -Ev '^export (HOME|HOSTNAME|OLDPWD|PWD|SHLVL)=' > /out/image.env; \
    for lib in $(ldd /usr/local/bin/node | sed -n 's/^.* => \(\/usr\/lib\/[^ ]*\) (0x.*$/\1/p'); do \
        cp -L "$lib" /out/lib/; \
    done; \
    ls /out/lib

FROM ${CADDY_IMAGE} AS caddy
RUN mkdir /out && export -p | grep -Ev '^export (HOME|HOSTNAME|OLDPWD|PWD|SHLVL)=' > /out/image.env

FROM ${IMGPROXY_IMAGE} AS imgproxy
USER root
COPY aio/build/collect-glibc.sh /usr/local/bin/collect-glibc.sh
RUN set -eu; \
    mkdir /out; \
    export -p | grep -Ev '^export (HOME|HOSTNAME|OLDPWD|PWD|SHLVL)=' > /out/image.env; \
    sh /usr/local/bin/collect-glibc.sh /out/glibc /opt/imgproxy/bin/imgproxy /opt/imgproxy/lib

FROM ${FUNCTIONS_IMAGE} AS functions
COPY aio/build/collect-glibc.sh /usr/local/bin/collect-glibc.sh
RUN set -eu; \
    mkdir /out; \
    export -p | grep -Ev '^export (HOME|HOSTNAME|OLDPWD|PWD|SHLVL)=' > /out/image.env; \
    sh /usr/local/bin/collect-glibc.sh /out/glibc /usr/local/bin/edge-runtime

# The Tivio image of this checkout (services/tivio/Dockerfile, bake target
# "tivio"): a distroless glibc image without a shell, so its libraries are
# listed through chroot.
FROM tivio-server AS tivio

FROM ${DB_IMAGE} AS tivio-glibc
COPY --from=tivio / /tivio-root/
COPY aio/build/collect-glibc.sh /usr/local/bin/collect-glibc.sh
RUN sh /usr/local/bin/collect-glibc.sh --root /tivio-root /out/glibc /tivio

# s6-overlay, checked against the published SHA-256 sums.
FROM ${DB_IMAGE} AS s6
ARG TARGETARCH
ARG S6_OVERLAY_VERSION
RUN set -eu; \
    case "$TARGETARCH" in \
        amd64) arch=x86_64 ;; \
        arm64) arch=aarch64 ;; \
        *) echo "unsupported TARGETARCH: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    apk add --no-cache xz; \
    mkdir -p /s6 /tmp/s6; cd /tmp/s6; \
    for part in noarch "$arch"; do \
        file="s6-overlay-$part.tar.xz"; \
        curl -fsSLO "https://github.com/just-containers/s6-overlay/releases/download/v${S6_OVERLAY_VERSION}/$file"; \
        curl -fsSLO "https://github.com/just-containers/s6-overlay/releases/download/v${S6_OVERLAY_VERSION}/$file.sha256"; \
        sha256sum -c "$file.sha256"; \
        tar -C /s6 -Jxpf "$file"; \
    done

# --- All-in-One image ---------------------------------------------------------

FROM ${DB_IMAGE}

# The environment of the base image, for the database service (the other
# services start with a clean environment, like their own containers).
RUN mkdir -p /usr/local/lib/tivio-aio/image-env && \
    export -p | grep -Ev '^export (HOME|HOSTNAME|OLDPWD|PWD|SHLVL)=' > /usr/local/lib/tivio-aio/image-env/db.env

COPY --from=s6 /s6/ /

# openssl generates the secrets on the first start (scripts/lib/secrets.sh)
# and the backup key fingerprints; jq is for tivio import-account.
RUN apk add --no-cache openssl jq

# One system user per service; imgproxy reads the Storage files.
RUN set -eu; \
    for spec in auth:9101 rest:9102 storage:9103 imgproxy:9104 functions:9105 caddy:9106 tivio:9107; do \
        name="tivio-${spec%%:*}"; id="${spec#*:}"; \
        addgroup -S -g "$id" "$name"; \
        adduser -S -D -H -u "$id" -G "$name" -h /nonexistent -s /sbin/nologin "$name"; \
    done; \
    addgroup tivio-imgproxy tivio-storage

# GoTrue (static) with its migrations.
COPY --from=auth /usr/local/bin/auth /usr/local/bin/auth
COPY --from=auth /usr/local/etc/auth /usr/local/etc/auth
COPY --from=auth /out/image.env /usr/local/lib/tivio-aio/image-env/auth.env
# PostgREST: on amd64 static with the /nix/store OpenSSL configuration it was
# built with, on arm64 with the glibc loader and libraries of its image
# (/usr/local/bin/postgrest is then a wrapper, see below).
COPY --from=rest-files /out/bin/postgrest /opt/postgrest/bin/postgrest
COPY --from=rest-files /out/nix/store /nix/store
COPY --from=rest-files /out/glibc /opt/postgrest/glibc
# Storage API with the Node runtime and C++ libraries of its image.
COPY --from=storage /app /opt/storage/app
COPY --from=storage /usr/local/bin/node /opt/storage/bin/node
COPY --from=storage /out/lib /opt/storage/lib
COPY --from=storage /out/image.env /usr/local/lib/tivio-aio/image-env/storage.env
# imgproxy with libvips (its /opt/imgproxy) and fonts.
COPY --from=imgproxy /opt/imgproxy /opt/imgproxy
COPY --from=imgproxy /out/glibc /opt/imgproxy/glibc
COPY --from=imgproxy /etc/fonts /etc/fonts
COPY --from=imgproxy /usr/share/fonts /usr/share/fonts
COPY --from=imgproxy /out/image.env /usr/local/lib/tivio-aio/image-env/imgproxy.env
# Edge Runtime (without its separate debug symbols) and the Edge Functions.
COPY --from=functions /usr/local/bin/edge-runtime /opt/edge-runtime/bin/edge-runtime
COPY --from=functions /out/glibc /opt/edge-runtime/glibc
COPY --from=functions /out/image.env /usr/local/lib/tivio-aio/image-env/functions.env
COPY volumes/functions /home/deno/functions
# Caddy: API gateway and public listener.
COPY --from=caddy /usr/bin/caddy /usr/bin/caddy
COPY --from=caddy /out/image.env /usr/local/lib/tivio-aio/image-env/caddy.env
# Tivio.
COPY --from=tivio /tivio /opt/tivio/bin/tivio
COPY --from=tivio-glibc /out/glibc /opt/tivio/glibc

# The database initialisation of compose.yml (same files, same names).
COPY volumes/db/webhooks.sql /docker-entrypoint-initdb.d/init-scripts/98-webhooks.sql
COPY volumes/db/roles.sql /docker-entrypoint-initdb.d/init-scripts/99-roles.sql
COPY volumes/db/jwt.sql /docker-entrypoint-initdb.d/init-scripts/99-jwt.sql
COPY volumes/db/_supabase.sql /docker-entrypoint-initdb.d/migrations/97-_supabase.sql
COPY volumes/db/logs.sql /docker-entrypoint-initdb.d/migrations/99-logs.sql
COPY database/migrations/00000000000000_baseline.sql /docker-entrypoint-initdb.d/migrations/99999999990000-tivio-baseline.sql
COPY database/migrations/00000000000001_auth_trigger.sql /docker-entrypoint-initdb.d/migrations/99999999990001-tivio-auth-trigger.sql

# Gateway and edge Caddy configuration of the Compose stack, unchanged.
COPY volumes/api/Caddyfile /etc/caddy/Caddyfile
COPY volumes/api/gateway-entrypoint.sh /usr/local/lib/tivio-aio/gateway-entrypoint.sh
COPY volumes/proxy/caddy/Caddyfile /etc/tivio/edge.Caddyfile

# What ./tivio reads from the repository: defaults, shared shell library,
# migrations and the catalog avatars.
COPY .env.example /usr/local/share/tivio/.env.example
COPY scripts/lib /usr/local/share/tivio/scripts/lib
COPY database/migrations /usr/local/share/tivio/database/migrations
COPY assets/avatars /usr/local/share/tivio/assets/avatars

COPY aio/rootfs/ /

RUN set -eu; \
    chmod 0755 /usr/local/lib/tivio-aio/init /usr/local/lib/tivio-aio/service \
        /usr/local/lib/tivio-aio/check /usr/local/lib/tivio-aio/migrate \
        /usr/local/lib/tivio-aio/seed-avatars /usr/local/lib/tivio-aio/healthcheck \
        /usr/local/lib/tivio-aio/tool /usr/local/bin/tivio \
        /etc/s6-overlay/s6-rc.d/*/run; \
    mkdir -p /etc/s6-overlay/user-bundles.d/user2/contents.d; \
    echo bundle > /etc/s6-overlay/user-bundles.d/user2/type; \
    # The upstream pg_hba.conf trusts every TCP connection from loopback. In \
    # Compose only processes inside the db container connect that way; here \
    # every service does, so loopback needs the password like the Compose \
    # network did. \
    sed -i -E 's/^(host[[:space:]]+all[[:space:]]+all[[:space:]]+(127\.0\.0\.1\/32|::1\/128)[[:space:]]+)trust$/\1scram-sha-256/' /etc/postgresql/pg_hba.conf; \
    if grep -Eq '^[^#]*[[:space:]]trust([[:space:]]|$)' /etc/postgresql/pg_hba.conf; then exit 1; fi; \
    # pgsodium root key and Storage files under /config. \
    ln -sfn /config/postgres/pgsodium_root.key /etc/postgresql-custom/pgsodium_root.key; \
    rm -rf /var/lib/storage; ln -s /config/storage /var/lib/storage; \
    # imgproxy's file system root: only the Storage files (service script). \
    mkdir -p /var/lib/tivio-imgproxy/var/lib; \
    ln -s /config/storage /var/lib/tivio-imgproxy/var/lib/storage; \
    # Caddy binds 80/443 as an unprivileged user (also with host networking). \
    apk add --no-cache --virtual .setcap libcap-setcap; \
    setcap cap_net_bind_service=+ep /usr/bin/caddy; \
    apk del .setcap; \
    # /usr/local/bin/postgrest: the binary, or (arm64) its loader call. \
    if [ -e /opt/postgrest/glibc/ld.so ]; then \
        printf '%s\n' '#!/bin/sh' 'exec /opt/postgrest/glibc/ld.so --library-path /opt/postgrest/glibc /opt/postgrest/bin/postgrest "$@"' > /usr/local/bin/postgrest; \
        chmod 0755 /usr/local/bin/postgrest; \
    else \
        ln -s /opt/postgrest/bin/postgrest /usr/local/bin/postgrest; \
    fi; \
    # Smoke test of every copied program on this base. \
    /usr/local/bin/auth version; \
    /usr/local/bin/postgrest --version; \
    LD_LIBRARY_PATH=/opt/storage/lib /opt/storage/bin/node --version; \
    /opt/imgproxy/glibc/ld.so --library-path /opt/imgproxy/glibc:/opt/imgproxy/lib /opt/imgproxy/bin/imgproxy version; \
    /opt/edge-runtime/glibc/ld.so --library-path /opt/edge-runtime/glibc /opt/edge-runtime/bin/edge-runtime --version; \
    /usr/bin/caddy version; \
    /opt/tivio/glibc/ld.so --library-path /opt/tivio/glibc /opt/tivio/bin/tivio --version

# The source commit, for the manifest of backups (GIT_COMMIT, as ./tivio
# backup writes it); aio/build.sh passes it.
ARG TIVIO_GIT_COMMIT=unknown
RUN printf '%s\n' "$TIVIO_GIT_COMMIT" > /usr/local/share/tivio/git-commit

ENV PATH=/command:/nix/var/nix/profiles/default/bin:/usr/lib/postgresql/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    # A failing service start stops the container; no time limit for the \
    # first start (database initialisation). \
    S6_BEHAVIOUR_IF_STAGE2_FAILS=2 \
    S6_CMD_WAIT_FOR_SERVICES_MAXTIME=0 \
    # docker stop: s6-rc first stops every service in dependency order and \
    # waits for each (Postgres last, fast shutdown); this grace time only \
    # applies to stray processes left after that. \
    S6_KILL_GRACETIME=3000

# The base image stops with SIGINT, which s6 would treat as a reboot request.
STOPSIGNAL SIGTERM
VOLUME ["/config"]
EXPOSE 80 443
HEALTHCHECK --interval=30s --timeout=15s --start-period=10m --retries=3 \
    CMD ["/usr/local/lib/tivio-aio/healthcheck"]
ENTRYPOINT ["/init"]
CMD []
