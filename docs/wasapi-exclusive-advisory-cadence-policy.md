# WASAPI Exclusive Cadence — Advisory Policy

- **Status:** Implemented and accepted
- **Date:** 2026-08-01
- **Supersedes:** the retired empirical-qualification and startup-buffer-fallback policies
- **Scope:** WASAPI Exclusive capability publication, apply/startup behavior,
  runtime instability reporting, and settings persistence

## Decision

PatchTray no longer decides which driver-advertised buffer sizes are safe for
the user. Cadence measurement is diagnostic only.

The user-selected format is authoritative:

1. Publish every sample rate and buffer size advertised by the driver.
2. Open the exact selected sample rate and buffer without a cadence
   qualification stream.
3. Persist a manual format only after that exact result-bearing apply commits.
4. On startup, apply the persisted format exactly once.
5. Never reject, blacklist, substitute, or automatically recover to another
   buffer because of cadence measurements or native discontinuity counts.
6. Do not change settings.json in response to an instability warning.

The existing startup repair for a format that the driver no longer advertises
is still valid. That is a capability mismatch, not a cadence verdict: PatchTray
uses the advertised driver default and persists it only after the apply
commits.

Real device failures retain their existing behavior. A stopped callback,
device removal, or failed transport may mute and reopen the exact committed
device identity and format. It must not choose a different buffer.

## Runtime warning contract

For a running WASAPI Exclusive stream, telemetry compares delivered callback
frames with the rate implied by the actual sample rate and buffer. Sustained
under-delivery produces an advisory `EVENT_DEVICE_STATE`:

- `status = "Running"`
- `error_code = "V34"`
- the active graph remains ready and unmuted;
- reconnect is not armed;
- no cadence cache or cooldown is written;
- the active or persisted format is not changed.

Warning copy:

> Audio instability detected at {sample rate} Hz / {buffer} samples. Increase
> the buffer size if you hear crackling or dropouts.

Native WASAPI discontinuity counters remain visible in telemetry and logs, but
do not independently warn or change session policy. The Focusrite driver has
reported those counters at both audibly clean and degraded formats, so they are
not authoritative enough to override a user selection.

## Rate limiting

V34 warnings are keyed by the actual rounded sample rate and buffer size.

- The first sustained instability edge at a format may emit one warning.
- Further edges or same-format reconnects emit no additional warning.
- Any actual sample-rate or buffer change re-arms one warning, even when the
  format-change event itself is healthy.
- Returning to a previously used buffer after changing away from it is a new
  format residency and may warn once again.
- The frontend applies the same rule defensively so duplicate native events
  cannot create duplicate toasts.

This is deliberately format-based rather than time-based. A permanently
unstable stream cannot spam toasts, and the user gets fresh feedback after
trying a different buffer.

## Verification

Automated coverage pins the following behavior:

- a cached legacy unsafe verdict cannot block an exact apply;
- startup opens the persisted buffer once and does not rewrite settings;
- a manual buffer change applies and persists the exact selected value;
- sustained under-delivery keeps the session active and emits one Running/V34
  event;
- duplicate same-format V34 events create one toast;
- changing the actual buffer re-arms exactly one toast;
- raw native xrun bursts remain diagnostic-only;
- a buffer absent from current driver capabilities is still repaired after a
  successful apply.

Hardware acceptance on the Focusrite rig confirmed the intended user contract:
48 kHz / 480 samples is clean; lower advertised sizes, including 288 and 256,
remain selectable; 256 can produce audible crackling; PatchTray leaves the
selected format active and persisted instead of recovering to 480; returning
to 480 manually clears the degradation. Instability notifications use the
once-per-format-residency rule above.

The old qualification/cache implementation and error codes remain as dormant
compatibility scaffolding for now. Production capability, apply, startup, and
runtime-recovery paths no longer invoke them.
