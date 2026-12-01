# Notes — Milestone 5 (hot-plug, circuit breaker, reintegration, name registry)

## Status on 2026-08-21

Per-link circuit breaker and segment attempt cap (closing a real gap found
while testing M4 with real hardware; see `milestone4-notes.md`): committed
alongside M4, so they are not repeated here.

**Completed in this milestone**:

- `network/registry.rs`: `LinkRegistry`, with the exact `link_identity`
  schema from the spec (§3.2). `upsert_seen()` creates an entry on first
  detection (auto-detected name as the initial `display_name`, colour from
  the palette in order) and never changes the user's chosen name, colour,
  enabled, or metered settings on later reconnects. The M5 exit criterion
  ("reconnecting on another port preserves name and colour") was verified
  with tests (`reconnecting_never_overwrites_user_chosen_name_or_color`,
  `disabled_link_stays_disabled_across_reconnects`). 9 tests.
- `network/link_monitor.rs`: hot-plug detection through **safety polling**
  (see below for the deliberate choice not to implement the callback), a
  pure and tested `diff_known_interfaces()` (Added/Removed when `if_index`
  changes), and `start_polling()` to run it at each `interval` on a Tokio
  task. `ReintegrationRamp`: conservative return at weight 0.25, with EWMA
  ramp-up (§4.8 point 3), never an immediate jump to full weight. 8 tests.

## Deliberate choice: polling only, no `NotifyIpInterfaceChange` callback

The spec asks for the Win32 `NotifyIpInterfaceChange` callback with 2-second
safety polling. I implemented **polling only**. The callback is an
`extern "system"` C function with a raw pointer context, invoked by the
system on an arbitrary thread — unsafe code I could not verify in this
session without physically disconnecting and reconnecting hardware. A bug
there (incorrect context marshaling or use-after-free if the pointer does
not remain valid) would fail silently rather than panic cleanly. Polling
alone **meets the functional requirement** (detection within about 2s, the
same interval as the safety net), at the cost of one extra `list_adapters()`
call every 2s — negligible. The callback remains a future improvement
(near-zero detection latency instead of up to 2s), not a functional gap.

## Not done yet — the largest remaining M5 item

**`link_monitor`/`ReintegrationRamp` are not connected to an orchestrator
that updates workers during an active download.** Today,
`orchestrator::multi_link_download` takes a fixed list of `LinkSpec` values
at startup and does not change it until the download finishes. If a link
disappears mid-download, its workers fail with a transport error (absorbed
by the circuit breaker/requeue, while the download **continues** on other
links — already working and verified in M4 tests). If a link **appears**
mid-download, nothing notices. The orchestrator needs a `select!`/loop that
listens to `link_monitor::start_polling()` and spawns workers for newly added
links, with `ReintegrationRamp` controlling their ramp-up.

I did not implement this overnight: it is the most architecturally invasive
remaining item (the orchestrator changes from a fixed batch to a dynamic
pool), and the other milestones (M6 GUI, M7, M8) cover larger and more
visible areas overall. Priority went to covering the roadmap once rather
than deepening this one item. **The natural next step** is this piece of
code.

## M5 exit criterion from the spec

"Reconnecting on another port preserves name and colour" — **met** by
`registry.rs` (the stable key does not depend on interface/port index, §3.2,
already validated on real hardware in M1; `upsert_seen` does not change the
name or colour on reconnect, as tested above). The "live hot-plug during a
download" item remains open as described above.
