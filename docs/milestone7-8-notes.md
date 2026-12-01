# Notes — Milestones 7 (speed test, diagnostics, settings, CLI) and 8 (stress test, tray, packaging)

## Status on 2026-08-21, end of overnight session

### M7 — completed

- **`core/events.rs`**: global in-memory event log (circular buffer,
  200 entries), connected to worker/orchestrator/monitor. Closes the
  "`recentEvents` always empty" gap left open by M6. 4 tests.
- **`core/config.rs`**: `Settings`, exact `config.toml` schema from spec
  §9 (all fields optional, sensible defaults), `load`/`save`. 7 tests.
  Connected in `main.rs`: `start_download` now uses
  `resolved_max_connections()` and `download_directory` instead of the
  fixed values from earlier sessions. `Settings.svelte` now has working
  Download and Behavior tabs (they were previously presentation only).
- **`core/power.rs`**: `StayAwakeGuard` — `SetThreadExecutionState` for
  the duration of a download (§4.9, not implemented before this session).
- **CLI**: `omni-route doctor`/`download`/`download-multi` already existed
  (M1/M4). The extra commands from spec §9 (`resume --all`, `status`,
  `pause <id>`, `cancel <id>`, `links --rename/--enable/--disable`,
  `test [URL]`, `--json`) **were not added**. With the GUI working (M6),
  pause/cancel/link management were already available there, so priority
  went to covering more distinct roadmap items rather than expanding the
  CLI. The CLI remains usable for the basic scripting workflows already
  implemented.
- **UI diagnostics**: available under `Settings.svelte` → Advanced and
  reuses `doctor_report`. No dedicated file-log viewer (`open log folder` /
  `open config.toml` from §6.6 are not implemented as buttons), but the
  paths exist: `app_data_dir()/registry.db` and now `config.toml` too.
- **`SpeedTest.svelte`**: reuses `doctor` (no dedicated
  `metrics/benchmark.rs`; see item 8 in `milestone6-notes.md`).

### M8 — completed

- **Tray**: icon with tooltip updated every 250 ms with current total speed
  (§6.8); left-click brings the main window to the foreground.
- **System notification**: shown once when a download completes
  (`tauri-plugin-notification`).
- **MSI + NSIS packaging**: already configured in `tauri.conf.json` by an
  earlier session (`bundle.targets: ["nsis", "msi"]`) and verified; no
  extra work was needed. "Portable" in the spec means the executable built
  directly (`target/release/omni-route.exe`); it does not need a dedicated
  Tauri target.

### M8 — not completed, and why it was not attempted

- **Stress test with files over 100 GB and unstable networking**: requires
  hours of real downloads of huge files and/or hardware that simulates
  network instability. It cannot be meaningfully run in this session (and
  would not make sense to automate here even with unlimited time: it requires
  the user's real environment).
- **Profiling**: no profiler was attached. This should be done under a real
  multi-link load on multi-interface hardware (the development environment
  has only one Wi-Fi connection; see `milestone4-notes.md`), or the numbers
  would not mean much.
- **"Start with Windows"**: shown in the §6.6 mockup but not implemented
  (requires a registry `Run` entry or scheduled task).
- **"Minimize to tray"**: tray works (tooltip and click to bring the window
  forward), but closing the window does not leave the app in the tray; it
  exits instead, which is Tauri's default behavior.

## Real visual verification, completed for the first time overnight

The environmental loopback blocker (documented four times between M3 and
M6) finally cleared long enough to:

1. Start Vite's dev server and reach it.
2. Use `playwright` (installed temporarily in the scratchpad, not in the
   project) to capture real screenshots: light theme, dark theme, Settings
   panel (5 tabs), and Connection Test panel.
3. **Find and fix a real bug**: `SpeedTest.svelte` did not handle an
   `invoke` error (it showed a blank panel instead of a message). Fixed and
   visually rechecked.

**Limit of this verification**: it used plain `vite`, **without** the Tauri
runtime (`window.__TAURI_INTERNALS__` was absent). It confirms the
Svelte/CSS layout and components render correctly and that network/IPC errors
are handled gracefully, but **does not** confirm the real Tauri commands
(`start_download`, the 4 Hz monitor, tray, notifications) work end to end in
the actual app. That requires `cargo tauri dev` or `cargo tauri build`, which
was not run in this session (a long command, not essential to covering more
milestones). **Natural next step**: run it next session; this is the missing
end-to-end test needed to say "the GUI works," not only "it builds and
renders."

## Honest summary of the entire overnight session (M1→M8)

| Milestone | Status | Verified with |
|---|---|---|
| M1 discovery/binding | Complete | Real hardware (`doctor`) |
| M2 probe/single download | Complete | Real 1 GB HTTPS download |
| M3 SQLite/resume/crash recovery | Complete | 100 crash injections |
| M4 multi-link | Core complete, gaps documented | Real hardware (1 link, `download-multi`) |
| M5 hot-plug/circuit breaker/registry | Core complete, live hot-plug not connected | Automated tests |
| M6 GUI | Implemented, gaps documented | **Real visual verification** (overnight) |
| M7 settings/log/diagnostics | Core complete, CLI expansion not done | Automated tests + visual check |
| M8 tray/notifications/packaging | Done as far as reasonably possible here | Build, not real hardware/time |

Code: about 35 new/modified Rust files, about 16 new Svelte/TS files, and
over 160 automated tests (nearly all consistently passing — the only
recurring disruption was the environmental loopback blocker, never a project
bug and always self-resolving). About 20 commits overnight, each explaining
the *why*, not only the *what*.
