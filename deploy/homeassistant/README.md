# Home Assistant on the hub

`configuration.yaml` and `packages/` are mounted read-only into the
container. The data folder (`$HUB_DATA_DIR/homeassistant`) holds everything
Home Assistant writes itself.

## What the files here set up

- **Sensors:** `sensor.hub_disk_used` (how full the SSD is),
  `sensor.hub_memory_used`, and `sensor.hub_certificate_days_left` (days
  until the first of the hub's certificates in the data folder expires),
  each read with a small command.
- **Alerts**, as automations that call one script, `script.hub_alert`:
  - one of the hub's certificates expires within 60 days
  - the disk passes 80%
  - `db_open_chunk_bytes` passes 250MB (plan a shorter chunk interval), and
    384MB (shorten it now)
  - `buffer_rows_dropped` is above 0
  - no `pv_power_w` for 2 minutes while the inverter's ESP32 is online
  - the inverter's ESP32 lost any seconds of Modbus data in a minute
    (`modbus_dead_ticks` above 0)
  - the inverter's ESP32 found it at a new Modbus address
    (`modbus_rediscoveries` above 0)
- **Recorder:** 10 days of history.

Devices need nothing here. The router publishes an MQTT Discovery config for
every allowlisted sensor, and gives each a fixed entity ID:
`<component>.<device_id>_<sensor_id>`, for example
`sensor.sigen_inverter_pv_power_w` and `sensor.hub_db_open_chunk_bytes`.

## What has to be done in the UI, once

Home Assistant no longer reads these from YAML.

1. **The MQTT broker.** Settings → Devices & services → Add integration →
   MQTT. Broker: the Pi's LAN address (the broker's certificate names it).
   Port: `MQTT_PORT` (8883). Leave the username and password empty. Under
   the advanced options: "Use a client certificate" on, with
   `homeassistant.pem` and `homeassistant.key` from `make-certs hub`'s
   `tls/`; "Broker certificate validation" set to Custom, with `tls/ca.pem`;
   transport TCP. The certificate is the login. Leave Discovery on, with the
   default prefix `homeassistant`. Home Assistant keeps its own copies, so
   delete the Mac's `tls/` afterwards. (The dev stack's `dev/ha-setup.sh`
   does the same through Home Assistant's API, and was checked against
   2026.12.3.)
2. **The web UI's listening address** (optional). With host networking,
   Home Assistant listens on port 8123 on every interface the Pi has, behind
   its own login. To limit it to the LAN address: Settings → System →
   Network, set the server host, and confirm the change when asked. Home
   Assistant reverts it after 5 minutes if it isn't confirmed, so a wrong
   address can't lock you out. A `http:` block in `configuration.yaml` no
   longer does this: it's imported once as an unconfirmed change, then
   ignored.
3. **Phone notifications** (optional). Alerts show in Home Assistant's own
   notifications as they are. To get them on a phone too, install the
   companion app, then add a `notify.mobile_app_<your phone>` action to
   `script.hub_alert` in `packages/hub_monitoring.yaml`.

## Why not System Monitor

The design note names the System Monitor integration for disk and memory. It
can only be set up in the UI now, its disk entities start disabled, and their
entity IDs depend on what the UI generates, so an alert written in YAML
couldn't name them reliably. The two `command_line` sensors read the same
figures and are fully described by the files here. Add System Monitor in the
UI as well if you want its other sensors.
