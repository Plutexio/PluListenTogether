#!/usr/bin/env bash
# Deploys (or updates) the PluListenTogether server from this git clone.
# Run it on the server itself; it never touches .env or compose.override.yaml.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/deploy-server.sh [--no-pull] [--prune] [-h|--help]

Builds and (re)starts the server with Docker Compose from this git clone,
then waits for its health check.

  --no-pull   deploy the checked-out commit as it is (no git pull)
  --prune     remove dangling Docker images afterwards
  -h, --help  show this help

First time: cp .env.example .env, set PLT_SERVER_KEY to a long random value
(openssl rand -hex 32) and chmod 600 .env.
EOF
}

say() { printf '\033[36m::\033[0m %s\n' "$*"; }
die() { printf '\033[31m!!\033[0m %s\n' "$*" >&2; exit 1; }

pull=1
prune=0
for arg in "$@"; do
    case "$arg" in
        --no-pull) pull=0 ;;
        --prune) prune=1 ;;
        -h | --help) usage; exit 0 ;;
        *) usage >&2; die "unknown option: $arg" ;;
    esac
done

cd "$(dirname "$(readlink -f "$0")")/.."
git rev-parse --is-inside-work-tree >/dev/null 2>&1 || die "$(pwd) is not a git clone"
[ -f compose.yaml ] || die "no compose.yaml in $(pwd)"

if ! git diff --quiet HEAD --; then
    git status --short --untracked-files=no >&2
    die "tracked files have local changes (above); commit, stash or revert them first"
fi

if [ "$pull" = 1 ]; then
    before=$(git rev-parse HEAD)
    say "Updating from $(git remote get-url origin 2>/dev/null || echo origin)"
    git pull --ff-only || die "cannot fast-forward; resolve it by hand"
    if [ "$(git rev-parse HEAD)" != "$before" ]; then
        # This script may have changed: run the new version of it.
        args=(--no-pull)
        [ "$prune" = 1 ] && args+=(--prune)
        exec "$0" "${args[@]}"
    fi
fi

# Read single values from .env without sourcing it (it is not a shell script).
env_value() {
    sed -n "s/^[[:space:]]*$1[[:space:]]*=[[:space:]]*//p" .env | tail -n 1 |
        sed -e 's/[[:space:]]*$//' -e 's/^"\(.*\)"$/\1/' -e "s/^'\(.*\)'$/\1/"
}

env_help="cp .env.example .env, set PLT_SERVER_KEY to the output of 'openssl rand -hex 32', then chmod 600 .env"
[ -f .env ] || die "no .env: $env_help"
key=$(env_value PLT_SERVER_KEY)
if [ -z "$key" ] || [ "$key" = "change-me" ]; then
    die "PLT_SERVER_KEY is not set in .env: $env_help"
fi
if [ "${#key}" -lt 32 ]; then
    die "PLT_SERVER_KEY in .env is shorter than 32 characters (the server refuses it): $env_help"
fi
unset key
if [ "$(stat -c %a .env)" != 600 ]; then
    say "Note: .env is readable by others; consider chmod 600 .env"
fi

port=$(env_value PLT_HOST_PORT)
port=${port:-7880}
case "$port" in
    '' | *[!0-9]*) die "PLT_HOST_PORT in .env is not a number" ;;
esac

if command -v ss >/dev/null && ss -Hltn "sport = :$port" | grep -q .; then
    # Fine when it is our own container from an earlier deploy.
    if ! docker compose ps --status running -q 2>/dev/null | grep -q .; then
        die "port 127.0.0.1:$port is already in use by something else (an old install?); stop it or set PLT_HOST_PORT in .env"
    fi
fi

say "Building and starting the server on 127.0.0.1:$port"
docker compose up -d --build

say "Waiting for the health check"
healthy=0
for _ in $(seq 30); do
    if curl -fsS "http://127.0.0.1:$port/health" >/dev/null 2>&1; then
        healthy=1
        break
    fi
    sleep 1
done

say "Deployed $(git log -1 --oneline)"
docker compose ps
docker compose logs --tail 5
if [ "$healthy" != 1 ]; then
    die "the server did not answer on http://127.0.0.1:$port/health within 30 s"
fi
say "Health check ok"

if [ "$prune" = 1 ]; then
    say "Removing dangling images"
    docker image prune -f
fi
