# The dev broker: stock Mosquitto with the dev config and the dev
# certificates (dev/make-certs.sh) copied in. Built from dev/, so it can
# reach certs/.
#
# The config is copied, not bind-mounted, so the stack also works where the
# Docker VM can't see the repo's folder (Colima and remote Docker hosts only
# share some host paths).
FROM eclipse-mosquitto:2.0.23

COPY mosquitto/entrypoint.sh /dev-entrypoint.sh
COPY mosquitto/mosquitto.conf /mosquitto/config/mosquitto.conf
COPY mosquitto/acl_file /mosquitto/config/acl_file
# The broker's own certificate, the CA and its CRL, and the admin login's
# certificate for the health check.
COPY certs/ca.pem certs/crl.pem certs/mosquitto.pem certs/mosquitto.key certs/admin.pem certs/admin.key /mosquitto/certs/

ENTRYPOINT ["/bin/sh", "/dev-entrypoint.sh"]
