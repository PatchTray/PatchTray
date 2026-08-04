import { useMemo, useState } from "react";
import type { Node } from "@xyflow/react";

import type { DeviceBinding, PatchNodeData } from "../types";

type Props = {
  node: Node<PatchNodeData>;
  channelNames: string[];
  occupiedOutputChannels?: ReadonlySet<number>;
  onClose: () => void;
  onSave: (binding: DeviceBinding) => void;
};

/** Jack state, in patch-bay terms rather than form terms. */
type JackState = "free" | "patched" | "blocked";

function channelLabel(names: string[], channel: number): string {
  return names[channel]?.trim() || `Channel ${channel + 1}`;
}

function bindingKey(channels: number[]): string {
  return channels.join(",");
}

/**
 * A single TRS socket: metal nut ring around a bore. Patching seats a plug
 * tip in the bore — that insert is the only thing that changes, exactly as on
 * the hardware. Flat fills only; no gradients, glows, or per-point framing.
 *
 * Circles are a deliberate exception to the app's `rounded-none` rule; these
 * are physical objects, and the metaphor only reads if they look like jacks.
 */
function Jack({ state, size = "md" }: { state: JackState; size?: "sm" | "md" }) {
  const ring = size === "md" ? "size-7" : "size-6";
  // A seated plug sits slightly proud of the empty bore it fills.
  const bore = size === "md" ? (state === "free" ? "size-3" : "size-3.5") : (state === "free" ? "size-2.5" : "size-3");
  return (
    <span
      aria-hidden="true"
      className={`flex ${ring} items-center justify-center rounded-full border transition-colors duration-150 ${
        state === "blocked"
          ? "border-[#e5e5e5]/12 bg-[#0a090d]"
          : "border-[#e5e5e5]/30 bg-[#141419] group-hover:border-[#e5e5e5]/60"
      }`}
    >
      <span
        className={`block ${bore} rounded-full transition-colors duration-150 ${
          state === "patched"
            ? "bg-[#ff6600]"
            : state === "blocked"
              ? "bg-[#4a4a52]"
              : "bg-[#050506]"
        }`}
      />
    </span>
  );
}

export function PortConfigDialog({
  node,
  channelNames,
  occupiedOutputChannels = new Set<number>(),
  onClose,
  onSave,
}: Props) {
  const existing = node.data.device_binding ?? {
    mode: node.data.portType ?? ((node.data.selectedChannels?.length ?? 2) === 1 ? "mono" : "stereo"),
    channels: node.data.selectedChannels ?? [0, 1],
  };
  const [mode, setMode] = useState<DeviceBinding["mode"]>(existing.mode);
  const [channels, setChannels] = useState<number[]>(existing.channels);
  const currentKey = bindingKey(existing.channels);

  const choices = useMemo(() => {
    if (mode === "mono") {
      return channelNames.map((_, channel) => [channel]);
    }
    const pairs: number[][] = [];
    for (let channel = 0; channel + 1 < channelNames.length; channel += 2) {
      pairs.push([channel, channel + 1]);
    }
    return pairs;
  }, [channelNames, mode]);

  const selectionValid =
    channels.every((channel) => channel >= 0 && channel < channelNames.length) &&
    ((mode === "mono" && channels.length === 1) ||
      (mode === "stereo" && channels.length === 2 && channels[0] % 2 === 0 && channels[1] === channels[0] + 1));
  const selectionOwned =
    node.data.type === "output" &&
    bindingKey(channels) !== currentKey &&
    channels.some((channel) => occupiedOutputChannels.has(channel));
  const canSave = selectionValid && !selectionOwned;

  const changeMode = (nextMode: DeviceBinding["mode"]) => {
    setMode(nextMode);
    if (nextMode === "mono") {
      setChannels([channels[0] ?? 0]);
      return;
    }
    const first = channels[0] ?? 0;
    const pairStart = Math.min(Math.floor(first / 2) * 2, Math.max(0, channelNames.length - 2));
    setChannels([pairStart, pairStart + 1]);
  };

  const selectedLabel = selectionValid
    ? channels.map((channel) => channelLabel(channelNames, channel)).join(" + ").toLowerCase()
    : null;

  // Mono packs individual points tight (PATCHWORK); stereo gives each pair a
  // wider module so both sockets and the l/r legend fit (NANOPATCH).
  const gridColumns = mode === "mono" ? 8 : 6;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="port configuration"
      className="fixed inset-0 z-[130] flex items-center justify-center bg-black/75 p-6"
    >
      <div
        data-tour="port-config-dialog"
        className="flex max-h-[calc(100%-4rem)] w-full max-w-xl select-none flex-col overflow-hidden border border-[#e5e5e5]/20 bg-[#0f0e12] font-mono text-[11px] font-light lowercase tracking-[0.08em] text-[#b2b2b2]"
      >
        <div className="flex h-10 shrink-0 items-center justify-between border-b border-[#e5e5e5]/20 px-5">
          <span className="text-white">configure {node.data.label.toLowerCase()} binding</span>
          <button type="button" onClick={onClose} className="cursor-pointer p-1 text-[#b2b2b2] hover:text-white">[×]</button>
        </div>

        <div className="flex min-h-0 flex-col gap-4 overflow-y-auto p-5">
          <div className="flex items-center gap-2" role="group" aria-label="binding mode">
            {(["mono", "stereo"] as const).map((value) => (
              <button
                key={value}
                type="button"
                aria-pressed={mode === value}
                onClick={() => { changeMode(value); }}
                className={`cursor-pointer border px-3 py-1 transition-colors duration-150 outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 ${
                  mode === value
                    ? "border-[#ff6600]/50 bg-[#ff6600]/5 text-[#ff6600]"
                    : "border-[#e5e5e5]/20 text-[#b2b2b2] hover:border-[#e5e5e5]/40 hover:text-white"
                }`}
              >
                [ {value} ]
              </button>
            ))}
            <span className="ml-auto text-[9px] text-[#3a3a41]">
              // {mode === "mono" ? "one point per channel" : "l/r pairs, even-aligned"}
            </span>
          </div>

          {/* ── Faceplate ─────────────────────────────────────────────── */}
          <div className="border border-[#e5e5e5]/12 bg-[#0a090d]">
            <div className="flex items-center gap-2.5 border-b border-[#e5e5e5]/10 px-4 py-2">
              <span aria-hidden="true" className="size-1.5 rounded-full border border-[#e5e5e5]/25 bg-[#141419]" />
              <span className="text-[10px] tracking-[0.2em] text-[#f5f5f5]">patchtray</span>
              <span className="text-[9px] tracking-[0.14em] text-[#3a3a41]">
                {node.data.type === "output" ? "out" : "in"} · {mode} bay
              </span>
              <span className="ml-auto text-[9px] text-[#3a3a41]">{choices.length} points</span>
              <span aria-hidden="true" className="size-1.5 rounded-full border border-[#e5e5e5]/25 bg-[#141419]" />
            </div>

            <div
              data-testid="channel-binding-options"
              className="grid gap-x-2 gap-y-5 px-4 py-5"
              style={{ gridTemplateColumns: `repeat(${gridColumns}, minmax(0, 1fr))` }}
            >
              {choices.map((choice) => {
                const key = bindingKey(choice);
                const selected = key === bindingKey(channels);
                const owned =
                  node.data.type === "output" &&
                  key !== currentKey &&
                  choice.some((channel) => occupiedOutputChannels.has(channel));
                const label = choice.map((channel) => channelLabel(channelNames, channel)).join(" + ");
                const jackState: JackState = selected ? "patched" : owned ? "blocked" : "free";
                return (
                  <button
                    key={key}
                    type="button"
                    data-channels={key}
                    disabled={owned}
                    aria-pressed={selected}
                    title={owned ? `${label} — already owned by another output node` : label}
                    onClick={() => { setChannels(choice); }}
                    className={`group flex flex-col items-center outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-4 ${
                      owned ? "cursor-not-allowed" : "cursor-pointer"
                    }`}
                  >
                    {mode === "stereo" ? (
                      <span className="flex items-end gap-2.5">
                        {["l", "r"].map((side) => (
                          <span key={side} className="flex flex-col items-center gap-1">
                            <Jack state={jackState} size="sm" />
                            <span
                              className={`text-[8px] leading-none ${
                                selected ? "text-[#ff6600]" : owned ? "text-[#3a3a41]" : "text-[#6a6a72]"
                              }`}
                            >
                              {side}
                            </span>
                          </span>
                        ))}
                      </span>
                    ) : (
                      <Jack state={jackState} />
                    )}

                    {/* Silkscreen: printed straight onto the plate, no plate
                        furniture around it. The channel number is the whole
                        legend — the driver's name repeats it, so it stays on
                        the tooltip and in the readout instead. */}
                    <span
                      className={`mt-2 text-[10px] leading-none transition-colors duration-150 ${
                        selected
                          ? "text-[#ff6600]"
                          : owned
                            ? "text-[#4a4a52]"
                            : "text-[#b2b2b2] group-hover:text-[#f5f5f5]"
                      }`}
                    >
                      {choice.map((channel) => channel + 1).join("+")}
                    </span>

                    {/* The driver's verbatim channel name, unabridged, for
                        assistive tech — the plate legend alone would not say
                        which VoiceMeeter strip a point belongs to. */}
                    <span className="sr-only">{label.toLowerCase()}</span>
                  </button>
                );
              })}
            </div>
          </div>

          {choices.length === 0 && (
            <p role="alert" className="text-[#ef4444]">no valid {mode} binding is available for this device.</p>
          )}
          {selectionOwned && (
            <p role="alert" className="text-[#ef4444]">one or more output channels are already owned by another output node.</p>
          )}

          {/* ── Patched readout: the full name lives here, untruncated ── */}
          <div className="flex items-center gap-3 border border-[#e5e5e5]/15 bg-black px-3 py-2.5">
            <span
              aria-hidden="true"
              className={`size-1.5 shrink-0 rounded-full ${
                selectionValid && !selectionOwned ? "bg-[#00ff66]" : "bg-[#ef4444]"
              }`}
            />
            {selectionValid ? (
              <>
                <span className="shrink-0 text-[#00ff66]">
                  {mode} · ch {channels.map((channel) => channel + 1).join("+")}
                </span>
                <span className="truncate text-[9px] text-[#00ff66]/50">{selectedLabel}</span>
              </>
            ) : (
              <span className="text-[#ef4444]">select a valid channel binding</span>
            )}
          </div>
        </div>

        <div className="flex h-14 shrink-0 items-center justify-end gap-5 border-t border-[#e5e5e5]/20 px-5">
          <button type="button" onClick={onClose} className="cursor-pointer text-[#b2b2b2] hover:text-white">[ cancel ]</button>
          <button
            type="button"
            disabled={!canSave}
            onClick={() => { onSave({ mode, channels: [...channels] }); }}
            className="cursor-pointer text-[#ff6600] hover:text-white disabled:cursor-not-allowed disabled:opacity-30"
          >
            [ save ]
          </button>
        </div>
      </div>
    </div>
  );
}
