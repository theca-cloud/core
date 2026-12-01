#!/usr/bin/env sh
# Every CI check, run natively: `scripts/ci.sh` runs them all (locally, and the
# pre-push hook); `scripts/ci.sh <step>` runs one, as the Woodpecker steps do:
#   lint  formatting, .sqlx/ up to date, clippy (needs the database)
#   test  every test (database, S3, SMTP, GlitchTip, litmus)
#   wasm  the crates built for the browser
#   deny  licenses, advisories, sources
# Locally it uses the dev environment (scripts/dev.sh); CI sets DATABASE_URL itself.
set -eu
cd "$(dirname "$0")/.."

step=${1:-all}
case "$step" in
    all | lint | test | wasm | deny) ;;
    *)
        echo "usage: scripts/ci.sh [lint|test|wasm|deny]" >&2
        exit 2
        ;;
esac

for tool in cargo-deny sqlx; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "$tool is missing, see the README prerequisites" >&2
        exit 1
    fi
done
# Only when the environment doesn't provide DATABASE_URL (CI does; a local .env
# may be present in the workspace, e.g. with scripts/ci-docker.sh).
if [ -z "${DATABASE_URL:-}" ] && [ -f .env ]; then
    set -a
    . ./.env
    set +a
fi

database() {
    : "${DATABASE_URL:?DATABASE_URL is required: run scripts/dev.sh}"
    # The database may still be starting (CI service): retry for up to 30 s.
    attempt=0
    until sqlx migrate run --source crates/core/migrations; do
        attempt=$((attempt + 1))
        [ "$attempt" -lt 30 ] || exit 1
        sleep 1
    done
}

s3() {
    # Locally, .env points to the dev Garage (scripts/dev.sh). In CI, start a
    # throwaway Garage (its binary is in the CI image).
    [ -n "${S3_TEST_HOST:-}" ] && return
    if ! command -v garage >/dev/null 2>&1; then
        echo "no S3 for the tests: run scripts/dev.sh (or use the CI image)" >&2
        exit 1
    fi
    mkdir -p /tmp/garage
    garage -c ci/garage.toml server >/tmp/garage/server.log 2>&1 &
    scripts/garage-init.sh /tmp/garage/secrets garage -c ci/garage.toml
    export S3_TEST_HOST=http://127.0.0.1:3900 S3_TEST_REGION=garage S3_TEST_BUCKET=theca \
        S3_TEST_ACCESS_KEY_FILE=/tmp/garage/secrets/s3_access_key \
        S3_TEST_SECRET_KEY_FILE=/tmp/garage/secrets/s3_secret_key
}

# The error reports' tests run against a real GlitchTip (scripts/glitchtip.sh): its URL is in
# .env locally (scripts/dev.sh writes it with a token), and in the environment in CI, where the
# test account and its token are made here, once the service answers.
glitchtip() {
    : "${GLITCHTIP_URL:?GLITCHTIP_URL is required: run scripts/dev.sh}"
    GLITCHTIP_TOKEN=$(scripts/glitchtip.sh)
    export GLITCHTIP_TOKEN
}

# The last release's tag: vX.Y.Z until 1.0, X.Y.Z from it. The highest
# version, not the nearest tag: a shallow clone can't hide it.
last_release() {
    git fetch -q --tags origin 2>/dev/null || true
    version=$(git tag --list | sed -nE 's/^v?([0-9]+\.[0-9]+\.[0-9]+)$/\1/p' | sort -V | tail -1)
    [ -n "$version" ] || return 1
    if git rev-parse -q --verify "refs/tags/$version" >/dev/null; then
        echo "$version"
    else
        echo "v$version"
    fi
}

# Released migrations are never edited nor deleted (wiki: Architecture,
# Schema and migrations): data already depends on them. Against the working tree, so an
# uncommitted edit fails too; renames count as a deletion.
migration_guard() {
    last=$(last_release) || return 0
    edited=$(git diff --name-only --no-renames --diff-filter=MD "$last" -- crates/core/migrations)
    if [ -n "$edited" ]; then
        echo "released migrations edited or deleted since $last: add a new migration instead" >&2
        echo "$edited" >&2
        exit 1
    fi
}

# openapi.json against the last release's: no breaking change to /api/v1 (a
# client built against any 1.x keeps working). From 1.0 on: betas may break.
api_compatibility() {
    if ! command -v oasdiff >/dev/null 2>&1; then
        echo "oasdiff missing: API compatibility not checked here (the CI checks it)"
        return
    fi
    last=$(last_release) || {
        echo "no release yet: no API to stay compatible with"
        return
    }
    case "$last" in
    v0.* | 0.*)
        # Beta (wiki: Releases, Branches and versions): the API may still break until 1.0.
        echo "last release $last is beta (0.x): breaking API changes allowed until 1.0"
        return
        ;;
    esac
    git show "$last:openapi.json" >target/released-openapi.json
    oasdiff breaking target/released-openapi.json openapi.json --fail-on ERR
}

if [ "$step" = all ] || [ "$step" = lint ]; then
    database
    cargo fmt --all --check
    # The lib and the binaries only: `--all-targets` would compile the dev-dependency
    # theca-stats, whose own query macros run against its schema, not this database.
    cargo sqlx prepare --workspace --check -- --lib --bins
    # Offline: theca-stats (a dev-dependency) carries its own .sqlx, and its query macros
    # must not run against this database.
    SQLX_OFFLINE=true cargo clippy --workspace --all-targets -- -D warnings
    migration_guard
    api_compatibility
fi
if [ "$step" = all ] || [ "$step" = test ]; then
    database
    s3
    glitchtip
    SQLX_OFFLINE=true cargo test --workspace
fi
if [ "$step" = all ] || [ "$step" = wasm ]; then
    cargo build -p theca-common -p theca-client -p theca-password --target wasm32-unknown-unknown
fi
if [ "$step" = all ] || [ "$step" = deny ]; then
    cargo deny check
fi
echo "CI checks passed ($step)"
