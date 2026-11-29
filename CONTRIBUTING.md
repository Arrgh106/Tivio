# Contributing to Tivio

Thanks for your interest. Bug reports, small fixes and documentation
improvements are welcome. For larger changes, please open an issue first so we
can agree on the approach.

Security problems go through a private advisory, not a public issue. See
[SECURITY.md](SECURITY.md).

## Repository layout

| Path | What it is |
| --- | --- |
| `aio/` | The image (`ghcr.io/arrgh106/tivio`): Dockerfile, s6 services, init and the `tivio` tool, shell library (`aio/lib`), settings defaults (`aio/defaults.env`), gateway and edge Caddyfiles, database init scripts, Edge Functions; `aio/dev/` is the local developer mode |
| `database/` | Migrations of the backend database (the schema the Nuvio apps use, plus Tivio's own) |
| `services/tivio/` | The Tivio service (Rust): web UI `/manage` and add-on `/addon` |
| `tests/` | Shell unit tests and smoke tests used by CI |
| `docs/` | Developer documentation |
| `docs-site/` | The documentation site (Astro Starlight) |

The tables, views and functions in the `public` schema and the Edge Function
paths are the API of the Nuvio apps. Do not rename them. Internal schemas
(`tivio`, `tivio_private`, `tivio_migrations`) are Tivio's own.

## Develop Tivio locally

You need Rust (stable), Docker and Bash. On Windows, Git Bash works.

1. Start a throwaway Postgres with all migrations applied. It runs as the
   container `tivio-testdb` on `127.0.0.1:55432`:

   ```sh
   cd services/tivio
   bash scripts/test-db.sh up
   ```

2. Run the tests against it:

   ```sh
   TEST_DATABASE_URL=$(bash scripts/test-db.sh url) cargo test
   ```

3. Before you push, run the same checks as CI:

   ```sh
   cargo fmt --check
   cargo clippy --locked --all-targets -- -D warnings
   ```

4. Remove the database when you are done:

   ```sh
   bash scripts/test-db.sh down
   ```

### Styles (Tailwind)

The CSS is built with the standalone Tailwind v4 CLI from
`services/tivio/tailwind.css` into `services/tivio/assets/app.css`. Put the
binary at `services/tivio/tools/tailwindcss` (`tailwindcss.exe` on Windows)
or set `TAILWIND_BIN`. `cargo build` then regenerates `assets/app.css`
whenever templates or styles change.

Without the binary, the build uses the committed `assets/app.css`. If you
change templates or classes, rebuild it and commit `assets/app.css` together
with your change, because the Docker image does not run Tailwind.

### Preview web UI changes (developer mode)

`aio/dev/run.sh` runs the real image locally with made-up demo data and swaps
in Tivio built from your checkout, so a change to a template, the CSS or the
Rust code is visible in about ten seconds instead of after a full image build.
You need Docker (on Windows: Docker Desktop) and a POSIX shell (Git Bash or
WSL); Rust is not needed on the host, Tivio is built in a `rust:1-bookworm`
container with cached cargo volumes.

```sh
aio/dev/run.sh up       # first run: builds the image tivio:dev and Tivio,
                        # starts the container, loads the demo data
                        # -> http://localhost:8089/manage
                        #    anna@example.com / tivio-demo (super-admin)
aio/dev/run.sh reload   # after a change: rebuild Tivio, restart only the
                        # tivio service (s6) in the running container
aio/dev/run.sh watch    # reload on every change under services/tivio
aio/dev/run.sh logs     # follow the container log
aio/dev/run.sh down     # remove the container and its /config
aio/dev/run.sh clean    # down plus the cargo caches
```

- Templates (askama) and assets are compiled into the binary, so every change
  is a quick incremental `cargo build` (dev profile, dependencies optimised);
  Tailwind runs on the host first when `services/tivio/tools/tailwindcss[.exe]`
  is there. Measured on a Windows PC: about 10 s from saving a template or a
  Rust file to the new page; the first build about 2 minutes.
- The other accounts are the demo accounts of
  [scripts/screenshots](scripts/screenshots/README.md) (`ben@`, `grosseltern@`,
  `nachbarn@example.com`), all with the password `tivio-demo`. Session cookies
  survive a reload.
- After changes outside `services/tivio` (`aio/`, `database/migrations`),
  rebuild the image: `AIO_TAGS=tivio:dev aio/build.sh --load`, then
  `aio/dev/run.sh down` and `up`.
- `TIVIO_DEV_PORT` changes the port (bound to `127.0.0.1` only);
  `TIVIO_DEV_IMAGE` uses another image, e.g. `tivio:local`.

This is only a local preview. The image has no developer switch: the
container runs the shipped image with its own init, service users and
`/config` checks; the script only mounts its build read-only over
`/opt/tivio/bin` (owned by root, as in the image) and uses a fresh volume as
`/config` with the public demo key of the screenshots. Never use it with a
real `/config`. The usual quality bar still applies before anything is
deployed: open a pull request, let CI build the image and run the tests
below, and have it reviewed.

### Tests against the container

The smoke tests in `tests/smoke-*.sh` and `tests/aio-*.sh` run against the
All-in-One container and are run by CI (the `aio` job of
`.github/workflows/validate.yml`); each starts its own container from
`AIO_IMAGE`, e.g. `AIO_IMAGE=tivio:local ./tests/smoke-aio.sh` after
`aio/build.sh --load`.

All image versions are pinned in `versions.env`; `aio/build.sh` passes them
to the image build.

### Kurz auf Deutsch: Web-Oberfläche lokal ansehen

`aio/dev/run.sh up` startet das echte Image lokal mit erfundenen Demodaten
und baut Tivio aus dem Arbeitsstand (in einem `rust:1-bookworm`-Container,
Rust auf dem Rechner ist nicht nötig). Danach unter
http://localhost:8089/manage mit `anna@example.com` / `tivio-demo` anmelden.
Nach einer Änderung an Templates, CSS oder Rust-Code baut
`aio/dev/run.sh reload` Tivio neu und startet nur den Tivio-Dienst neu
(etwa 10 Sekunden); `aio/dev/run.sh watch` macht das bei jeder Änderung
selbst, `aio/dev/run.sh down` räumt auf. Unter Windows in Git Bash oder WSL
ausführen. Das ist nur eine Vorschau: Das Image hat keinen Entwicklerschalter,
das Skript hängt nur seinen Build schreibgeschützt ein und nutzt ein frisches
`/config` mit dem öffentlichen Demo-Schlüssel – nie mit einer echten
Installation verwenden. Vor dem Einspielen gilt weiter: Pull Request, CI und
Review.

## Documentation site

The site lives in `docs-site/` and needs Node 22:

```sh
cd docs-site
npm ci
npm run dev     # live preview
npm run build   # production build, also checks links
```

English pages are the default; the German pages live under
`src/content/docs/de/`. Please update both languages when you change a page.

## Commit style

- One logical change per commit, with tests where it makes sense.
- Subject line: `type(scope): summary`, for example
  `fix(tivio): keep the profile filter after saving`. Common types are
  `feat`, `fix`, `docs`, `test` and `style`. The scope is optional.
- Keep the subject short and use the imperative mood. Explain the "why" in the
  body if it is not obvious.
- Use LF line endings.

## License

By contributing, you agree that your contributions are licensed under the
[Apache License 2.0](LICENSE).
