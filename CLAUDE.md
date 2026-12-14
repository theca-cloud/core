@../docs/CLAUDE.md

# This repo: `core`

Cargo workspace with `common` (lib, native + WASM), `core` (server: lib + thin binary), `client` (lib used by every Rust client), and the SQL migrations.

Crates: `crates/common` (`theca-common`), `crates/core` (`theca-core`, binary `theca-server`), `crates/client` (`theca-client`).

Build, run and test commands: see the README.

- **reqwest's `read_timeout` counts from the request's start until the answer's headers** (then per read of the body): it cut every slow upload (sprint 11, fixed in 1.3.3). Requests sending long bodies go through `Client::sending()`, which has none.
- **A paused tokio clock (`start_paused`) fires every timer against real I/O**, the connect timeout too: a timeout test passed for the wrong one. Timeout tests run in real time, with the client's timeouts short under `cfg(test)`.
- **Rust's Unicode can be ahead of PostgreSQL's**: `char::to_lowercase` knew Unicode 17's new letters while PostgreSQL 18's `lower()` didn't. `name::key` copies `lower()` character by character; `the_name_key_is_lower` (tests/schema.rs) fails when a Rust or PostgreSQL upgrade moves either side: update `key`'s exceptions then (Rust 1.100 added 20 more, theca/core#72). To see it alone, without the full CI: `set -a; . ./.env; set +a; SQLX_OFFLINE=true RUSTUP_TOOLCHAIN=1.100.1 cargo test -p theca-core --test schema the_name_key_is_lower` (a few seconds once built). `SQLX_OFFLINE=true` is needed with `DATABASE_URL` set: the `theca-stats` dev-dependency's `query!` macros would otherwise check against the dev database and fail to compile.
- **Switching to a branch with fewer migrations** leaves the dev database ahead of the code (`sqlx`: "migration … was previously applied but is missing"). Reset it from that branch: `set -a; . ./.env; set +a; cargo sqlx database reset -y --source crates/core/migrations`.
- **`cargo sqlx prepare` runs with `-- --lib --bins`, not `--all-targets`**: the `theca-stats` dev-dependency's own `query!` macros fail to compile in the test targets. A query that only a test uses is a runtime `sqlx::query`.
- **A worktree's services are its own**: the compose project is `theca-core` (fixed in `docker-compose.yml`) in the main checkout only; `scripts/dev.sh` in a worktree writes `COMPOSE_PROJECT_NAME=theca-core-<folder>` to its `.env`, with ports and a `data/` of its own. Before `git worktree remove`: `scripts/dev.sh --down` there. The containers run as the developer (`HOST_USER`), so `data/` goes without `sudo`; a `data/` made by root is handed over by `dev.sh` once (theca/computer#140).
- **A debug build's default collector is dead** (`stats::DEFAULT_URL` is `http://127.0.0.1:9`, `PROJECT_URL` the real one only in a release build): a test server never counts as an instance of stats.theca.rs (it did, before theca/core#45: the dashboard showed 163 instances and 12 computers before any release could report). A test that wants a collector names it (`tests/common/stats.rs`: the real one, in-process). A repo whose tests build core from a release tag gets this only once it pins a core that has it (wiki: Usage statistics).
- **The OIDC tests' fake provider signs HS256** (the client secret) and can't see a change of the asymmetric crypto; `fake_idp_es256` (`tests/auth.rs`) publishes a P-256 key and signs with it. An upgrade of `openidconnect`, `p256`, `ecdsa` or `crypto-bigint` runs both; RS256, ES384 and EdDSA are untested.
- **The error reports' tests need GlitchTip** (`docker-compose.yml`, a real one; `scripts/dev.sh` makes its database `glitchtip` in the dev Postgres and `scripts/glitchtip.sh` the account `tests@example.com`, an organization and a team `theca`, whose token it writes to `.env` as `GLITCHTIP_TOKEN`; CI's service takes `GLITCHTIP_URL` and `scripts/ci.sh test` makes the token). Each test makes a project of its own (`tests/common/glitchtip.rs`). Without a Valkey, GlitchTip needs `VALKEY_URL` set to the empty string, or it looks for a host `valkey` and never answers (stack wiki: GlitchTip).

@README.md
