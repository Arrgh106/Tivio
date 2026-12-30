# syntax=docker/dockerfile:1
# Tivio image: the whole backend (database, GoTrue, PostgREST, Storage,
# imgproxy, Edge Runtime, API gateway, Tivio, edge proxy) in one container,
# supervised by s6-overlay. Build it with aio/build.sh (or
# docker buildx bake -f aio/docker-bake.hcl), which passes the pins of
# versions.env as build arguments and builds Tivio from services/tivio as the
# named context "tivio-server". See aio/README.md.
#
# Every program is the unchanged binary from its pinned upstream image. The
# base is supabase/postgres (Alpine/musl with a Nix-built Postgres). GoTrue,
# PostgREST and Caddy are static; Storage brings the Node runtime of its own
# image; imgproxy, the Edge Runtime and Tivio are glibc programs and run with
# the loader and system libraries of their own images
# (aio/build/collect-glibc.sh). The one thing built here is fs-xattr for
# Tivio's own scripts (stage xattr).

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

# fs-xattr for Tivio's own scripts (config-dirs.js runs as root,
# storage-xattrs.js as tivio-storage), independent of the module set inside
# the Storage image: the pinned npm release (FS_XATTR_VERSION), checked
# against FS_XATTR_SHA512, compiled on the final base (its musl) against the
# Node-API headers of the Node that runs it. Node-API is ABI-stable, so a
# newer Node of a later Storage image loads the same build. The addon has no
# dependencies and no install scripts are run; its C code wraps every
# Node-API call in assert(), so it is built without NDEBUG (as node-gyp does).
FROM ${DB_IMAGE} AS xattr
ARG FS_XATTR_VERSION
ARG FS_XATTR_SHA512
COPY --from=storage /usr/local/include/node /usr/local/include/node
RUN set -eu; \
    # set -e ignores a failing test on the left of &&: each one exits. \
    [ -n "$FS_XATTR_VERSION" ] || { echo "FS_XATTR_VERSION is not set (versions.env)" >&2; exit 1; }; \
    [ -n "$FS_XATTR_SHA512" ] || { echo "FS_XATTR_SHA512 is not set (versions.env)" >&2; exit 1; }; \
    apk add --no-cache gcc musl-dev; \
    mkdir -p /tmp/fs-xattr /out/fs-xattr/build/Release; cd /tmp/fs-xattr; \
    curl -fsSLo fs-xattr.tgz "https://registry.npmjs.org/fs-xattr/-/fs-xattr-${FS_XATTR_VERSION}.tgz"; \
    echo "${FS_XATTR_SHA512}  fs-xattr.tgz" | sha512sum -c -; \
    tar -xzf fs-xattr.tgz; \
    grep -Fqx "  \"version\": \"${FS_XATTR_VERSION}\"," package/package.json; \
    gcc -O2 -fPIC -shared -Wall -DNODE_GYP_MODULE_NAME=xattr -I/usr/local/include/node \
        -o /out/fs-xattr/build/Release/xattr.node package/src/*.c; \
    cp package/index.js package/package.json package/LICENSE /out/fs-xattr/

# DB-IP Lite Country for the geo restriction of the Mediathek source: the
# pinned monthly file (DBIP_COUNTRY_LITE), checked against
# DBIP_COUNTRY_LITE_SHA256 (of the .gz; DB-IP publishes no checksum).
FROM ${DB_IMAGE} AS dbip
ARG DBIP_COUNTRY_LITE
ARG DBIP_COUNTRY_LITE_SHA256
RUN set -eu; \
    [ -n "$DBIP_COUNTRY_LITE" ] || { echo "DBIP_COUNTRY_LITE is not set (versions.env)" >&2; exit 1; }; \
    [ -n "$DBIP_COUNTRY_LITE_SHA256" ] || { echo "DBIP_COUNTRY_LITE_SHA256 is not set (versions.env)" >&2; exit 1; }; \
    mkdir -p /tmp/dbip /out; cd /tmp/dbip; \
    curl -fsSLo dbip.mmdb.gz "https://download.db-ip.com/free/dbip-country-lite-${DBIP_COUNTRY_LITE}.mmdb.gz"; \
    echo "${DBIP_COUNTRY_LITE_SHA256}  dbip.mmdb.gz" | sha256sum -c -; \
    gzip -dc dbip.mmdb.gz > dbip-country-lite.mmdb; \
    [ -s dbip-country-lite.mmdb ]; \
    # The tree to copy, with the modes of the final image. \
    install -d -m 0755 /out/share /out/share/tivio; \
    install -m 0644 dbip-country-lite.mmdb /out/share/tivio/dbip-country-lite.mmdb

# --- All-in-One image ---------------------------------------------------------

FROM ${DB_IMAGE}

# The environment of the base image, for the database service (the other
# services start with a clean environment, like their own containers).
RUN mkdir -p /usr/local/lib/tivio-aio/image-env && \
    export -p | grep -Ev '^export (HOME|HOSTNAME|OLDPWD|PWD|SHLVL)=' > /usr/local/lib/tivio-aio/image-env/db.env

COPY --from=s6 /s6/ /

# openssl generates the secrets on the first start (aio/lib/secrets.sh)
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
# Tivio's own fs-xattr (stage xattr), root's and read-only for everyone else.
COPY --from=xattr --chown=0:0 /out/fs-xattr /usr/local/lib/tivio-aio/node_modules/fs-xattr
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
COPY aio/functions /home/deno/functions
# Caddy: API gateway and public listener.
COPY --from=caddy /usr/bin/caddy /usr/bin/caddy
COPY --from=caddy /out/image.env /usr/local/lib/tivio-aio/image-env/caddy.env
# Tivio.
COPY --from=tivio /tivio /opt/tivio/bin/tivio
# Read by the tivio service (TIVIO_GEO_DB); world-readable, owned by root.
# No --chmod here: it would also apply to the directory COPY creates
# (/usr/share/tivio without execute bits); the modes come from the dbip stage.
COPY --from=dbip --chown=0:0 /out/share/ /usr/share/
COPY --from=tivio-glibc /out/glibc /opt/tivio/glibc

# The database initialisation (the same files and names as
# services/tivio/scripts/test-db.sh mounts).
COPY aio/db/webhooks.sql /docker-entrypoint-initdb.d/init-scripts/98-webhooks.sql
COPY aio/db/roles.sql /docker-entrypoint-initdb.d/init-scripts/99-roles.sql
COPY aio/db/jwt.sql /docker-entrypoint-initdb.d/init-scripts/99-jwt.sql
COPY aio/db/_supabase.sql /docker-entrypoint-initdb.d/migrations/97-_supabase.sql
COPY aio/db/logs.sql /docker-entrypoint-initdb.d/migrations/99-logs.sql
COPY database/migrations/00000000000000_baseline.sql /docker-entrypoint-initdb.d/migrations/99999999990000-tivio-baseline.sql
COPY database/migrations/00000000000001_auth_trigger.sql /docker-entrypoint-initdb.d/migrations/99999999990001-tivio-auth-trigger.sql

# Caddy configuration: the API gateway rules and the edge proxy.
COPY aio/gateway/Caddyfile /etc/caddy/Caddyfile
COPY aio/gateway/gateway-entrypoint.sh /usr/local/lib/tivio-aio/gateway-entrypoint.sh
COPY aio/edge/Caddyfile /etc/tivio/edge.Caddyfile

# The settings and their defaults, the shell library, the migrations and the
# catalog avatars.
COPY aio/defaults.env /usr/local/share/tivio/defaults.env
COPY aio/lib /usr/local/share/tivio/lib
COPY database/migrations /usr/local/share/tivio/database/migrations
COPY assets/avatars /usr/local/share/tivio/assets/avatars

COPY aio/rootfs/ /

RUN set -eu; \
    chmod 0755 /usr/local/lib/tivio-aio/init /usr/local/lib/tivio-aio/service \
        /usr/local/lib/tivio-aio/check /usr/local/lib/tivio-aio/migrate \
        /usr/local/lib/tivio-aio/db-roles \
        /usr/local/lib/tivio-aio/seed-avatars /usr/local/lib/tivio-aio/healthcheck \
        /usr/local/lib/tivio-aio/tool /usr/local/bin/tivio \
        /etc/s6-overlay/s6-rc.d/*/run; \
    mkdir -p /etc/s6-overlay/user-bundles.d/user2/contents.d; \
    echo bundle > /etc/s6-overlay/user-bundles.d/user2/type; \
    # The upstream pg_hba.conf trusts every TCP connection from loopback \
    # (meant for the processes of a database container alone); here every \
    # service connects that way, so loopback needs the password. Since \
    # 17.12 it also trusts supabase_admin on the Unix socket, which every \
    # service user here reaches as well: password there too, as up to 17.6. \
    sed -i -E \
        -e 's/^(host[[:space:]]+all[[:space:]]+all[[:space:]]+(127\.0\.0\.1\/32|::1\/128)[[:space:]]+)trust$/\1scram-sha-256/' \
        -e 's/^(local[[:space:]]+all[[:space:]]+supabase_admin[[:space:]]+)trust$/\1scram-sha-256/' \
        /etc/postgresql/pg_hba.conf; \
    if grep -En '^[^#]*[[:space:]]trust([[:space:]]|$)' /etc/postgresql/pg_hba.conf; then \
        echo "pg_hba.conf of the base image still trusts the lines above" >&2; exit 1; \
    fi; \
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
    # What root runs: the Node binary and libraries of the Storage image and \
    # Tivio's fs-xattr, owned by root and writable by root alone (links are \
    # judged by owner only: their mode is always 0777). fs-xattr must be \
    # loadable by the Node that runs the scripts, with the functions they use. \
    if find /opt/storage/bin /opt/storage/lib /usr/local/lib/tivio-aio/node_modules \( ! -user 0 -o ! -group 0 -o \( ! -type l -perm /022 \) \) | grep .; then exit 1; fi; \
    # Their parents too (whoever can write there could swap bin/ or lib/). \
    if find /opt /opt/storage /usr/local/lib/tivio-aio -maxdepth 0 \( ! -user 0 -o ! -group 0 -o -perm /022 \) | grep .; then exit 1; fi; \
    env -i LD_LIBRARY_PATH=/opt/storage/lib /opt/storage/bin/node -e 'const x = require("/usr/local/lib/tivio-aio/node_modules/fs-xattr"); for (const f of ["getSync", "setSync", "listSync", "removeSync"]) if (typeof x[f] !== "function") throw new Error(`fs-xattr: no ${f}`); x.listSync("/")'; \
    /opt/imgproxy/glibc/ld.so --library-path /opt/imgproxy/glibc:/opt/imgproxy/lib /opt/imgproxy/bin/imgproxy version; \
    /opt/edge-runtime/glibc/ld.so --library-path /opt/edge-runtime/glibc /opt/edge-runtime/bin/edge-runtime --version; \
    /usr/bin/caddy version; \
    /opt/tivio/glibc/ld.so --library-path /opt/tivio/glibc /opt/tivio/bin/tivio --version

# The newest Storage and GoTrue migrations this image ships, for the restore
# check (tivio_verify_backup): the highest numeric prefix of Storage's tenant
# migrations (its migration ids) and of GoTrue's migrations (their
# versions). Root's, read-only; the build fails without both.
RUN set -eu; \
    level() { sed -n 's/^\([0-9][0-9]*\)[-_].*\.sql$/\1/p' | sed 's/^0*//; s/^$/0/' | sort -n | tail -n 1; }; \
    storage_level=$(ls /opt/storage/app/migrations/tenant | level); \
    auth_level=$(ls /usr/local/etc/auth/migrations | level); \
    case "$storage_level:$auth_level" in \
        *[!0-9:]*|:*|*:) echo "cannot compute the Storage/GoTrue migration levels ($storage_level:$auth_level)" >&2; exit 1 ;; \
    esac; \
    printf 'STORAGE_MIGRATION_LEVEL=%s\nAUTH_MIGRATION_LEVEL=%s\n' "$storage_level" "$auth_level" > /usr/local/lib/tivio-aio/image-levels.env; \
    chmod 0444 /usr/local/lib/tivio-aio/image-levels.env; \
    cat /usr/local/lib/tivio-aio/image-levels.env

# The source commit, for the manifest of backups (GIT_COMMIT); aio/build.sh
# passes it.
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
