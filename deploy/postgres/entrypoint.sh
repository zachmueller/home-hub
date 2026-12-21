#!/bin/sh
# Renders pg_hba.conf from its template, then hands over to the image's own
# entrypoint. The addresses aren't in the repo, so they come from .env.
set -eu

: "${POSTGRES_DB:?}" "${PG_HBA_ROUTER_NETWORK:?}" "${PG_HBA_ANALYST_ADDRESS:?}"

# An address with a stray character could add a rule, so check the shape:
# an IPv4 address with a prefix length.
for address in "$PG_HBA_ROUTER_NETWORK" "$PG_HBA_ANALYST_ADDRESS"; do
    if ! printf '%s' "$address" | grep -Eq '^[0-9]{1,3}(\.[0-9]{1,3}){3}/[0-9]{1,2}$'; then
        echo "pg_hba: '$address' isn't an address like 192.0.2.10/32" >&2
        exit 1
    fi
done
if ! printf '%s' "$POSTGRES_DB" | grep -Eq '^[A-Za-z_][A-Za-z0-9_]*$'; then
    echo "pg_hba: '$POSTGRES_DB' isn't a plain database name" >&2
    exit 1
fi

# Written again on every start, so remove the last one first. Not in /tmp:
# the kernel stops even root from overwriting another user's file there.
rendered=/etc/postgresql/pg_hba.conf
umask 077
rm -f "$rendered"
sed -e "s|@DATABASE@|$POSTGRES_DB|g" \
    -e "s|@ROUTER_NETWORK@|$PG_HBA_ROUTER_NETWORK|g" \
    -e "s|@ANALYST_ADDRESS@|$PG_HBA_ANALYST_ADDRESS|g" \
    /etc/postgresql/pg_hba.conf.template > "$rendered"
chown postgres:postgres "$rendered"

exec docker-entrypoint.sh "$@"
