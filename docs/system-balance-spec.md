# Omni-Route 1.0 — System Balancing Specification

Date: August 22, 2026  
Status: Implemented and verified

## 1. User experience

The main screen presents one primary choice: **System balancing**. After installation, the service is ready, but the tunnel is enabled only when the user turns on the switch. This choice persists.

When enabled:

- All Windows IPv4 TCP and UDP traffic passes through the Omni-Route virtual adapter.
- Each new flow is assigned automatically to an enabled, healthy link.
- Added or removed connections are detected within two seconds.
- Existing flows stay on their assigned link as long as possible. If the link disappears, the flow closes cleanly and the originating application can reconnect through another link.
- The UI shows service status, current and average combined traffic, traffic per link, active flows, and the latest error.
- The built-in URL downloader remains available as an accelerator for individual files that support splitting.

## 2. Network model

### 2.1 Virtual adapter

- Name: `Omni-Route`.
- Local IPv4: `10.77.0.1/30`.
- MTU: 1500.
- Captured routes: `0.0.0.0/1` and `128.0.0.0/1` with low metrics. The two /1 routes take precedence over the physical default route without deleting it.
- Version 1.0 does not capture IPv6. Windows keeps native IPv6 on physical links, as stated in the UI. This avoids silent loss until IPv6 routing and rollback have been validated end to end.

### 2.2 Physical egress

Each outbound TCP/UDP socket is:

1. Created using the same address family as the remote address.
2. Configured with `IP_UNICAST_IF` or `IPV6_UNICAST_IF`.
3. Bound to the local address of the selected adapter.
4. Connected directly to the original destination.

Explicit binding prevents the tunnel's /1 routes from capturing the service's own egress and creating a loop.

### 2.3 TCP

The user-mode stack accepts the connection from Windows, selects a link once, and opens the remote socket. After connecting, it performs a bidirectional copy with backpressure. Connect timeout: 10 seconds. No migration during a flow. If the user disables the link, assigned flows are closed and the application can reconnect through another path.

### 2.4 UDP

Each source/destination pair creates a UDP session bound to the selected link. Datagrams and responses preserve their boundaries. Idle timeout: 60 seconds. DNS and QUIC are treated as ordinary UDP. Existing QUIC sessions are not promised to migrate.

## 3. Scheduler

The scheduler uses weighted least-connections:

`score = (active_flows + 1) / effective_weight`

`effective_weight` combines:

- User preference: disabled links are excluded.
- Physical state: offline links are excluded.
- Cost: metered links are excluded unless there are no alternatives or the user explicitly agrees.
- Recent health: an exponential penalty follows connection errors.
- Observed capacity: EWMA of forwarded bytes, bounded to avoid oscillation.
- Reintegration: initial weight of 0.25 after hot-plug, followed by gradual growth.

Ties are resolved round-robin. The active-flow counter is decremented by an RAII guard, including on errors or cancellation.

## 4. Security and control

- The service runs as `LocalSystem` because Wintun and route management require privileges.
- The UI cannot run arbitrary shell commands through the service.
- Control uses a line-delimited JSON protocol on `127.0.0.1`, authenticated with a random 256-bit token created during installation or first launch and stored in `%ProgramData%\\Omni-Route\\control.token`.
- Allowed commands: status, enable/disable system mode, refresh, enable/disable link, and set metered.
- Maximum payload: 64 KiB; strict parsing; 3-second timeout; URLs and process commands are not accepted.
- Logs contain no tokens, traffic contents, or full URLs.

## 5. State and rollback

Files:

- `service-config.json`: persistent preferences and versioned schema.
- `service-state.json`: runtime snapshot replaced atomically.
- `control.token`: local secret.

At startup, the service removes any leftover Omni-Route routes and recreates the desired state. On stop, it disables routes before closing the adapter. Routes are not persistent (`route -p` is prohibited), so a crash or reboot cannot permanently leave the PC without network access.

## 6. Installation

Per-machine NSIS installer:

1. Requests elevation once.
2. Installs the executable and `wintun.dll` under Program Files.
3. Registers `OmniRouteService` for automatic startup.
4. Starts the service.
5. During an upgrade, stops the service before replacing files and restarts it afterward.
6. During uninstall, stops and removes the service, leftover routes, and adapter.

The MSI package is not the primary deliverable because the service hooks are defined for NSIS.

## 7. UI IPC contract

New Tauri commands:

- `get_system_balance_status() -> SystemBalanceStatus`
- `set_system_balance_enabled(enabled) -> SystemBalanceStatus`
- `refresh_system_links() -> SystemBalanceStatus`
- `set_system_link_enabled(key, enabled) -> SystemBalanceStatus`
- `set_system_link_metered(key, metered) -> SystemBalanceStatus`

The UI polls service status every second. The Tauri download monitor continues to use the `stats` event at 4 Hz. An unreachable service is shown as a recoverable error, never as an active tunnel.

## 8. Observability

Per service and per link:

- Bytes in/out.
- Current Mbps over a 1-second window.
- Average Mbps using a 10-second EWMA.
- Active TCP/UDP flows.
- Connection errors.
- Online/degraded/offline/disabled status.
- Last update timestamp.
- Most recent operational error, redacted.

## 9. Product limitations

- Balancing is per flow; it does not bond a single encrypted session.
- Public IP addresses can differ between flows if links use different carriers.
- IPv6 is not captured in version 1.0.
- Applications that bind their own interface or use their own drivers may bypass the tunnel.
- The Omni-Route downloader can accelerate a single file when the server supports Range requests.

## 10. Acceptance tests

- Scheduler: disabled/offline exclusion, metered fallback, fairness, penalties, and reintegration.
- Config: safe defaults, schema migration, atomic writes, and corrupt input.
- Routes: exact commands, idempotence, cleanup before startup and on stop.
- Local TCP: bidirectional proxy behavior, closure, and counters.
- Local UDP: IP families, forwarding, timeout, and counters.
- Control: invalid token, oversized payload, unknown command, status, and toggle.
- UI: TypeScript/Svelte build without errors; service unavailable/idle/active/error states.
- Regression: existing Rust suite and frontend build.
- Packaging: release build, `wintun.dll` present, NSIS hooks registered, installer generated, and SHA-256 hash.

## 11. Version 1.0.0 release outcome

- 193 automated tests passed in the main suite; 4 network diagnostic tests were ignored, with no failures.
- Crash-injection ×100 ran separately and passed: 194 passing tests in total.
- Svelte/TypeScript build and Rust lint passed.
- Installer, upgrade, automatic service, Wintun, real HTTPS traffic, simultaneous Ethernet + Wi-Fi use, link shutdown, immediate reset, and route rollback were verified on Windows.
