# Open questions

Places where the design notes contradict each other or leave a gap. Each entry
names the work package it blocks and a suggested default. Remove an entry once
it's answered, and record the answer in `decisions.md`.

The first seven were answered on 2026-12-21 (decision 18), and the eighth on
2026-12-21 too (decision 37).

## 9. Are imported series the live ones, or separate "legacy" series? (WP6, schema)

The store note's Migration section says to register the imported series with
`source = 'legacy'`, and that fields "each" become "its own `legacy` series".
But `series` is unique on `(device_id, sensor_id)`, and `source` belongs to a
series, not to a row. So the imported `pv_power_w` can't be both the live
`sigen_inverter`/`pv_power_w` series and a legacy series of its own. The same
section also says the cutover timestamp keeps old and new rows apart "because
the unique index won't catch overlapping rows as duplicates", which only
matters if they share a series.

- **A (suggested default): the same series.** Import into `sigen_inverter`'s
  series, so each sensor's history runs straight through the cutover and
  Grafana needs no changes. The `--before` boundary keeps the eras apart in
  time. `source = 'legacy'` is only set on a series the import creates. On the
  hub the import runs after V1, so every published field already exists as
  `live` and nothing ends up marked legacy: the rows before the cutover are
  the legacy ones. (In the dev database the import runs first, so there the
  series are created as `legacy`.)
- **B: separate series** under another device ID, such as
  `sigen_inverter_legacy`, all `source = 'legacy'`. The provenance is plain,
  but every query or panel spanning the cutover has to combine two device IDs.

`tools/history-import` does A, and does B with `--device-id
sigen_inverter_legacy`. Nothing else depends on the choice.
