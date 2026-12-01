# Notes — Milestone 6 (graphical interface)

## Status on 2026-08-21

Complete GUI implemented: always-on monitor (§6.1), hand-built SVG radial
gauge with logarithmic scale and hysteresis (§6.3), link list (§6.4), uPlot
stacked-area chart (§6.5), download panel/URL bar (§6.2), Settings with real
connection management (§6.6), first-detection confirmation gate (§7), and
light/dark/system themes.

Clean Vite build (0 errors). **Visual verification in a browser was not
completed this session**: the environmental loopback blocker (already
documented three times in M3/M4/M5) returned for the seventh time and did
not resolve itself for over an hour. It prevented both `cargo test` on the
`download::test_server` modules and the Vite dev server (`curl localhost:5183`
hangs just like `HttpListener` in the native PowerShell test used to diagnose
the earlier occurrences). **First task next session**: check whether the
blocker has cleared, then open the app (`npm run tauri dev` or
`cargo tauri dev`) and visually inspect the gauge, chart, and panels — they
have never been seen on screen.

## Known gaps, documented rather than left undiscovered

1. **`rttMs` is always `null`**: the monitor (`metrics/monitor.rs`) never
   measures RTT. This would require a lightweight periodic probe per link
   (ping or a small HTTP request), which has not been written. The UI already
   handles it as optional (it hides the row when the value is `null`).
2. **`connections`/`errors` are always 0** in `LinkStats`: the monitor does
   not read these values from active workers (which could provide them via
   the scheduler/circuit breaker). A monitor↔worker channel has not been
   built. `LinkCard.svelte` displays these fields, but they remain zero during
   a real download.
3. **`etaSec` is always `null`**: `metrics/monitor.rs::download_stats`
   does not calculate it. This requires the aggregate speed of the download
   alone, not the link's total traffic, which can include unrelated app
   traffic. `DownloadPanel.svelte` estimates it on the frontend from
   `totalMbps`; this is inaccurate if the same link carries non-download
   traffic.
4. **`recentEvents` is always empty**: no structured application log exists
   yet (§6.5, "strip with the latest relevant events").
5. **Link state is limited to online/offline/disabled**: the monitor never
   emits `probing` or `degraded` (§6.4). Real validation (checking "whether
   it can be used separately") remains a separate `doctor` action rather
   than running in the 4 Hz loop. As explained at the top of `monitor.rs`,
   running it every 250 ms would block the UI for seconds.
6. **New-link confirmation gate (§7), simplified**: the spec distinguishes
   "not decided yet" from "explicitly do not use" (the latter should not
   ask again). Both use `enabled=false` here. Choosing "Do not use" in the
   UI only adds the key to a non-persistent local list, so it may be shown
   again after an app restart. Persisting the distinction requires another
   field in the `link_identity` schema (not present in the original spec).
7. **Settings → Download/Behavior**: shown in the spec mockup but not
   implemented in `Settings.svelte` (only Connections and Appearance are
   real). The UI does not write `config.toml`. The destination folder is
   fixed to the system `download_dir()`, max connections are fixed at 4,
   and there is no speed limit.
8. **`SpeedTest.svelte` reuses `doctor`**: there is no dedicated pure
   throughput benchmark (`metrics/benchmark.rs` from the spec file tree is
   unwritten). It shows the binding validation result, which includes a real
   test transfer per link (§4.3), but it does not isolate "how fast is this
   link?" as a measurement.
9. **System notification on download completion and tray speed tooltip**
   (§6.8): not implemented — planned for Milestone 8.

## What is real rather than a mock

- The monitor really calls `list_adapters()` + `get_if_counters()` every
  250 ms and calculates Mbps/EWMA/peak/gainFactor/scaleMax (with hysteresis)
  from real system counters.
- `start_download`/`pause`/`resume`/`cancel` drive the real M4/M5
  orchestrator (real workers, scheduler, and circuit breaker).
- Rename/colour/enable/disable/forget really write to the persistent
  `LinkRegistry` (`app_data_dir/registry.db`).
- Light/dark/system themes are real and persisted (`localStorage`).
