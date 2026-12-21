# The dev stack's router: the real image, with the dev config copied in.
# Copied, not bind-mounted, for the same reason as the broker's config.
# Build the base image first, with `make image`.
FROM home-hub/router

COPY router.toml /etc/router/router.toml
ENV ROUTER_CONFIG=/etc/router/router.toml
