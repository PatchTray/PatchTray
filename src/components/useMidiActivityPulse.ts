import { useEffect, useRef, useState } from "react";

import type { MidiSourceActivity } from "../types";

/**
 * How long the activity indicator stays lit after the last message landed.
 * Long enough that a moderate stream of notes reads as one continuous light
 * rather than a strobe, short enough that letting go of the keys goes dark
 * before you can look away.
 */
const PULSE_HOLD_MS = 400;

/**
 * Reduces the MIDI activity counters to the one thing a person can act on:
 * "is this source receiving right now?"
 *
 * The engine publishes activity every 33 ms, so `recent_message_count` is
 * messages-per-thirtieth-of-a-second — it swings between 1 and 2 while you
 * play and snaps to 0 the moment you pause. Binding an indicator straight to
 * it would flicker. This latches instead: light on when the cumulative counter
 * advances, held for PULSE_HOLD_MS past the last message.
 */
export function useMidiActivityPulse(activity: MidiSourceActivity | undefined): boolean {
  const total = activity?.total_message_count ?? 0;
  const [live, setLive] = useState(false);
  const seenRef = useRef(total);

  useEffect(() => {
    // Any movement counts, including the reset to 0 an engine restart brings —
    // the source genuinely just came back, so a blip is the honest reading.
    if (total === seenRef.current) return;
    seenRef.current = total;
    setLive(true);
    const timer = window.setTimeout(() => setLive(false), PULSE_HOLD_MS);
    return () => window.clearTimeout(timer);
  }, [total]);

  return live;
}
