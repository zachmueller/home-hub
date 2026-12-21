# The dev broker: stock Mosquitto with the dev config copied in.
#
# The config is copied, not bind-mounted, so the stack also works where the
# Docker VM can't see the repo's folder (Colima and remote Docker hosts only
# share some host paths).
FROM eclipse-mosquitto:2.0.23

COPY entrypoint.sh /dev-entrypoint.sh
COPY mosquitto.conf /mosquitto/config/mosquitto.conf
COPY acl_file /mosquitto/config/acl_file

ENTRYPOINT ["/bin/sh", "/dev-entrypoint.sh"]
