# Home Assistant for the dev stack, with the Pi's configuration and the
# hub's alerts (deploy/homeassistant) copied in, so the end-to-end bench
# test checks the real automations.
#
# Built from the repo root: see dev/compose.yaml. There's no volume, so each
# new container starts unonboarded, and dev/ha-setup.sh sets it up again.
FROM ghcr.io/home-assistant/home-assistant:2026.12.3
COPY deploy/homeassistant/configuration.yaml /config/configuration.yaml
COPY deploy/homeassistant/packages/ /config/packages/
# The files the UI writes to, which the configuration includes.
RUN touch /config/automations.yaml /config/scripts.yaml /config/scenes.yaml
