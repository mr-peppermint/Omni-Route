# Notes — Milestone 3 (SQLite, resume, crash recovery)

## Implementation status

Complete: `storage/state_db.rs` (`download` + `chunk` schema, WAL,
`synchronous=FULL`), `download/resumable.rs` (byte-accurate resume with
`If-Range`, durability barrier using `sync_data()` **before** the SQLite
commit, SHA-256 recalculated from disk at the end of the transfer — never
kept in memory during a download, so it remains correct if the process exits
mid-transfer).

Tests written (TDD): `fresh_download_completes_and_matches_hash`,
`resume_continues_from_existing_watermark_without_redownloading_start`,
`crash_injection_100_times_never_corrupts_final_file` (100 iterations;
interrupts the download future at varying times with
`tokio::time::timeout`, verifies that bytes marked durable by the DB always
match the source and that the final resumed file is bit-identical — the
Milestone 3 exit criterion).

These tests **passed** in isolation during development (see below for the
blocker that appeared afterward).

## Environment issue discovered: loopback `accept()` is blocked

At one point in this session, **all** tests that start a local HTTP server on
`127.0.0.1` (the pattern required by §10 of the spec: "local hyper test
server") began failing with connection timeouts (`WSAETIMEDOUT`, about 21s,
the usual Windows SYN retry pattern without a response).

Diagnosis performed (read-only; no system changes):

1. Ruled out resource contention (100 parallel iterations): a single test
   fails deterministically as well.
2. Ruled out our code: the server correctly logs `listening on
   127.0.0.1:PORT` and waits in `accept().await`; the client uses the correct
   host and port, but times out without the server ever seeing an accepted
   connection. SYN packets never reach their destination.
3. Ruled out Windows Defender: Real-Time Protection and Network Inspection
   are enabled and healthy, but the operational log
   (`Microsoft-Windows-Windows Defender/Operational`) contains no blocking
   event from the last 30 minutes.
4. Ruled out TCP port/connection exhaustion: `Get-NetTCPConnection` shows
   only 67 total connections, with 64,511 dynamic ports available.
5. Ruled out the Claude Code Bash tool sandbox: retrying with
   `dangerouslyDisableSandbox: true` produces the same failure.
6. **Confirmed with a fully native Windows test without any Rust binary**:
   `System.Net.HttpListener` on `127.0.0.1`, queried by `Invoke-WebRequest`
   in the same PowerShell process, fails identically (`HttpClient.Timeout...`
   elapsing), both with `127.0.0.1` and `localhost`. Reproduced twice.

**Conclusion**: TCP loopback (on the `accept` side) appears blocked below
any code in this project — likely by a VM/hypervisor network policy or an EDR
not visible in standard Defender logs. **This is not an Omni-Route bug.**

The 50 tests that do not start a local server (storage, checksum, state_db,
network/Milestone 1, core) remain green: `cargo test --quiet` isolates exactly
the 12 tests based on `download::test_server` as affected.

## How to verify M3 when loopback is available again

```text
cargo test --quiet download::resumable::
```

These tests passed (including the 100 crash-injection iterations) before the
blocker appeared. The code has not changed since then, except for a 10-second
TCP connection timeout added to `download/http_client.rs` as an independent
best practice.

## Alternative verification already completed (real network, not loopback)

The single-link downloader (Milestone 2, same `http_client.rs`) was verified
with a real 1 GB HTTPS download from `ash-speed.hetzner.com` using
`omni-route download`: completed in 17m21s, with the correct SHA-256
`9fd9dd5f52df2974eb7273c14fc2aa6bce71f3b4dc1f704e6875a87ae27e90a0`.
**Outbound** connections to real hosts are unaffected by the blocker; only
loopback `accept()` is affected.
