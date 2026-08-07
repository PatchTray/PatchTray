import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import { Handle, Position, useStoreApi, useUpdateNodeInternals, type Node, type NodeProps } from "@xyflow/react";

import type { PatchNodeData, ParamDescriptor } from "../types";
import { PARAM_GRID_SLOTS } from "../types";
import {
  GRAPH_RENAME_SELECTED_EVENT,
  type GraphRenameSelectedEventDetail,
} from "../app/graphCommands";
import {
  clampParamPage,
  filterEligibleNodeParams,
  getParamPageGrid,
  normalizeParamPages,
  prioritizeCommonNodeParams,
  resolveTotalParamPages,
} from "../utils/graphUtils";

import { ParamWidget } from "./controls/ParamWidget";
import { parameterStore } from "../stores/parameterStore";
import { ioMeterStore, type IoMeterDirection, type IoMeterValue } from "../stores/ioMeterStore";
import {
  accessibleNodeLabel,
  describeNodeStatus,
  nodeBindingSummary,
  nodeTypeLabel,
  useGraphZoom,
} from "./GraphZoomContext";

const PORT_BASE_CLASS =
  "!w-3 !h-3 !rounded-none !bg-[#f5f5f5] !border !border-[#e5e5e5]/30 !shadow-none !flex !items-center !justify-center !cursor-pointer hover:!bg-[#ff6600] !transition-colors !border-solid !opacity-100";

const PLUGIN_FOOTER_PORT_CLASS =
  "group !w-3 !h-3 !min-w-0 !min-h-0 !rounded-none !bg-transparent !border-0 !shadow-none !cursor-pointer !overflow-visible !opacity-100";

const MIDI_PORT_CLASS =
  "!h-3 !w-3 !rounded-none !border !border-[#ff9f43] !bg-[#0f0e12] !shadow-none !opacity-100 !rotate-45 hover:!bg-[#ff9f43]";

const MIDI_PORT_ANCHOR_CLASS =
  "group !min-w-0 !min-h-0 !rounded-none !border-0 !bg-transparent !shadow-none !overflow-visible !opacity-100";

const DETAILED_MIDI_PORT_HALF_SIZE = 6;
const DETAILED_MIDI_PORT_TIP_RADIUS = DETAILED_MIDI_PORT_HALF_SIZE * Math.SQRT2;
const DETAILED_MIDI_INPUT_HANDLE_LEFT =
  -1 - DETAILED_MIDI_PORT_TIP_RADIUS;

function JackInner() {
  return <span className="w-1 h-1 rounded-none bg-[#0f0e12] block pointer-events-none" />;
}

function PluginFooterJack({ side }: { side: "left" | "right" }) {
  return (
    <span
      data-plugin-port-visual={side}
      className={`pointer-events-auto absolute top-1/2 flex h-3 w-3 -translate-y-1/2 items-center justify-center border border-solid border-[#e5e5e5]/30 bg-[#f5f5f5] transition-colors group-hover:!bg-[#ff6600] ${
        side === "left" ? "left-0 -translate-x-1/2" : "right-0 translate-x-1/2"
      }`}
    >
      <JackInner />
    </span>
  );
}

function MidiPortVisual({
  anchorAtLeftTip = false,
  overview = false,
  side,
}: {
  anchorAtLeftTip?: boolean;
  overview?: boolean;
  side: "left" | "right";
}) {
  const halfSize = overview ? 8 : 6;
  const left = anchorAtLeftTip ? halfSize * (Math.SQRT2 - 1) : -halfSize;
  return (
    <span
      data-midi-port-visual
      aria-hidden="true"
      className={`${MIDI_PORT_CLASS} ${anchorAtLeftTip ? "pointer-events-auto" : "pointer-events-none"} absolute top-0 block group-hover:!bg-[#ff9f43] ${
        overview ? "!h-4 !w-4" : ""
      }`}
      style={side === "left" ? { left: `${left}px` } : { right: `-${halfSize}px` }}
    />
  );
}

function DeviceChannelMeters({ direction, channels }: { direction: IoMeterDirection; channels: number[] }) {
  const bars = useRef(new Map<number, HTMLDivElement>());
  const clips = useRef(new Map<number, HTMLSpanElement>());
  useEffect(() => {
    const unsubscribers = channels.map((channel) => ioMeterStore.subscribe(direction, channel, (value: IoMeterValue) => {
      const bar = bars.current.get(channel);
      if (bar) {
        bar.style.width = `${Math.min(100, Math.sqrt(value.peak) * 100)}%`;
        bar.dataset.peak = value.peak.toFixed(4);
      }
      const clip = clips.current.get(channel);
      if (clip) clip.dataset.clipped = value.clipped ? "true" : "false";
    }));
    return () => unsubscribers.forEach((unsubscribe) => unsubscribe());
  }, [direction, channels.join(",")]);

  return <div className="flex flex-col gap-1" data-io-meters={direction}>
    {channels.map((channel) => <div key={channel} className="flex items-center gap-1">
      <span className="w-5 font-mono text-[11px] text-[#777]">{channel + 1}</span>
      <div className="h-1 flex-1 bg-[#1a1a1a] overflow-hidden">
        <div ref={(node) => { if (node) bars.current.set(channel, node); else bars.current.delete(channel); }}
          className="h-full bg-[#00ff66]" style={{ width: 0 }} data-io-meter-channel={channel} />
      </div>
      <span ref={(node) => { if (node) clips.current.set(channel, node); else clips.current.delete(channel); }}
        className="h-1 w-1 bg-[#ef4444] opacity-[var(--clip-opacity,0)] data-[clipped=true]:opacity-100"
        data-clipped="false" />
    </div>)}
  </div>;
}

/** Plays the node entrance animation once on mount, then removes the class. */
function useNodeEntrance() {
  const [entering, setEntering] = useState(true);
  const onAnimationEnd = useCallback(() => { setEntering(false); }, []);
  return { entering, onAnimationEnd };
}

/** Header label that doubles as the node's drag surface. Display state is a
    plain button the pointer can drag; double-click (or Enter/Space on the
    focused button, or the keymap's rename-selection command) swaps in a
    `nodrag` input for inline renaming. */
function EditableNodeLabel({
  label,
  nodeId,
  selected,
  commandRename = false,
  onRename,
}: {
  label: string;
  nodeId: string;
  selected: boolean;
  /** When true, the rename-selection command event can start editing. */
  commandRename?: boolean;
  onRename?: (label: string) => void;
}) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(label);
  const inputRef = useRef<HTMLInputElement>(null);
  const ignoreBlurRef = useRef(false);
  const storeApi = useStoreApi();

  useEffect(() => {
    if (!editing) setDraft(label);
  }, [editing, label]);

  useEffect(() => {
    if (!editing) return;
    inputRef.current?.focus();
    inputRef.current?.select();
  }, [editing]);

  const stopPointerPropagation = (event: React.PointerEvent | React.MouseEvent) => {
    event.stopPropagation();
  };

  const startEditing = useCallback(() => {
    ignoreBlurRef.current = false;
    setDraft(label);
    setEditing(true);
  }, [label]);

  // The rename-selection command owns the key (keymap-rebindable) and
  // dispatches GRAPH_RENAME_SELECTED_EVENT with the target node id after its
  // own eligibility checks. This listener starts editing only when this node
  // is that target, re-verifying the safety checks: typing contexts (incl.
  // this component's own input) and open dialogs win, and the store is read
  // lazily at event time to confirm the unique selection. Mounted only while
  // this node is selected, so dragging never pays for a subscription. No
  // local key path remains: unbinding the command makes the key inactive.
  useEffect(() => {
    if (!selected || !commandRename) return;
    const onRenameRequested = (event: Event) => {
      const detail = (event as CustomEvent<GraphRenameSelectedEventDetail>).detail;
      if (detail?.nodeId !== nodeId) return;
      const active = document.activeElement;
      if (
        active instanceof HTMLElement &&
        (active.tagName === "INPUT" ||
          active.tagName === "TEXTAREA" ||
          active.tagName === "SELECT" ||
          active.isContentEditable)
      ) {
        return;
      }
      if (document.querySelector('[role="dialog"]')) return;
      const selectedCount = storeApi.getState().nodes.filter((node) => node.selected).length;
      if (selectedCount !== 1) return;
      startEditing();
    };
    window.addEventListener(GRAPH_RENAME_SELECTED_EVENT, onRenameRequested);
    return () => window.removeEventListener(GRAPH_RENAME_SELECTED_EVENT, onRenameRequested);
  }, [selected, commandRename, nodeId, startEditing, storeApi]);

  const commit = (suppressBlur = false) => {
    if (!suppressBlur && ignoreBlurRef.current) {
      ignoreBlurRef.current = false;
      return;
    }
    if (suppressBlur) ignoreBlurRef.current = true;
    const nextLabel = draft.trim();
    if (nextLabel) onRename?.(nextLabel);
    else setDraft(label);
    setEditing(false);
  };

  const cancel = () => {
    ignoreBlurRef.current = true;
    setDraft(label);
    setEditing(false);
  };

  if (editing) {
    return (
      <input
        ref={inputRef}
        autoFocus
        className="nodrag h-[22px] w-full min-w-0 select-text border border-transparent bg-[#0f0e12] px-1 font-mono text-[14px] tracking-[0.08em] text-[#f5f5f5] outline-none focus:border-[#ff6600]"
        value={draft}
        title={label}
        aria-label="node label"
        spellCheck={false}
        onChange={(event) => { setDraft(event.target.value); }}
        onPointerDown={stopPointerPropagation}
        onMouseDown={stopPointerPropagation}
        onClick={stopPointerPropagation}
        onContextMenu={(event) => {
          event.preventDefault();
          event.stopPropagation();
        }}
        onKeyDown={(event) => {
          event.stopPropagation();
          if (event.key === "Enter") {
            event.preventDefault();
            commit(true);
          } else if (event.key === "Escape") {
            event.preventDefault();
            cancel();
          }
        }}
        onKeyUp={(event) => { event.stopPropagation(); }}
        onBlur={() => { commit(); }}
      />
    );
  }

  // Display state stays part of the node's drag surface: no `nodrag`, no
  // pointer stop-propagation: press-and-move drags the node and a single
  // click selects it through React Flow. Only a double-click (or Enter /
  // Space on the focused button) swaps in the rename input; the keymap's
  // rename-selection command starts it through GRAPH_RENAME_SELECTED_EVENT,
  // so no key handled here can bypass the configurable keymap. The
  // double-click is stopped so it cannot also trigger pane zoom
  // (zoomOnDoubleClick is enabled by default).
  return (
    <button
      type="button"
      className="w-full min-w-0 truncate bg-transparent p-0 text-left font-mono text-[14px] tracking-[0.08em] text-[#f5f5f5] decoration-[#ff6600]/60 underline-offset-[3px] transition-colors hover:text-white hover:underline focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
      data-node-primary-focus
      title={`${label} - double-click to rename`}
      aria-label={`rename ${label}`}
      onClick={(event) => { event.stopPropagation(); }}
      onDoubleClick={(event) => {
        event.stopPropagation();
        startEditing();
      }}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          startEditing();
        }
      }}
    >
      {label}
    </button>
  );
}

const OVERVIEW_PORT_CLASS = `${PORT_BASE_CLASS} semantic-node-port !w-4 !h-4 !cursor-default`;
const OVERVIEW_MIDI_PORT_CLASS = `${MIDI_PORT_CLASS} semantic-node-port !w-4 !h-4 !cursor-default`;

function SemanticAudioPorts({
  hasInput,
  hasOutput,
}: {
  hasInput: boolean;
  hasOutput: boolean;
}) {
  return (
    <>
      {hasInput && (
        <Handle
          id="in-stereo"
          type="target"
          position={Position.Left}
          isConnectable={false}
          className={OVERVIEW_PORT_CLASS}
          style={{ left: "-8px", top: "50%", transform: "translateY(-50%)" }}
        >
          <JackInner />
        </Handle>
      )}
      {hasOutput && (
        <Handle
          id="out-stereo"
          type="source"
          position={Position.Right}
          isConnectable={false}
          className={OVERVIEW_PORT_CLASS}
          style={{ right: "-8px", top: "50%", transform: "translateY(-50%)" }}
        >
          <JackInner />
        </Handle>
      )}
    </>
  );
}

function SemanticPluginActions({ id, data }: { id: string; data: PatchNodeData }) {
  const actions = [
    {
      id: "bypass",
      label: "[ b ]",
      title: data.bypassed ? "Disable bypass" : "Bypass",
      ariaLabel: `${data.bypassed ? "unbypass" : "bypass"} ${data.label}`,
      pressed: Boolean(data.bypassed),
      enabled: Boolean(data.onToggleBypass),
      invoke: () => data.onToggleBypass?.(id),
    },
    {
      id: "mute",
      label: "[ m ]",
      title: data.muted ? "Unmute" : "Mute",
      ariaLabel: `${data.muted ? "unmute" : "mute"} ${data.label}`,
      pressed: Boolean(data.muted),
      enabled: Boolean(data.onToggleMute),
      invoke: () => data.onToggleMute?.(id),
    },
    {
      id: "gui",
      label: "[ g ]",
      title: data.editorOpen ? "Close GUI" : "Open GUI",
      ariaLabel: `${data.editorOpen ? "close" : "open"} ${data.label} plugin interface`,
      pressed: Boolean(data.editorOpen),
      enabled: data.editorOpen ? Boolean(data.onCloseEditor) : Boolean(data.onOpenEditor),
      invoke: () => {
        if (data.editorOpen) data.onCloseEditor?.(id);
        else data.onOpenEditor?.(id, data.label);
      },
    },
    {
      id: "close",
      label: "[ x ]",
      title: "Close plugin",
      ariaLabel: `close ${data.label}`,
      pressed: undefined,
      enabled: Boolean(data.onDelete),
      invoke: () => data.onDelete?.(id),
    },
  ];

  return (
    <footer
      className="semantic-node-footer semantic-node-actions nodrag nopan"
      role="toolbar"
      aria-label={`plugin controls for ${data.label}`}
    >
      <SemanticAudioPorts hasInput hasOutput />
      {actions.map((action) => (
        <button
          key={action.id}
          type="button"
          data-semantic-node-action={action.id}
          data-active={action.pressed ? "true" : undefined}
          aria-label={action.ariaLabel}
          aria-pressed={action.pressed}
          title={action.title}
          disabled={!action.enabled}
          className="semantic-node-action"
          onPointerDown={(event) => { event.stopPropagation(); }}
          onKeyDown={(event) => { event.stopPropagation(); }}
          onClick={(event) => {
            event.stopPropagation();
            action.invoke();
          }}
        >
          {action.label}
        </button>
      ))}
    </footer>
  );
}

/**
 * A separately measured node for overview zoom. This is deliberately not an
 * overlay on the edit card: React Flow can measure this card's real width and
 * height, and its handles belong to the same surface that users can see.
 */
function OverviewPatchNode({ id, data }: NodeProps<Node<PatchNodeData>>) {
  const { inspectedNodeId, selectNode, zoomToNode } = useGraphZoom();
  const updateNodeInternals = useUpdateNodeInternals();
  const status = describeNodeStatus(data);
  const type = nodeTypeLabel(data.type);
  const binding = nodeBindingSummary(data);
  const hasAudioInput = data.type === "plugin" || data.type === "output";
  const hasAudioOutput = data.type === "plugin" || data.type === "input";
  const hasMidiOutput = data.type === "midi_input";
  const hasMidiInput = data.type === "plugin" && data.midiCapabilities?.status === "ready" && data.midiCapabilities.accepts_midi === true;
  const deviceChannels = data.selectedChannels ?? data.device_binding?.channels ?? [];

  useEffect(() => {
    // The semantic card replaces a differently sized edit card. Refresh once
    // after commit and once on the next frame so edges follow both its new box
    // and its newly mounted handles without retaining stale endpoint geometry.
    updateNodeInternals(id);
    const frame = window.requestAnimationFrame(() => updateNodeInternals(id));
    return () => window.cancelAnimationFrame(frame);
  }, [binding, data.label, id, status.label, type, updateNodeInternals]);

  return (
    <div
      data-node-summary
      data-overview-node
      data-node-kind={data.type}
      data-binding-invalid={data.bindingError ? "true" : undefined}
      className={`node-card semantic-node-card relative select-none ${data.bindingError ? "!border-[#ef4444]" : ""}`}
      role="group"
      aria-label={accessibleNodeLabel(data)}
    >
      {hasMidiOutput && (
        <Handle
          id="out-midi"
          type="source"
          position={Position.Right}
          isConnectable={false}
          className={OVERVIEW_MIDI_PORT_CLASS}
          style={{ right: "-10px", top: "calc(50% - 8px)", transform: "none" }}
        />
      )}
      <button
        type="button"
        data-semantic-node-primary
        aria-controls={`semantic-node-inspector-${id}`}
        aria-expanded={inspectedNodeId === id}
        aria-label={`${accessibleNodeLabel(data)}. Activate to open the inspector, or press Enter to zoom in for editing.`}
        title={`${data.label} — press Enter or double-click to zoom in`}
        onClick={(event) => {
          event.stopPropagation();
          selectNode(id);
        }}
        onDoubleClick={(event) => {
          event.preventDefault();
          event.stopPropagation();
          zoomToNode(id);
        }}
        onKeyDown={(event) => {
          event.stopPropagation();
          if (event.key === "Enter") {
            event.preventDefault();
            zoomToNode(id);
          }
        }}
        className="node-zoom-summary-button cursor-grab bg-transparent outline-none active:cursor-grabbing"
      />
      <header className="semantic-node-header" data-semantic-node-header>
        <span className="node-zoom-summary-heading">
          <span className="semantic-status-mark" data-status-tone={status.tone} aria-hidden="true" />
          <span className="node-zoom-summary-title">{data.label}</span>
        </span>
      </header>
      <section className="semantic-node-body" data-semantic-node-body>
        {hasMidiInput && (
          <Handle
            id="in-midi"
            type="target"
            position={Position.Left}
            isConnectable={false}
            className={`${MIDI_PORT_ANCHOR_CLASS} semantic-node-port !h-4 !w-4 !cursor-default`}
            style={{ left: "-2px", top: "calc(50% - 8px)", transform: "none" }}
            data-semantic-midi-port
            aria-label="MIDI input"
          >
            <MidiPortVisual overview side="left" />
          </Handle>
        )}
        <span className="node-zoom-summary-meta">
          <span>{type}</span>
          <span aria-hidden="true">·</span>
          <span className="semantic-status-text" data-status-tone={status.tone}>{status.label}</span>
        </span>
        <span className="node-zoom-summary-binding">{binding}</span>
      </section>
      {data.type === "plugin" ? (
        <SemanticPluginActions id={id} data={data} />
      ) : data.type === "input" || data.type === "output" ? (
        <footer
          data-semantic-node-meter={data.type}
          data-channel-count={deviceChannels.length}
          className="semantic-node-footer semantic-node-meter"
          role="img"
          aria-label={`${data.label} channel levels`}
        >
          <SemanticAudioPorts hasInput={hasAudioInput} hasOutput={hasAudioOutput} />
          <DeviceChannelMeters
            direction={data.type === "input" ? "input" : "output"}
            channels={deviceChannels}
          />
        </footer>
      ) : (
        <footer className="semantic-node-footer semantic-node-activity">
          activity: {data.midiActivity?.recent_message_count ?? 0} recent · overflow: {data.midiActivity?.overflow_count ?? 0}
        </footer>
      )}
    </div>
  );
}

export function PatchNode(props: NodeProps<Node<PatchNodeData>>) {
  const { tier } = useGraphZoom();
  return tier === "overview" ? <OverviewPatchNode {...props} /> : <DetailedPatchNode {...props} />;
}

function DetailedPatchNode({ id, data, selected }: NodeProps<Node<PatchNodeData>>) {
  const isInput = data.type === "input";
  const isOutput = data.type === "output";
  const isMidiInput = data.type === "midi_input";
  const updateNodeInternals = useUpdateNodeInternals();
  const { selectNode } = useGraphZoom();
  const selectFocusedNode = () => {
    selectNode(id);
  };

  const driverName = data.driverName || (data.driverName === "" ? "" : "No device open");
  const hasDevice = data.driverName && data.driverName !== "No ASIO device open" && data.driverName !== "No audio device open" && data.driverName !== "";
  // A muted-but-held session still names its device. Reporting [ active ] there
  // claims audio is flowing when it is not.
  const sessionMuted = !!data.sessionMuted;
  const statusRunning = hasDevice && !sessionMuted;
  const statusLabel = statusRunning ? "[ active ]" : sessionMuted ? "[ muted ]" : "[ idle ]";

  // Keep all hooks unconditional: input/output nodes use the same component.
  const [draggedIndex, setDraggedIndex] = useState<number | null>(null);
  const [addingAtIndex, setAddingAtIndex] = useState<number | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const { entering: nodeEntering, onAnimationEnd: onNodeAnimationEnd } = useNodeEntrance();

  // Hydrate parameter store with current values from descriptors
  useEffect(() => {
    if (data.params) {
      for (const p of data.params) {
        parameterStore.hydrate(`${id}:${p.id}`, p.currentValueNormalized);
      }
    }
  }, [id, data.params]);

  useEffect(() => {
    setDraggedIndex(null);
  }, [data.configureMode, data.currentPage, data.paramGrid, data.paramPages, data.params]);

  // Handles on plugin nodes are positioned relative to the node's rendered
  // height. Re-measure them whenever dynamic node content changes so React
  // Flow does not keep using endpoint coordinates from the previous layout.
  useEffect(() => {
    updateNodeInternals(id);
    const frame = window.requestAnimationFrame(() => updateNodeInternals(id));
    return () => window.cancelAnimationFrame(frame);
  }, [
    id,
    updateNodeInternals,
    nodeEntering,
    data.collapsed,
    data.configureMode,
    data.currentPage,
    data.pageCount,
    data.paramGrid,
    data.paramPages,
    data.params,
    data.driverName,
    data.portType,
    data.selectedChannels,
    data.midiStatus,
    data.midi_binding?.identifier,
    data.midiCapabilities?.status,
    data.midiCapabilities?.accepts_midi,
  ]);

  if (isMidiInput) {
    const bound = data.midi_binding;
    const status = data.midiStatus === "connected"
      ? "connected"
      : data.midiStatus === "opening" || data.midiStatus === "reconnecting"
        ? "opening"
        : data.midiStatus === "error"
          ? "error"
          : "missing";
    const inputs = data.midiInputs ?? [];
    const boundInCatalog = inputs.some((input) => input.identifier === bound?.identifier);
    const count = data.midiActivity?.recent_message_count ?? 0;
    const overflow = data.midiActivity?.overflow_count ?? 0;
    return (
      <div
        className="node-card relative flex w-[300px] select-none flex-col"
        data-node-kind="midi_input"
        role="group"
        aria-label={accessibleNodeLabel(data)}
        onFocusCapture={selectFocusedNode}
      >
        <div className="node-header flex items-center gap-2 border-b border-[#e5e5e5]/10 bg-[#0a090d] px-3 py-2 cursor-grab active:cursor-grabbing">
          <span className="h-2 w-2 rotate-45 border border-[#ff9f43] bg-[#0f0e12]" aria-hidden="true" />
          <EditableNodeLabel label={data.label} nodeId={id} selected={!!selected} commandRename onRename={(label) => data.onRename?.(id, label)} />
        </div>
        <div className="flex flex-col gap-3 px-3 py-3 font-mono text-[11px]">
          <label className="nodrag flex flex-col gap-1 text-[#b2b2b2]">
            source
            <select
              aria-label={`midi source for ${data.label}`}
              value={bound?.identifier ?? ""}
              onChange={(event) => {
                const input = inputs.find((candidate) => candidate.identifier === event.target.value);
                if (input) data.onMidiBindingChange?.(id, input);
              }}
              className="nowheel h-8 w-full border border-[#e5e5e5]/20 bg-[#0f0e12] px-2 text-[11px] text-[#f5f5f5] outline-none focus:border-[#ff6600]"
            >
              {bound && !boundInCatalog && (
                <option value={bound.identifier}>{bound.name} [ missing ]</option>
              )}
              {inputs.map((input) => (
                <option key={input.identifier} value={input.identifier}>
                  {input.name}{input.available ? "" : " [ unavailable ]"}
                </option>
              ))}
            </select>
          </label>
          <div>
            <span className="block text-[#b2b2b2]">status</span>
            <span data-midi-source-status={`[ ${status} ]`} className={status === "connected" ? "text-[#00ff66]" : status === "error" ? "text-[#ef4444]" : "text-[#ff9f43]"}>
              [ {status} ]
            </span>
            {data.midiErrorCode && <span className="ml-2 text-[#ef4444]">{data.midiErrorCode}</span>}
          </div>
          <div aria-live="polite" data-midi-activity-text className="border-t border-[#e5e5e5]/10 pt-2 text-[#b2b2b2]">
            activity: {count > 0 ? `${count} recent message${count === 1 ? "" : "s"}` : "idle"}
            <span className={overflow > 0 ? "block text-[#ef4444]" : "block"}>overflow: {overflow}</span>
          </div>
          <div className="relative flex items-center justify-between border-t border-[#e5e5e5]/10 pt-2">
            <button
              type="button"
              className="nodrag text-[#b2b2b2] hover:text-[#ff9f43] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
              onClick={() => data.onMidiPanic?.({ kind: "source", identifier: bound?.identifier, node_id: id })}
            >
              [ panic ]
            </button>
            <span className="pr-1 text-[#f5f5f5]">MIDI out ◇</span>
            <Handle
              id="out-midi"
              type="source"
              position={Position.Right}
              className={MIDI_PORT_CLASS}
              style={{ right: "-18px", top: "75%" }}
              aria-label="MIDI output"
            />
          </div>
        </div>
      </div>
    );
  }

  if (isInput) {
    return (
      <div
        className={`node-card w-[280px] flex flex-col select-none relative ${data.bindingError ? "!border-[#ef4444]" : ""}`}
        data-node-kind="input"
        data-binding-invalid={data.bindingError ? "true" : undefined}
        role="group"
        aria-label={accessibleNodeLabel(data)}
        onFocusCapture={selectFocusedNode}
      >
        <div data-node-detail>
          {/* Header */}
          <div className="node-header flex items-center justify-between px-3 py-2 border-b border-[#e5e5e5]/10 bg-[#0a090d] cursor-grab active:cursor-grabbing">
            <div className="flex min-w-0 flex-1 items-center gap-1.5">
              <div className={`te-led w-1.5 h-1.5 rounded-none ${statusRunning ? "bg-[#00ff66]" : sessionMuted ? "bg-[#ff9f43]" : "bg-[#1a1a1a]"}`} aria-hidden="true"></div>
              <EditableNodeLabel label={data.label} nodeId={id} selected={!!selected} onRename={(label) => data.onRename?.(id, label)} />
            </div>
          </div>
          {/* Body */}
          <div className="px-3 py-3 flex flex-col gap-3">
            <div>
              <div className="font-mono text-[11px] text-[#b2b2b2] lowercase tracking-[0.1em]">source</div>
              <div className="text-[13px] text-[#f5f5f5] font-medium truncate" title={driverName}>
                {driverName}
              </div>
            </div>
            <div>
              <div className="font-mono text-[11px] text-[#b2b2b2] lowercase tracking-[0.1em]">status</div>
              <div className={`text-[13px] font-medium flex items-center gap-1 ${statusRunning ? "text-[#00ff66]" : sessionMuted ? "text-[#ff9f43]" : "text-[#b2b2b2]"}`}>
                {statusLabel}
              </div>
            </div>

            <div className="border-t border-[#e5e5e5]/10 pt-3 mt-1">
              <div className="font-mono text-[11px] text-[#b2b2b2] lowercase tracking-[0.1em] mb-1">output</div>
              <div className="text-[13px] text-[#f5f5f5] font-mono relative">
                {data.portType === "mono" ? "mono" : "stereo"}
                {data.selectedChannels && data.selectedChannels.length > 0 && (
                  <span className="text-[#b2b2b2]"> · ch {data.selectedChannels.map((c) => c + 1).join("+")}</span>
                )}
                <Handle
                  id="out-stereo"
                  type="source"
                  position={Position.Right}
                  className={PORT_BASE_CLASS}
                  style={{ right: "-18px", top: "50%", transform: "translateY(-50%)" }}
                >
                  <JackInner />
                </Handle>
              </div>
            </div>
            <DeviceChannelMeters direction="input" channels={data.selectedChannels ?? []} />
            {data.bindingError && (
              <div role="alert" className="border-t border-[#ef4444]/30 pt-2 text-[11px] leading-4 text-[#ef4444]">
                {data.bindingError.toLowerCase()}
              </div>
            )}
          </div>
        </div>
      </div>
    );
  }

  if (isOutput) {
    return (
      <div
        className={`node-card w-[280px] flex flex-col select-none relative ${data.bindingError ? "!border-[#ef4444]" : ""}`}
        data-node-kind="output"
        data-binding-invalid={data.bindingError ? "true" : undefined}
        role="group"
        aria-label={accessibleNodeLabel(data)}
        onFocusCapture={selectFocusedNode}
      >
        <div data-node-detail>
          {/* Header */}
          <div className="node-header flex items-center justify-between px-3 py-2 border-b border-[#e5e5e5]/10 bg-[#0a090d] cursor-grab active:cursor-grabbing">
            <div className="flex min-w-0 flex-1 items-center gap-1.5">
              <div className={`te-led w-1.5 h-1.5 rounded-none ${statusRunning ? "bg-[#00ff66]" : sessionMuted ? "bg-[#ff9f43]" : "bg-[#1a1a1a]"}`} aria-hidden="true"></div>
              <EditableNodeLabel label={data.label} nodeId={id} selected={!!selected} onRename={(label) => data.onRename?.(id, label)} />
            </div>
          </div>
          {/* Body */}
          <div className="px-3 py-3 flex flex-col gap-3">
            <div>
              <div className="font-mono text-[11px] text-[#b2b2b2] lowercase tracking-[0.1em]">destination</div>
              <div className="text-[13px] text-[#f5f5f5] font-medium truncate" title={driverName}>
                {driverName}
              </div>
            </div>
            <div>
              <div className="font-mono text-[11px] text-[#b2b2b2] lowercase tracking-[0.1em]">status</div>
              <div className={`text-[13px] font-medium flex items-center gap-1 ${statusRunning ? "text-[#00ff66]" : sessionMuted ? "text-[#ff9f43]" : "text-[#b2b2b2]"}`}>
                {statusLabel}
              </div>
            </div>

            <div className="border-t border-[#e5e5e5]/10 pt-3 mt-1">
              <div className="font-mono text-[11px] text-[#b2b2b2] lowercase tracking-[0.1em] mb-1">input</div>
              <div className="text-[13px] text-[#f5f5f5] font-mono relative">
                {data.portType === "mono" ? "mono" : "stereo"}
                {data.selectedChannels && data.selectedChannels.length > 0 && (
                  <span className="text-[#b2b2b2]"> · ch {data.selectedChannels.map((c) => c + 1).join("+")}</span>
                )}
                <Handle
                  id="in-stereo"
                  type="target"
                  position={Position.Left}
                  className={PORT_BASE_CLASS}
                  style={{ left: "-18px", top: "50%", transform: "translateY(-50%)" }}
                >
                  <JackInner />
                </Handle>
              </div>
            </div>
            <DeviceChannelMeters direction="output" channels={data.selectedChannels ?? []} />
            {data.bindingError && (
              <div role="alert" className="border-t border-[#ef4444]/30 pt-2 text-[11px] leading-4 text-[#ef4444]">
                {data.bindingError.toLowerCase()}
              </div>
            )}
          </div>
        </div>
      </div>
    );
  }

  // Redesigned Plugin type node
  const isBypassed = data.bypassed ?? false;
  const isMuted = data.muted ?? false;
  const isRouted = data.isRouted ?? false;

  let ledStyle: CSSProperties = {
    backgroundColor: "#1a1a1a",
  };

  if (isMuted) {
    // Muted (Dim gray) — wins over bypassed/routed
    ledStyle = {
      backgroundColor: "#9ca3af",
    };
  } else if (isBypassed) {
    // Bypassed (Orange)
    ledStyle = {
      backgroundColor: "#ff6600",
    };
  } else if (isRouted) {
    // Active and routed (Green)
    ledStyle = {
      backgroundColor: "#00ff66",
    };
  }
  // Otherwise it stays gray (unrouted, not bypassed, not muted)

  // Eligible params via shared helper (must match App addParamPage counts).
  const eligibleParams = filterEligibleNodeParams(data.params);
  const orderedParams = prioritizeCommonNodeParams(eligibleParams);

  // User pageCount (when set) floors total pages above pure param-derived count.
  const totalPages = resolveTotalParamPages(orderedParams.length, data.pageCount);
  // Clamp restored/out-of-range currentPage (e.g. 4/1 after pageCount shrink).
  const currentPage = clampParamPage(data.currentPage, totalPages);

  // Canonical page-aware map (legacy flat paramGrid → page 0).
  const paramPages = normalizeParamPages(data.paramPages, data.paramGrid);
  const pageGrid = getParamPageGrid(paramPages, currentPage);

  const gridSlots: (ParamDescriptor | null)[] = Array(PARAM_GRID_SLOTS).fill(null);

  // Auto-populated baseline for the current page when user hasn't configured it.
  const autoGridIds: number[] = Array(PARAM_GRID_SLOTS).fill(-1);
  const pageParams = orderedParams.slice(currentPage * PARAM_GRID_SLOTS, currentPage * PARAM_GRID_SLOTS + PARAM_GRID_SLOTS);
  for (let i = 0; i < PARAM_GRID_SLOTS; i++) {
    if (pageParams[i]) autoGridIds[i] = pageParams[i].id;
  }

  // null page → auto; explicit grid (incl. all -1) → configured/cleared, not auto.
  const isPageConfigured = pageGrid !== null;
  const currentGrid = isPageConfigured ? pageGrid! : autoGridIds;


  if (isPageConfigured) {
    for (let i = 0; i < PARAM_GRID_SLOTS; i++) {
      const paramId = pageGrid![i];
      if (paramId !== undefined && paramId !== -1) {
        const found = (data.params || []).find((p) => p.id === paramId);
        gridSlots[i] = found || null;
      }
    }
  } else {
    for (let i = 0; i < PARAM_GRID_SLOTS; i++) {
      gridSlots[i] = pageParams[i] || null;
    }
  }

  // In normal mode, keep the grid's leading empty slots (they preserve the
  // user's column/row placement) but remove empty rows after the last active
  // slot. Configuration mode intentionally shows the complete grid so every
  // slot remains available for editing. The calculation is row-based and does
  // not depend on which column contains the last active parameter.
  const lastActiveRow = data.configureMode
    ? Math.ceil(PARAM_GRID_SLOTS / 2) - 1
    : gridSlots.reduce((lastRow, slot, index) => {
        return slot ? Math.max(lastRow, Math.floor(index / 2)) : lastRow;
      }, -1);
  const visibleSlotCount = data.configureMode
    ? PARAM_GRID_SLOTS
    : Math.max(2, (lastActiveRow + 1) * 2);

  // A parameter may only be assigned once across the entire node, not once
  // per page. Include both explicitly configured pages and auto-populated
  // pages so the add-parameter menu cannot create cross-page duplicates.
  const assignedParamIds = new Set<number>();
  for (let page = 0; page < totalPages; page++) {
    const configuredPage = getParamPageGrid(paramPages, page);
    if (configuredPage !== null) {
      for (const paramId of configuredPage) {
        if (paramId !== -1) assignedParamIds.add(paramId);
      }
      continue;
    }

    const autoPageParams = orderedParams.slice(
      page * PARAM_GRID_SLOTS,
      page * PARAM_GRID_SLOTS + PARAM_GRID_SLOTS,
    );
    for (const param of autoPageParams) {
      assignedParamIds.add(param.id);
    }
  }

  const availableParams = eligibleParams.filter((p) => !assignedParamIds.has(p.id));

  const commitGrid = (nextGrid: number[]) => {
    data.onUpdateParamGrid?.(id, currentPage, nextGrid);
  };

  const handleDragStart = (e: React.DragEvent, index: number) => {
    if (!data.configureMode) return;
    setDraggedIndex(index);
    e.dataTransfer.effectAllowed = "move";
    e.dataTransfer.setData("text/plain", index.toString());
  };

  const handleDragOver = (e: React.DragEvent) => {
    if (!data.configureMode) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "move";
  };

  const handleDragEnd = () => {
    setDraggedIndex(null);
  };

  const handleDrop = (e: React.DragEvent, dropIndex: number) => {
    if (!data.configureMode) return;
    e.preventDefault();
    if (draggedIndex === null || draggedIndex === dropIndex) {
      setDraggedIndex(null);
      return;
    }

    const nextGrid = [...currentGrid];
    // Swap the elements
    const temp = nextGrid[draggedIndex];
    nextGrid[draggedIndex] = nextGrid[dropIndex];
    nextGrid[dropIndex] = temp;

    commitGrid(nextGrid);
    setDraggedIndex(null);
  };

  const handleRemove = (index: number) => {
    const nextGrid = [...currentGrid];
    nextGrid[index] = -1;
    commitGrid(nextGrid);
  };

  const handleAddParam = (slotIndex: number, paramId: number) => {
    const nextGrid = [...currentGrid];
    nextGrid[slotIndex] = paramId;
    commitGrid(nextGrid);
    setAddingAtIndex(null);
  };

  const onCommitParam = (paramId: number, valueNorm: number) => {
    parameterStore.update(`${id}:${paramId}`, valueNorm);
    data.onSetParam?.(id, paramId, valueNorm);
  };

  return (
    <div
      className={`node-card edit-plugin-card w-[400px] flex flex-col select-none relative transition-colors duration-200 ${
        nodeEntering ? "node-entering" : ""
      } ${
        data.configureMode
          ? "border-[#ff6600]/50"
          : ""
      }`}
      onAnimationEnd={onNodeAnimationEnd}
      role="group"
      aria-label={accessibleNodeLabel(data)}
      onFocusCapture={selectFocusedNode}
      data-edit-plugin-card
    >
      {data.midiCapabilities?.status === "ready" && data.midiCapabilities.accepts_midi === true && (
        <>
          <Handle
            id="in-midi"
            type="target"
            position={Position.Left}
            className={`${MIDI_PORT_ANCHOR_CLASS} !h-3 !w-0`}
            style={{ left: `${DETAILED_MIDI_INPUT_HANDLE_LEFT}px`, top: "calc(50% - 6px)", transform: "none" }}
            data-edit-plugin-midi-port
            aria-label="MIDI input"
          >
            <MidiPortVisual anchorAtLeftTip side="left" />
          </Handle>
          {!data.configureMode && (
            <span
              className="pointer-events-none absolute left-2 top-1/2 z-10 -translate-y-1/2 font-mono text-[9px] tracking-[0.08em] text-[#ff9f43]"
              data-edit-plugin-midi-label
              aria-hidden="true"
            >
              MIDI
            </span>
          )}
        </>
      )}
      <div className="edit-plugin-layout" data-node-detail data-edit-plugin-layout>
        {addingAtIndex !== null && data.configureMode && (
          <div className="fixed inset-0 z-40 nodrag" onClick={() => { setAddingAtIndex(null); setSearchQuery(""); }} />
        )}

      <div
        className="node-header edit-plugin-header flex items-center gap-3 px-3 py-2 border-b border-[#e5e5e5]/10 bg-[#0a090d] cursor-grab active:cursor-grabbing"
        data-edit-plugin-header
      >
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <div
            className="te-led w-3 h-3 rounded-none flex-shrink-0"
            style={ledStyle}
            aria-label={isMuted ? "Muted" : isBypassed ? "Bypassed" : isRouted ? "Active" : "Disconnected"}
          />
          <EditableNodeLabel label={data.label} nodeId={id} selected={!!selected} commandRename onRename={(label) => data.onRename?.(id, label)} />
          {data.midiCapabilities?.status === "pending" && (
            <span className="shrink-0 font-mono text-[9px] text-[#b2b2b2]">[ midi pending ]</span>
          )}
          {data.midiCapabilities?.status === "error" && (
            <span className="shrink-0 font-mono text-[9px] text-[#ef4444]" title={data.midiCapabilities.error}>[ midi error ]</span>
          )}
        </div>

        <div className="flex shrink-0 items-center justify-end gap-2.5 nodrag">
          {/* Flat bypass icon — no background chrome, just hover color */}
          <button
            onClick={() => data.onToggleBypass?.(id)}
            className={`font-mono text-[13px] tracking-[0.08em] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
              isBypassed
                ? "text-[#ff6600]"
                : "text-[#f5f5f5] hover:text-[#ff6600]"
            }`}
            title="bypass"
            aria-label={isBypassed ? "Unbypass" : "Bypass"}
          >
            [ b ]
          </button>

          {/* Flat mute icon — mirrors the bypass button */}
          <button
            onClick={() => data.onToggleMute?.(id)}
            className={`font-mono text-[13px] tracking-[0.08em] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
              isMuted
                ? "text-[#9ca3af]"
                : "text-[#f5f5f5] hover:text-[#ff6600]"
            }`}
            title="mute"
            aria-label={isMuted ? "Unmute" : "Mute"}
          >
            [ m ]
          </button>

          {/* Compact GUI toggle for the single-row plugin header. */}
          <button
            onClick={() => {
              if (data.editorOpen) {
                data.onCloseEditor?.(id);
              } else {
                data.onOpenEditor?.(id, data.label);
              }
            }}
            className={`font-mono text-[13px] tracking-[0.08em] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
              data.editorOpen ? "text-[#00ff66]" : "text-[#b2b2b2] hover:text-[#f5f5f5]"
            }`}
            title={data.editorOpen ? "Close GUI" : "Open GUI"}
            aria-label={data.editorOpen ? "Close GUI" : "Open GUI"}
          >
            [ gui ]
          </button>

          <button
            onClick={() => data.onDelete?.(id)}
            className="font-mono text-[13px] tracking-[0.08em] text-[#b2b2b2] hover:text-[#ef4444] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Delete Plugin"
            aria-label="Delete Plugin"
          >
            [ × ]
          </button>
        </div>
      </div>

      {/* Body (~140px) */}
      <div className="edit-plugin-body flex flex-col" data-edit-plugin-body>
        <div className="grid grid-cols-2 gap-x-4 gap-y-3 p-4 place-items-center">
          {gridSlots.slice(0, visibleSlotCount).map((slot, index) => {
            if (slot) {
              return (
                  <div
                    key={`slot-${index}-${slot.id}`}
                    draggable={data.configureMode}
                    onDragStart={(e) => handleDragStart(e, index)}
                    onDragEnd={handleDragEnd}
                    onDragOver={handleDragOver}
                    onDrop={(e) => handleDrop(e, index)}
                    className={`w-full h-[104px] flex flex-col items-center justify-center transition-[border-color,background-color,opacity] duration-150 relative nodrag ${
                      data.configureMode 
                        ? "border border-dashed border-[#e5e5e5]/15 rounded-none bg-[#0a090d]/50 hover:border-[#ff6600]/50 cursor-grab active:cursor-grabbing" 
                        : ""
                    } ${
                      draggedIndex === index && data.configureMode ? "opacity-30" : ""
                    }`}
                  >
                    {data.configureMode && (
                      <button
                        onClick={(e) => {
                          e.stopPropagation();
                          handleRemove(index);
                        }}
                        className="absolute top-1 right-1 font-mono text-[13px] text-[#b2b2b2] hover:text-[#ef4444] bg-[#0a090d] transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                        title="Remove Parameter"
                      >
                        [ × ]
                      </button>
                    )}
                    <ParamWidget
                      nodeId={id}
                      param={slot}
                      onCommit={(v) => onCommitParam(slot.id, v)}
                    />
                  </div>
              );
            } else {
              return (
                <div
                  key={`slot-${index}-empty`}
                  draggable={data.configureMode}
                  onDragStart={(e) => handleDragStart(e, index)}
                  onDragEnd={handleDragEnd}
                  onDragOver={handleDragOver}
                  onDrop={(e) => handleDrop(e, index)}
                  onClick={data.configureMode ? () => {
                    if (addingAtIndex !== index) {
                      setSearchQuery("");
                      setAddingAtIndex(index);
                    }
                  } : undefined}
                  className={`w-full h-[104px] flex flex-col items-center justify-center rounded-none transition-[border-color,background-color,opacity] duration-150 nodrag relative ${
                    data.configureMode
                      ? "border border-dashed border-[#ff6600] bg-[#ff6600]/5 hover:bg-[#ff6600]/10 cursor-pointer text-[#ff6600]"
                      : "invisible"
                  } ${
                    draggedIndex === index && data.configureMode ? "opacity-30" : ""
                  }`}
                  title={data.configureMode ? "Empty Parameter Slot" : undefined}
                >
                  {data.configureMode && <>
                    <span className="font-mono text-[13px] leading-none pointer-events-none">[ + ]</span>
                    <span className="text-[11px] font-mono mt-1 lowercase tracking-[0.08em] pointer-events-none">add</span>
                  </>}
                  
                  {addingAtIndex === index && (
                    <div className="absolute top-full left-1/2 -translate-x-1/2 mt-2 w-48 max-h-64 flex flex-col bg-[#0a090d] border border-[#e5e5e5]/15 rounded-none z-50 py-1 cursor-default">
                      <div className="px-2 pb-1 border-b border-[#e5e5e5]/10">
                        <input
                          autoFocus
                          className="w-full bg-[#0f0e12] text-[#f5f5f5] font-mono text-[13px] tracking-[0.08em] px-2 py-1 rounded-none outline-none border border-transparent focus:border-[#ff6600]"
                          placeholder="search params..."
                          value={searchQuery}
                          onChange={(e) => { setSearchQuery(e.target.value); }}
                          onClick={(e) => { e.stopPropagation(); }}
                        />
                      </div>
                      <div className="overflow-y-auto flex-1 flex flex-col pt-1">
                        {(() => {
                           const filtered = availableParams.filter(p => p.title.toLowerCase().includes(searchQuery.toLowerCase()));
                           if (filtered.length === 0) return <div className="px-3 py-2 text-[11px] text-[#b2b2b2] font-mono text-center lowercase">no matches</div>;
                           // Limit rendering to 100 items to keep the DOM snappy, user can type to narrow down
                            return filtered.slice(0, 100).map(p => (
                              <button
                                key={p.id}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  handleAddParam(index, p.id);
                                  setSearchQuery("");
                                }}
                                className="px-3 py-1.5 text-left text-[13px] font-mono text-[#b2b2b2] hover:bg-[#ff6600]/10 hover:text-[#f5f5f5] transition-colors truncate flex-shrink-0 lowercase tracking-[0.08em] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                                title={p.title}
                              >
                                {p.title.toLowerCase()}
                              </button>
                            ))
                        })()}
                      </div>
                    </div>
                  )}
                </div>
              );
            }
          })}
        </div>
      </div>

      {/* Footer (32px) — 3 sections: pagination | cfg (centered) | sample count.
         px-8 (32px) padding clears the absolutely-positioned "in"/"out" port labels. */}
      <div
        className="edit-plugin-footer relative h-[32px] flex items-center justify-between px-8 border-t border-[#e5e5e5]/10 bg-[#0a090d]"
        data-plugin-footer
        data-edit-plugin-footer
      >
        {/* Each handle owns an inward hit area while its visible jack is
            centered on React Flow's side endpoint at the footer boundary. */}
        <Handle
          id="in-stereo"
          type="target"
          position={Position.Left}
          className={PLUGIN_FOOTER_PORT_CLASS}
          style={{ left: 0, top: "50%", transform: "translateY(-50%)" }}
        >
          <PluginFooterJack side="left" />
        </Handle>
        <div className="pointer-events-none absolute left-[10px] top-1/2 -translate-y-1/2 font-mono text-[11px] lowercase tracking-[0.1em] text-[#b2b2b2]">
          in
        </div>

        <Handle
          id="out-stereo"
          type="source"
          position={Position.Right}
          className={PLUGIN_FOOTER_PORT_CLASS}
          style={{ right: 0, top: "50%", transform: "translateY(-50%)" }}
        >
          <PluginFooterJack side="right" />
        </Handle>
        <div
          className="pointer-events-none absolute right-[10px] top-1/2 -translate-y-1/2 font-mono text-[11px] lowercase tracking-[0.1em] text-[#b2b2b2]"
          data-plugin-output-label
        >
          out
        </div>

        {/* Left: Page selector + add page */}
        <div className="flex justify-start shrink-0">
          {(totalPages > 1 || data.configureMode) && (
            <div className="flex items-center gap-1.5 text-[#b2b2b2] whitespace-nowrap nodrag">
              {totalPages > 1 && (
                <>
                  <button
                    onClick={() => {
                      if (currentPage > 0) {
                        data.onPageChange?.(id, currentPage - 1);
                      }
                    }}
                    disabled={currentPage === 0}
                    className="font-mono text-[13px] tracking-[0.08em] text-[#b2b2b2] hover:text-[#f5f5f5] disabled:opacity-30 disabled:pointer-events-none cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                    title="Previous Page"
                  >
                    ◀
                  </button>
                  <span className="font-mono text-[13px] tracking-[0.08em] select-none text-[#b2b2b2] whitespace-nowrap">
                    <span className="text-[#ff6600] font-semibold">{currentPage + 1}</span>/{totalPages}
                  </span>
                  <button
                    onClick={() => {
                      if (currentPage < totalPages - 1) {
                        data.onPageChange?.(id, currentPage + 1);
                      }
                    }}
                    disabled={currentPage === totalPages - 1}
                    className="font-mono text-[13px] tracking-[0.08em] text-[#b2b2b2] hover:text-[#f5f5f5] disabled:opacity-30 disabled:pointer-events-none cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                    title="Next Page"
                  >
                    ▶
                  </button>
                </>
              )}
              {totalPages === 1 && data.configureMode && (
                <span className="font-mono text-[13px] tracking-[0.08em] select-none text-[#b2b2b2] whitespace-nowrap">
                  <span className="text-[#ff6600] font-semibold">1</span>/1
                </span>
              )}
              {data.configureMode && (
                <button
                  onClick={() => data.onAddParamPage?.(id)}
                  className="font-mono text-[13px] tracking-[0.08em] text-[#b2b2b2] hover:text-[#ff6600] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                  title="Add Page"
                  aria-label="Add parameter page"
                >
                  [ + ]
                </button>
              )}
            </div>
          )}
        </div>

        {/* Center against the full footer, independent of asymmetric side controls. */}
        <div className="absolute left-1/2 top-1/2 flex -translate-x-1/2 -translate-y-1/2 justify-center nodrag">
          <button
            onClick={() => data.onToggleConfigure?.(id)}
            data-plugin-configure-button
            className={`font-mono text-[13px] tracking-[0.08em] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
              data.configureMode
                ? "text-[#ff6600]"
                : "text-[#b2b2b2] hover:text-[#f5f5f5]"
            }`}
          >
            {data.configureMode ? "[ done ]" : "[ cfg ]"}
          </button>
        </div>

        {/* Right: sample latency */}
        <div className="flex justify-end shrink-0">
          {data.latency !== undefined && data.latency > 0 && (
            <span
              className="edit-plugin-latency font-mono text-[11px] tracking-[0.08em] text-[#b2b2b2] select-none whitespace-nowrap"
              data-plugin-latency
            >
              {data.latency} smp
            </span>
          )}
        </div>
      </div>

      </div>
    </div>
  );
}

export const nodeTypes = { patch: PatchNode };
