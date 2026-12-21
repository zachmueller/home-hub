#!/bin/sh
# Writes .env from .env.example, giving every `change-me` its own random
# throwaway password. Refuses to touch an existing .env.
set -eu

cd "$(dirname "$0")/.."

if [ -e .env ]; then
    echo "make-env: .env already exists, leaving it alone" >&2
    exit 1
fi

umask 077
while IFS= read -r line; do
    case "$line" in
        *=change-me) printf '%s=%s\n' "${line%%=*}" "$(openssl rand -hex 16)" ;;
        *) printf '%s\n' "$line" ;;
    esac
done < .env.example > .env

echo "make-env: wrote .env with random dev passwords"
