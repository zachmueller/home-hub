# The dev stack's router: the real image, with the dev config and the dev
# certificates (dev/make-certs.sh) copied in. Copied, not bind-mounted, for
# the same reason as the broker's config. Built from dev/. Build the base
# image first, with `make image`.
FROM home-hub/router

COPY router.toml /etc/router/router.toml
COPY --chown=router:router certs/ca.pem certs/router.pem certs/router.key /etc/router/tls/
ENV ROUTER_CONFIG=/etc/router/router.toml \
    MQTT_CA_FILE=/etc/router/tls/ca.pem \
    MQTT_CERT_FILE=/etc/router/tls/router.pem \
    MQTT_KEY_FILE=/etc/router/tls/router.key
