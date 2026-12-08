#!/usr/bin/env sh
# Starts the dev environment, writes .env and the dev secret files, migrates the DB.
# Idempotent: run it as often as needed. Start over: scripts/dev.sh --down; rm -rf data/ .env
# --down stops this checkout's services (data/ and .env stay): do it in a worktree before
# `git worktree remove`.
set -eu
cd "$(dirname "$0")/.."

# A worktree has services of its own: the compose file's fixed `name:` would make it act on
# the main checkout's containers (theca/computer#140). Its project is theca-core-<folder>,
# written to .env on the first run; the main checkout (or a folder outside git) keeps the
# compose file's name. Worked out before anything else, so --down never reaches the main
# checkout's containers, whatever .env holds.
project=$(sed -n 's/^COMPOSE_PROJECT_NAME=//p' .env 2>/dev/null || true)
if [ -z "$project" ]; then
    # --git-dir is the worktree's own folder in .git/worktrees/, --git-common-dir the main one
    dirs=$(git rev-parse --path-format=absolute --git-dir --git-common-dir 2>/dev/null || true)
    if [ -n "$dirs" ] && [ "$(echo "$dirs" | sed -n 1p)" != "$(echo "$dirs" | sed -n 2p)" ]; then
        project=theca-core-$(basename "$PWD")
    fi
fi
[ -z "$project" ] || export COMPOSE_PROJECT_NAME=$project
# The containers writing data/ run as the developer, so data/ can be removed without sudo.
host_user=$(id -u):$(id -g)
export HOST_USER=$host_user

if [ "${1:-}" = --down ]; then
    docker compose down
    exit 0
fi

if ! command -v sqlx >/dev/null 2>&1; then
    echo "sqlx-cli is missing: cargo install --locked sqlx-cli --no-default-features --features postgres,rustls" >&2
    exit 1
fi

# Host ports bound by a container, running or not: a stopped worktree's services keep theirs.
ids=$(docker ps -aq)
bound=" "
if [ -n "$ids" ]; then
    # (unquoted on purpose: one argument per container id)
    bound=" $(docker inspect --format '{{range $p, $b := .HostConfig.PortBindings}}{{range $b}}{{.HostPort}} {{end}}{{end}}' $ids | tr '\n' ' ') "
fi

# A host port: the one .env has, else `default` or the next free one (another
# project, a stopped worktree's services, may hold it), kept in .env from then on.
port() {
    value=$(sed -n "s/^$1=//p" .env 2>/dev/null || true)
    if [ -z "$value" ]; then
        value=$2
        while nc -z 127.0.0.1 "$value" 2>/dev/null || [ "${bound#*" $value "}" != "$bound" ]; do
            value=$((value + 1))
        done
    fi
    echo "$value"
}
postgres_port=$(port POSTGRES_PORT 5432)
garage_port=$(port S3_PORT 3900)
garage_webui_port=$(port GARAGE_WEBUI_PORT 3909)
mailpit_smtp_port=$(port MAILPIT_SMTP_PORT 1025)
mailpit_port=$(port MAILPIT_PORT 8025)
pgweb_port=$(port PGWEB_PORT 8081)
glitchtip_port=$(port GLITCHTIP_PORT 8000)
# The tests' GlitchTip token is kept from one run to the next (a new one is made only when it
# stopped working).
glitchtip_token=$(sed -n 's/^GLITCHTIP_TOKEN=//p' .env 2>/dev/null || true)

# The password is generated once, then reused from .env.
if [ -f .env ]; then
    password=$(sed -n 's/^POSTGRES_PASSWORD=//p' .env)
elif [ -d data/postgres ]; then
    echo "data/postgres exists but .env is missing: its password is lost. Run: rm -rf data/" >&2
    exit 1
else
    password=$(openssl rand -hex 24)
fi
url="postgres://theca:$password@localhost:$postgres_port/theca"

mkdir -p data/secrets data/garage
printf '%s\n' "$url" > data/secrets/database_url
# Generated once: the server only reads its keys.
for key in server_key data_key; do
    [ -s "data/secrets/$key" ] || openssl rand -hex 32 > "data/secrets/$key"
done

# Garage config, secrets generated once.
if [ ! -f data/garage/garage.toml ]; then
    cat > data/garage/garage.toml <<TOML
metadata_dir = "/var/lib/garage/meta"
data_dir = "/var/lib/garage/data"
db_engine = "sqlite"
replication_factor = 1
rpc_bind_addr = "[::]:3901"
rpc_public_addr = "127.0.0.1:3901"
rpc_secret = "$(openssl rand -hex 32)"

[s3_api]
s3_region = "garage"
api_bind_addr = "[::]:3900"
root_domain = ".s3.garage.localhost"

[admin]
api_bind_addr = "[::]:3903"
admin_token = "$(openssl rand -base64 32)"
TOML
fi

{
    echo "# Written by scripts/dev.sh. Ports: edit them here, then run it again."
    [ -z "$project" ] || echo "COMPOSE_PROJECT_NAME=$project"
    cat <<ENV
HOST_USER=$host_user
POSTGRES_PORT=$postgres_port
S3_PORT=$garage_port
GARAGE_WEBUI_PORT=$garage_webui_port
MAILPIT_SMTP_PORT=$mailpit_smtp_port
MAILPIT_PORT=$mailpit_port
PGWEB_PORT=$pgweb_port
GLITCHTIP_PORT=$glitchtip_port
POSTGRES_USER=theca
POSTGRES_PASSWORD=$password
POSTGRES_DB=theca
# Read by sqlx's macros at compile time only; the server reads DATABASE_URL__FILE.
DATABASE_URL=$url
DATABASE_URL__FILE=data/secrets/database_url
SERVER_KEY__FILE=data/secrets/server_key
DATA_KEY__FILE=data/secrets/data_key
PUBLIC_URL=http://localhost:8080
# SMTP for tests (Mailpit).
MAILPIT_TEST_HOST=localhost
MAILPIT_TEST_SMTP_PORT=$mailpit_smtp_port
MAILPIT_TEST_API_PORT=$mailpit_port
# The error tracker for the error reports' tests (GlitchTip, its account's token below).
GLITCHTIP_URL=http://localhost:$glitchtip_port
# S3 backend for tests (Garage).
S3_TEST_HOST=http://localhost:$garage_port
S3_TEST_REGION=garage
S3_TEST_BUCKET=theca
S3_TEST_ACCESS_KEY_FILE=$PWD/data/secrets/s3_access_key
S3_TEST_SECRET_KEY_FILE=$PWD/data/secrets/s3_secret_key
ENV
} > .env

# A data/ made by containers that ran as root or as postgres (before HOST_USER) is the
# developer's from now on: stop the services, hand it over (the Postgres image is the one
# compose uses, so it is here already; Garage's has no shell), and start as usual. The data
# is kept. A folder the developer can't read is another owner's too: find's error counts.
if [ -d data ] && [ -n "$(find data ! -user "$(id -u)" 2>&1 | head -n 1)" ]; then
    docker compose down
    docker run --rm -v "$PWD/data:/data" --entrypoint chown postgres:18 -R "$host_user" /data
fi
mkdir -p data/postgres data/garage/meta data/garage/data

# GlitchTip keeps its data in a database of its own, which must exist before it starts
docker compose up -d --wait postgres
docker compose exec -T postgres psql -U theca -d theca -qAt -c "SELECT 1 FROM pg_database WHERE datname = 'glitchtip'" | grep -q 1 ||
    docker compose exec -T postgres psql -U theca -d theca -q -c "CREATE DATABASE glitchtip"
docker compose up -d --wait
scripts/garage-init.sh data/secrets docker compose exec -T garage /garage
sqlx migrate run --source crates/core/migrations
GLITCHTIP_URL=http://localhost:$glitchtip_port GLITCHTIP_TOKEN=$glitchtip_token scripts/glitchtip.sh > data/secrets/glitchtip_token
printf 'GLITCHTIP_TOKEN=%s\n' "$(cat data/secrets/glitchtip_token)" >> .env
echo "Dev environment ready: database explorer http://localhost:$pgweb_port, S3 explorer http://localhost:$garage_webui_port, emails http://localhost:$mailpit_port (see .env)"
