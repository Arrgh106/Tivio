# Contributing to Tivio

Thanks for your interest. Bug reports, small fixes and documentation
improvements are welcome. For larger changes, please open an issue first so we
can agree on the approach.

Security problems go through a private advisory, not a public issue. See
[SECURITY.md](SECURITY.md).

## Repository layout

| Path | What it is |
| --- | --- |
| `aio/` | The image (`ghcr.io/arrgh106/tivio`): Dockerfile, s6 services, init and the `tivio` tool, shell library (`aio/lib`), settings defaults (`aio/defaults.env`), gateway and edge Caddyfiles, database init scripts, Edge Functions |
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

### Launcher and stack

The smoke tests in `tests/smoke-*.sh` and `tests/aio-*.sh` run against the
All-in-One container and are run by CI (the `aio` job of
`.github/workflows/validate.yml`); each starts its own container from
`AIO_IMAGE`.

All image versions are pinned in `versions.env`, for Compose and the
All-in-One image alike. `./tivio`, CI and the tests set
`COMPOSE_ENV_FILES=versions.env,.env`; a plain `docker compose` call needs the
same variable (Docker Compose 2.23 or newer).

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
