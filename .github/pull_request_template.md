## What and why

<!-- What does this change, and why? Link the issue if there is one (Fixes #123). -->

## How it was tested

<!-- Commands you ran, e.g. `cargo test`, `./tests/unit-compose-names.sh`, a manual check in /manage. -->

## Checklist

- [ ] Tests pass locally (`cargo test`, `cargo fmt --check`, `cargo clippy`) or the change does not touch Rust code
- [ ] `services/tivio/assets/app.css` is rebuilt and committed if templates or styles changed
- [ ] Documentation is updated (English and German) if behaviour or settings changed
- [ ] No change to the database schema, functions or Edge Function paths that the Nuvio apps use
- [ ] No secrets, real names, addresses or domains in code, screenshots or logs
