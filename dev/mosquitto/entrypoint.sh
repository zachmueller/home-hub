#!/bin/sh
# Dev only: builds the broker's password file from the throwaway passwords in
# .env, then starts Mosquitto. The Pi's password file is built from 1Password
# by deploy/scripts/make-password-file (WP4).
set -eu

# Nothing written here should be readable by other users.
umask 077

secrets=/mosquitto/secrets
mkdir -p "$secrets"
password_file="$secrets/password_file"
: > "$password_file"

mosquitto_passwd -b "$password_file" router "$MQTT_ROUTER_PASSWORD"
mosquitto_passwd -b "$password_file" homeassistant "$MQTT_HOMEASSISTANT_PASSWORD"
mosquitto_passwd -b "$password_file" admin "$MQTT_ADMIN_PASSWORD"
# Every dev device shares one password.
for device in $MQTT_DEV_DEVICES; do
    mosquitto_passwd -b "$password_file" "$device" "$MQTT_DEVICE_PASSWORD"
done

# Mosquitto wants both files private to its own user.
cp /mosquitto/config/acl_file "$secrets/acl_file"
chown -R mosquitto:mosquitto "$secrets"
chmod 0700 "$secrets" "$password_file" "$secrets/acl_file"

exec /docker-entrypoint.sh /usr/sbin/mosquitto -c /mosquitto/config/mosquitto.conf
