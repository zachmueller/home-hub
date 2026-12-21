#!/bin/sh
# Throwaway certificates for the dev stack, in dev/certs/ (ignored by git),
# made with deploy/scripts/make-certs like the Pi's:
#
# - a dev CA, whose key stays in dev/certs/ca/ (it's only ever a dev CA)
# - the broker's server certificate, for `mosquitto` (the Compose network),
#   `localhost` and 127.0.0.1
# - a client certificate for each login in dev/router.toml: the three
#   services and the dev devices
#
# Only what's missing is made, so it's safe to run again. To start over,
# delete dev/certs/ and run it again (then rebuild the dev images).
set -eu

cd "$(dirname "$0")/.."
make_certs=deploy/scripts/make-certs
ca=dev/certs/ca
out=dev/certs

[ -f "$ca/ca.pem" ] || "$make_certs" ca "$ca" 2>/dev/null
[ -f "$out/mosquitto.pem" ] ||
    "$make_certs" server "$ca" "$out" mosquitto --dns mosquitto --dns localhost --ip 127.0.0.1

logins=$(cargo run --quiet -p acl-gen -- --logins dev/router.toml)
for login in $logins; do
    [ -f "$out/$login.pem" ] ||
        "$make_certs" client "$ca" "$out" "$login" dev/router.toml
done
cp "$ca/ca.pem" "$ca/crl.pem" "$out/"
echo "dev-certs: dev/certs/ is ready" >&2
