# Theca core

**Looking for Theca itself?** It's a self-hosted cloud storage: run it from [theca-cloud/ce](https://github.com/theca-cloud/ce) (the `thecacloud/ce` image), or [try the demo](https://demo.theca.rs). Questions or support: [Discord](https://discord.gg/JBTfacSm4G). This repository is for developers.

The Theca server and the Rust libraries shared by its clients:

- `common`: API types, chunking, hashing, name rules (native + WASM).
- `core`: the server (API, WebDAV, background jobs, migrations).
- `client`: the engine every Rust client is built on (auth, upload, download).

Configuring a server: [CONFIGURATION.md](CONFIGURATION.md). Contributing: [CONTRIBUTING.md](CONTRIBUTING.md).

To run Theca, use the community edition's image, `thecacloud/ce` on Docker Hub: the server and the web app, built from source. The `core` image this repository builds is the web app's dev and test server only, never shipped.

## Development

Prerequisites: Rust (the toolchain is pinned in `rust-toolchain.toml`), Docker, and:

```sh
cargo install --locked sqlx-cli --no-default-features --features postgres,rustls
cargo install --locked cargo-deny
```

```sh
scripts/dev.sh                 # start Postgres, write .env and dev secrets, migrate (idempotent)
cargo run -p theca-core        # run the server on :8080 (binary: theca-server)
cargo run -p theca-core -- healthcheck   # probe /api/health, exit 0 or 1
cargo test --workspace         # needs scripts/dev.sh (tests use the dev Postgres and Garage)
UPDATE_OPENAPI=1 cargo test    # regenerate openapi.json after changing the API
cargo sqlx prepare --workspace -- --lib --bins   # refresh .sqlx/ after changing a query
sqlx database reset -y -f --source crates/core/migrations   # start the dev database over (released migrations are never edited: add one)
scripts/ci.sh [lint|test|wasm|deny]   # every CI check natively, or one step
scripts/ci-docker.sh           # the real Woodpecker pipeline, in Docker (needs woodpecker-cli)
scripts/glitchtip.sh            # (GLITCHTIP_URL set) the tests' account on GlitchTip, its token on stdout
scripts/install-hooks.sh       # run scripts/ci.sh before every push (bypass: git push --no-verify)
scripts/release.sh --dry-run   # the next version and its changelog
GITEA_TOKEN=... scripts/release-local.sh   # the npm step in the CI image, without publishing
cargo fmt --all                # fix formatting
```


Dev explorers: database (pgweb, no login) http://localhost:8081, S3 (garage-webui) http://localhost:3909, emails (Mailpit) http://localhost:8025 (SMTP on `localhost:1025`), the error tracker the error reports' tests send to (GlitchTip, a real one: sign in with the account `scripts/glitchtip.sh` makes, `tests@example.com`) http://localhost:8000. Those are the defaults: `scripts/dev.sh` takes the next free port when another project holds one, and writes every port to `.env` (edit them there).

Start over: `rm -rf data/ .env`, then `scripts/dev.sh`.

CI runs in `git.pband.ch/theca/ci-rust`, built from `ci/Dockerfile` and pushed by `scripts/ci-image.sh` (after `docker login git.pband.ch`). Bumping Rust: update `rust-toolchain.toml`, run `scripts/ci-image.sh`, then update the image tag in `.woodpecker/*.yaml`.

Releases: `scripts/release.sh` on `dev` (`scripts/release.sh 1.0.0` for that version) merges `dev` into `prod` as the commit `X.Y.Z`, tags it, and writes the upgrade test's dump (`scripts/upgrade-dump.sh`). Pushing the tag (`git push origin prod dev X.Y.Z`) publishes: the `core` image (`git.pband.ch/theca/core`, amd64 and arm64, for the web app's dev and tests), `@theca/client` on the Gitea npm registry, the Gitea release with `openapi.json`, then `prod` mirrored to GitHub. Release candidates (`X.Y.Z-rc`, `rc`) come from `dev`. Released migrations are never edited: CI refuses it.

License: AGPL-3.0.
