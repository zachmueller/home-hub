#!/bin/sh
# Dev only: makes the broker's key and ACL private to Mosquitto's user, then
# starts it. There's no password file: every client logs in with a client
# certificate (dev/make-certs.sh), and its common name is its login.
set -eu

umask 077
secrets=/mosquitto/secrets
mkdir -p "$secrets"
cp /mosquitto/config/acl_file "$secrets/acl_file"
chown -R mosquitto:mosquitto "$secrets" /mosquitto/certs
chmod 0700 "$secrets"
chmod 0600 "$secrets/acl_file" /mosquitto/certs/mosquitto.key /mosquitto/certs/admin.key

exec /docker-entrypoint.sh /usr/sbin/mosquitto -c /mosquitto/config/mosquitto.conf
