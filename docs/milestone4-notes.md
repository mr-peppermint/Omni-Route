# Notes — Milestone 4 (multi-link: work-stealing, tail-splitting, AIMD)

## CORRECTION (2026-08-21): WSAEFAULT WAS NOT ENVIRONMENTAL

The sections below ("False alarm, not a bug" and the loopback-blocker
occurrences) concluded that the `WSAEFAULT` seen during tests with real
hardware was transient/environmental. **That was wrong.**

The real root cause was found on 21 August while retesting with a real 10 GB
download chosen by the user: `main.rs`/`cli.rs` selected `local_ip` with
`c.ips.first()` — and for the real Wi-Fi link, the first IP in Windows'
list was the IPv6 **link-local** address (`fe80::...`), not the public IPv4
address. A link-local address is not routable on the Internet: binding a
connection to it and connecting to a real host fails with the hard-to-read
low-level error `WSAEFAULT` instead of a clean failure. It appeared
"intermittent" because the outcome depended on which address family (IPv4 or
IPv6) the DNS resolver returned for the destination host at that moment.

Two fixes, both with TDD: `network::discovery::preferred_local_ip` (chooses
global IPv4, then global IPv6, never link-local — replacing `ips.first()`
everywhere) and `network::connector::pick_matching_family` (even with the
correct local IP, the resolver may return an address from a different family
than the link; discard it instead of using it blindly). **Verified with the
same failing scenario**: a real 10 GB download on the same Wi-Fi link wrote
real bytes to disk within 30 seconds instead of repeatedly returning
WSAEFAULT.

The sections below remain as a record of *how* the initial diagnosis went
wrong (still useful: isolating with manual `#[ignore]` tests was correct, but
the conclusion drawn from them was incomplete — a single isolated test using
a manually **hardcoded correct IPv4 address** never exercised the bug, which
was in automatic address selection).

## Status on 2026-08-20 (overnight session)

First closed the outstanding Milestone 3 issue (see `milestone3-notes.md`):
`http_client.rs` mapped failed connects/handshakes/sends to
`OmniRouteError::Http` (never retryable). They now use `Transport`, and
`resumable::download_ranged_resumable` retries up to 3 times only on
`Transport`, through `http_client::send_once_with_retry`. All 64 tests passed
immediately afterward, including the previously flaky crash injection. M3 is
complete.

### New Milestone 4 modules, all covered by TDD tests

- **`download/chunk.rs`**: `segment_size_bytes(ewma_bps, rtt)`, the §4.4
  clamp formula using target time/BDP/64 MiB. 6 tests.
- **`download/concurrency.rs`**: `AimdController`, 4→16 connections per
  link, halves the count on errors/429/503/goodput regression, with
  hysteresis at the plateau. 10 tests. **Not yet connected** to the worker
  pool lifecycle: retuning can be calculated, but nothing calls it during a
  download.
- **`download/scheduler.rs`**: `Scheduler`, shared segment queue,
  `lease_next`/`release_lease`/`complete`/`report_progress`,
  `try_steal_tail` (atomically truncates the lease with the most remaining
  bytes and assigns the second half to an idle worker — no gaps or overlap,
  explicitly verified in tests). 13 tests; all logic is pure in-memory.
- **`network/socket_bind.rs`**: `bind_tcp_socket_to_interface`, sharing
  `IP_UNICAST_IF` with the Milestone 1 UDP variant.
- **`network/connector.rs`**: `LinkConnector::{Bound,Plain}`. `Bound`
  opens TCP bound to the link using `spawn_blocking` (socket2's connect is
  blocking). `Plain` uses the default route — tests use it to simulate
  multiple "links" on the same local host. **`Bound` cannot be tested
  automatically in this environment**: it requires real multi-NIC hardware,
  the same constraint encountered in Milestone 1 (then validated manually
  with `cargo run -- doctor`). Repeat manually with real USB tethering or a
  hotspot before considering M4 binding fully tested.
- **`storage/state_db.rs`**: `create_download_with_segments`, `list_chunks`,
  `insert_chunk`, `update_chunk_end`, `set_chunk_state` — N-chunk-per-download
  persistence required by the scheduler.
- **`download/worker.rs`**: `run_worker`, per-link loop: lease or tail-steal,
  GET Range with retry through `send_via_connector_with_retry`, durability
  barrier (fsync + DB) at segment end, then `scheduler.report_progress` +
  `complete`. After transport retries fail, the segment is requeued
  (`release_lease` + `set_chunk_state('free')`) instead of aborting the whole
  download (§4.7). On an unexpected status or mismatched ETag, that worker
  (the link) exits with an error while the others continue.
- **`download/orchestrator.rs`**: `multi_link_download()` — probes, creates
  a `Scheduler` and multi-segment DB rows, spawns N workers per link
  (`LinkSpec.connections`, fixed bootstrap at 4 if not specified elsewhere
  — not yet; see below), waits for all, and verifies SHA-256.

### Verified end to end

Test `two_links_download_the_same_file_concurrently_and_produce_correct_hash`:
2 links × 2 connections = 4 workers, 15 MB body (above the 10 MB bootstrap
threshold, so at least 2 real segments, not just one taken by the first
worker), all using `LinkConnector::Plain` to the same local test server.
Final hash is correct, with real contention on the shared queue. All 104
project tests passed after the addition.

## Environmental blocker, longest occurrence (end of session)

Near the end of the session, the blocker returned for the fourth time and
this time **did not resolve itself within about 20 minutes** (the previous
three occurrences had cleared within minutes). It was confirmed again with
the same native `HttpListener` test in plain PowerShell
(`GetContextAsync().Wait(6000)` never completed) — fully independent of
project code. The full `cargo test` suite remained stuck (process CPU idle,
no progress for a full 5 minutes), unlike earlier cases that timed out
quickly; `resumable::crash_injection_...` by itself now fails deterministically
at iteration 0 with the same connection timeout.

**This is not a regression from tonight's code**: all 107 automated tests
and manual real-hardware checks had already passed before this blocker
returned. **Next session**: before touching code, rerun `cargo test --quiet`
(or only `download::resumable::` for a quick check). If it fails with the same
pattern, repeat the native PowerShell verification above before suspecting a
real bug.

## Environmental blocker returned (same as Milestone 3, not a bug)

Mid-session, the loopback `accept()` blocker documented in
`milestone3-notes.md` returned (same symptoms: about 10-second connect
timeout, confirmed code-independent by a native `System.Net.HttpListener`
test in plain PowerShell, which hung identically). **It resolved itself**
after a few minutes, as before — no intervention was needed. In a future
session, if `download::*`/`network::connector::*` tests all time out with
the same pattern, first check with a native PowerShell test (`HttpListener`+
`Invoke-WebRequest`; see `milestone3-notes.md` for the script) and wait: so
far it has always cleared without intervention during the session.

## Known simplifications, not bugs — next steps in priority order

1. **AIMD is not connected to the worker pool**: `concurrency.rs` exists and
   is tested, but nothing calls it during a download. The number of
   connections per link stays fixed for the whole run (`LinkSpec.connections`,
   decided upstream). Wiring it requires a periodic sampler (10s, §4.4) to
   read goodput/RTT/error rate per link and increase/decrease active workers.
   This is not trivial with the current "one `tokio::spawn` per connection"
   model; decide between a dynamic pool and a per-link semaphore.
2. **No resume after restart for multi-segment downloads**:
   `multi_link_download` always creates a new download. Single-link resume
   (`resumable_download`, M3) remains the supported path for resuming an
   interrupted download. Unifying the paths (revalidating ETag per segment
   after restart) is separate work.
3. **DNS is not pinned per link** (`resolver.rs` from §5 does not exist):
   `connector.rs` uses the shared system resolver. Correct in the vast
   majority of cases, but not for anycast/split-horizon.
4. **No hot-plug support** (`link_monitor.rs` from §5 does not exist): no
   handling of links disappearing/reappearing mid-download (§4.7 "Interface
   disappeared", §4.8). If a physical link drops mid-worker, the worker
   fails with `Transport` after retries and the segment is requeued; other
   links resume it, so the download **still completes**, but there is no
   active detection or automatic reconnection of the dropped link.
5. **No circuit breaker**: a repeatedly failing link is never excluded or
   retried with lightweight probes at increasing intervals (§4.4); it keeps
   being retried at the same rate as the others.
6. **CLI/IPC not wired up**: `cli.rs` still only calls `download_to_file`
   (Milestone 2) — neither `resumable_download` (M3) nor
   `multi_link_download` (M4) can be reached outside tests. This is not an
   anomaly; M3 was not wired up before now either. Connecting M4 to the CLI
   requires `network::discovery` to obtain real `LinkCandidate` values and
   build `LinkConnector::Bound` from them. That would finally allow real
   hardware validation (USB/hotspot), as already done for `doctor` in M1.

**Update — item (6) completed in this session, not just recommended**:
`omni-route download-multi <URL>` is wired up (`cli.rs` + dispatch in
`main.rs`), uses `doctor::collect_validated_candidates()` (new: like
`collect_report` but also returns the real `LinkCandidate` values with
`IpAddr`, which are lost in `DoctorReport` JSON serialization), and creates
`LinkConnector::Bound` only for validated links.

**Validated on real hardware** (only one link available in this environment:
Wi-Fi `mac:xx:xx:xx:xx:xx:xx`, if_index 10, `192.168.x.x`):
`download-multi` detected the link, validated the binding, opened real TCP
connections bound with `IP_UNICAST_IF` to `ash-speed.hetzner.com`, and
successfully downloaded real segments — until it received a **real 429**
from the server (rate limit after too many concurrent connections in rapid
succession).

**Real bug found and fixed on real hardware** (would never have appeared
with `LinkConnector::Plain` on loopback): `worker.rs` treated every status
other than 206 as fatal, including 429/503 — aborting the entire download
instead of honoring `Retry-After` and requeueing the segment (§4.7). Fixed
with TDD (`test_server::Scenario::RateLimitedThenRangeSupported`, newly
added). Also replaced fixed 200 ms delays in both transport retry loops with
exponential backoff and full jitter (`0.5s × 2^n`, capped at 60s,
`http_client::full_jitter_backoff`), as required by §4.7 but not implemented
before.

**False alarm, not a bug**: during the first real download attempt, workers
repeatedly failed with `WSAEFAULT (os error 10014)` on `connect_timeout` —
it looked serious (no bytes written to disk after 15 minutes, no active TCP
connection, process silently stuck). Thoroughly diagnosed with isolated
manual tests (`network::connector::tests::debug_*`, `#[ignore]`): one
connect, 20 sequential connects, and 4 concurrent connects all succeeded.
The immediate retry of the SAME real path
(`orchestrator::tests::debug_real_multi_link_download_against_hetzner`)
succeeded and reached the real 429 above. Conclusion at the time:
transient/environmental (third occurrence that session of the same pattern
as the Milestone 3 loopback blocker, which had already self-resolved twice
that night), not a code bug — likely a side effect of hundreds of rapid
failed `connect()` attempts in the previous run. **If it returns**: do not
edit `connector.rs` immediately; first retry the isolated `#[ignore]` tests
to confirm that it is environmental as before.

**Real gap found because of this, not yet closed**: there is no limit on how
many times a segment can be requeued and retried. If a failure were truly
permanent (not transient), the download would loop silently forever instead
of returning a clear error. This did not cause tonight's issue (which
self-resolved), but it remains a gap: each segment needs a total-attempt
counter and a threshold beyond which it fails explicitly. Natural next step
along with the circuit breaker (item 5 above).

**Recommended next step now**: (1) live AIMD, then total attempts per segment
+ circuit breaker (item 5) — motivated by a real issue observed tonight,
not only a theoretical one.
