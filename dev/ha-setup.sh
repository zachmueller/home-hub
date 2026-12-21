#!/bin/sh
# Sets up the dev Home Assistant without its UI: onboarding, a throwaway
# owner login, and the MQTT integration on the dev broker, over TLS with the
# `homeassistant` client certificate from `make dev-certs`. Run it after
# `make dev-up-ha`. It's safe to run again.
#
# The login's password and a refresh token are written to
# ../data/dev-ha/auth.json, outside the repo. Tools exchange the refresh
# token for an access token (they last 30 minutes) with:
#
#   dev/ha-setup.sh token
set -eu

cd "$(dirname "$0")/.."
set -a
. ./.env
set +a

base="http://127.0.0.1:$HA_PORT"
client_id="$base/"
auth_dir=../data/dev-ha
auth="$auth_dir/auth.json"

# post <path> <json> [token]
post() {
    curl -sf -X POST "$base$1" -H 'Content-Type: application/json' \
        ${3:+-H "Authorization: Bearer $3"} -d "$2"
}

token() {
    refresh=$(jq -r .refresh_token "$auth")
    curl -sf -X POST "$base/auth/token" \
        --data-urlencode grant_type=refresh_token \
        --data-urlencode "refresh_token=$refresh" \
        --data-urlencode "client_id=$client_id" | jq -r .access_token
}

if [ "${1:-}" = token ]; then
    token
    exit
fi

printf 'ha-setup: waiting for Home Assistant on %s' "$base" >&2
i=0
until curl -sf -o /dev/null "$base/api/onboarding"; do
    i=$((i + 1))
    [ $i -lt 120 ] || { echo " gave up" >&2; exit 1; }
    printf . >&2
    sleep 2
done
echo >&2

user_done=$(curl -sf "$base/api/onboarding" | jq -r '.[] | select(.step == "user") | .done')
if [ "$user_done" = false ]; then
    mkdir -p "$auth_dir"
    umask 077
    password=$(openssl rand -hex 16)
    code=$(post /api/onboarding/users "$(jq -nc --arg c "$client_id" --arg p "$password" \
        '{client_id: $c, name: "Dev", username: "dev", password: $p, language: "en"}')" | jq -r .auth_code)
    curl -sf -X POST "$base/auth/token" \
        --data-urlencode grant_type=authorization_code \
        --data-urlencode "code=$code" \
        --data-urlencode "client_id=$client_id" |
        jq --arg p "$password" '{username: "dev", password: $p, refresh_token}' > "$auth"
    echo "ha-setup: onboarded, login dev (password in $auth)" >&2
elif [ ! -f "$auth" ]; then
    echo "ha-setup: Home Assistant is onboarded, but $auth is missing." >&2
    echo "          Start it fresh: make dev-down && make dev-up-ha" >&2
    exit 1
fi

access=$(token)
[ -n "$access" ] && [ "$access" != null ] || {
    echo "ha-setup: the saved refresh token didn't work. Start it fresh: make dev-down && make dev-up-ha" >&2
    exit 1
}
# The remaining onboarding steps. Each fails harmlessly once it's done.
post /api/onboarding/core_config '{}' "$access" >/dev/null || true
post /api/onboarding/analytics '{}' "$access" >/dev/null || true
post /api/onboarding/integration "$(jq -nc --arg c "$client_id" '{client_id: $c, redirect_uri: $c}')" "$access" >/dev/null || true

# upload <file>: hands a file to Home Assistant for a config flow's file
# field, and prints the ID the flow takes instead of the file.
upload() {
    curl -sf -X POST "$base/api/file_upload" -H "Authorization: Bearer $access" \
        -F "file=@$1" | jq -r .file_id
}

entries=$(curl -sf "$base/api/config/config_entries/entry?domain=mqtt" -H "Authorization: Bearer $access" | jq length)
if [ "$entries" = 0 ]; then
    # The broker's certificate names `mosquitto`, the name it has on the
    # Compose network. There's no username or password: the certificate's
    # common name is the login.
    ca=$(upload dev/certs/ca.pem)
    cert=$(upload dev/certs/homeassistant.pem)
    key=$(upload dev/certs/homeassistant.key)
    flow=$(post /api/config/config_entries/flow '{"handler": "mqtt"}' "$access" | jq -r .flow_id)
    result=$(post "/api/config/config_entries/flow/$flow" "$(jq -nc --arg ca "$ca" --arg cert "$cert" --arg key "$key" \
        '{broker: "mosquitto", port: 8883,
          other_settings: {set_client_cert: true, client_cert: $cert, client_key: $key,
                           set_ca_cert: "custom", certificate: $ca, transport: "tcp"}}')" "$access" | jq -c '{type, errors}')
    [ "$(echo "$result" | jq -r .type)" = create_entry ] || { echo "ha-setup: adding MQTT gave $result" >&2; exit 1; }
    echo "ha-setup: added the MQTT integration, over TLS" >&2
fi
echo "ha-setup: ready on $base" >&2
