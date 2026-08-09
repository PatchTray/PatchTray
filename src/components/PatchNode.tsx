import { memo, useCallback, useEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { Handle, Position, useStoreApi, useUpdateNodeInternals, type Node, type NodeProps } from "@xyflow/react";

import type { PatchNodeData, ParamDescriptor } from "../types";
import { MAX_CURATED_PARAMS, MAX_PARAM_PAGES, PARAM_GRID_SLOTS } from "../types";
import {
  GRAPH_RENAME_SELECTED_EVENT,
  type GraphRenameSelectedEventDetail,
} from "../app/graphCommands";
import { requestPluginParams } from "../app/pluginParamRequests";
import { usePluginParamDiscoveryState } from "../stores/pluginParamDiscoveryStore";
import {
  clampParamPage,
  filterEligibleNodeParams,
  getParamPageGrid,
  normalizeParamPages,
  prioritizeCommonNodeParams,
  resolveTotalParamPages,
} from "../utils/graphUtils";

import { ParamWidget } from "./controls/ParamWidget";
import { useMidiActivityPulse } from "./useMidiActivityPulse";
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
/* The MIDI-out anchor hangs off the "out" label rather than the card, so
   it inherits the label's vertical centre. Clearing the card's 1px border plus
   the body's 12px px-3 padding puts the diamond's centre back on the card's
   right edge, with its right tip on React Flow's endpoint. */
const DETAILED_MIDI_OUTPUT_HANDLE_RIGHT =
  -1 - 12 - DETAILED_MIDI_PORT_TIP_RADIUS;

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

/** The diamond is a square rotated 45°, so its tips overhang the span by
    `halfSize * (√2 - 1)`. `anchorAtTip` insets the span by exactly that much,
    which lands the near tip — left tip on a left port, right tip on a right
    one — on the zero-width handle React Flow measures for edge endpoints. */
function MidiPortVisual({
  anchorAtTip = false,
  overview = false,
  side,
}: {
  anchorAtTip?: boolean;
  overview?: boolean;
  side: "left" | "right";
}) {
  const halfSize = overview ? 8 : 6;
  const inset = anchorAtTip ? halfSize * (Math.SQRT2 - 1) : -halfSize;
  return (
    <span
      data-midi-port-visual
      aria-hidden="true"
      className={`${MIDI_PORT_CLASS} ${anchorAtTip ? "pointer-events-auto" : "pointer-events-none"} absolute top-0 block group-hover:!bg-[#ff9f43] ${
        overview ? "!h-4 !w-4" : ""
      }`}
      style={side === "left" ? { left: `${inset}px` } : { right: `${inset}px` }}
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
  const receiving = useMidiActivityPulse(data.midiActivity);
  const overflow = data.midiActivity?.overflow_count ?? 0;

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
        <footer
          className="semantic-node-footer semantic-node-activity"
          data-midi-activity={receiving ? "receiving" : "idle"}
        >
          <span
            className={`semantic-node-activity-led ${receiving ? "te-midi-led-live" : "te-midi-led"}`}
            aria-hidden="true"
          />
          {receiving ? "receiving" : "no midi"}
          {overflow > 0 && <span className="semantic-node-activity-alert">· dropped {overflow}</span>}
        </footer>
      )}
    </div>
  );
}

function PatchNodeInner(props: NodeProps<Node<PatchNodeData>>) {
  const { tier } = useGraphZoom();
  return tier === "overview" ? <OverviewPatchNode {...props} /> : <DetailedPatchNode {...props} />;
}

/**
 * React Flow recreates the dragged node object on every pointer move — new
 * position, dragging, zIndex, absolute coordinates, measured dimensions — but
 * this component only consumes `id`, `data`, and `selected`. React Flow's
 * node wrapper owns transform/position, so a position-blind comparator keeps
 * the whole node subtree (including catalog-scaled parameter grids) out of
 * per-move rerenders. `data` is immutable and replaced wholesale on any
 * meaningful state change, so reference equality is sufficient. Context
 * changes from useGraphZoom still rerender normally: memo only gates prop
 * changes, never context updates.
 */
export const PatchNode = memo(PatchNodeInner, (prev, next) =>
  prev.id === next.id &&
  prev.data === next.data &&
  prev.selected === next.selected,
);

/** Ranked suggestions shown when the add/replace popover opens unfiltered. */
const PARAM_POPOVER_SUGGESTION_LIMIT = 12;
/** Matching rows shown for a nonempty query (type to narrow further). */
const PARAM_POPOVER_QUERY_LIMIT = 50;

/**
 * Add/replace parameter popover anchored under a grid slot. Searches every
 * eligible descriptor — including non-curated params the auto pages omit —
 * ranked by the shared curated-first ordering.
 *
 * Keyboard model: the input owns focus (combobox + listbox/option semantics,
 * `aria-activedescendant` tracking); ArrowUp/ArrowDown move the highlighted
 * row, Enter picks the highlighted (or top) row, Escape closes and returns
 * focus to the slot that opened the popover.
 */
function ParamSearchPopover({
  listboxId,
  searchable,
  totalCount,
  onPick,
  onClose,
}: {
  listboxId: string;
  /** Unassigned eligible descriptors, already in curated-first rank order. */
  searchable: ParamDescriptor[];
  /** Eligible descriptor count, for the large-catalog placeholder. */
  totalCount: number;
  onPick: (param: ParamDescriptor) => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const [highlightIndex, setHighlightIndex] = useState(0);
  const listRef = useRef<HTMLDivElement>(null);

  const trimmedQuery = query.trim().toLowerCase();
  const results = useMemo(() => {
    const pool = trimmedQuery
      ? searchable.filter((param) => param.title.toLowerCase().includes(trimmedQuery))
      : searchable;
    return pool.slice(0, trimmedQuery ? PARAM_POPOVER_QUERY_LIMIT : PARAM_POPOVER_SUGGESTION_LIMIT);
  }, [searchable, trimmedQuery]);

  useEffect(() => {
    setHighlightIndex(0);
  }, [trimmedQuery]);

  useEffect(() => {
    listRef.current
      ?.querySelector<HTMLElement>('[data-highlighted="true"]')
      ?.scrollIntoView({ block: "nearest" });
  }, [highlightIndex, results]);

  const highlighted = results[highlightIndex] ?? results[0];

  return (
    <div
      role="dialog"
      aria-label="add parameter"
      className="absolute top-full left-1/2 -translate-x-1/2 mt-2 w-48 max-h-64 flex flex-col bg-[#0a090d] border border-[#e5e5e5]/15 rounded-none z-50 py-1 cursor-default"
      onClick={(event) => { event.stopPropagation(); }}
      onPointerDown={(event) => { event.stopPropagation(); }}
      onKeyDown={(event) => { event.stopPropagation(); }}
    >
      <div className="px-2 pb-1 border-b border-[#e5e5e5]/10">
        <input
          autoFocus
          role="combobox"
          aria-expanded="true"
          aria-controls={listboxId}
          aria-activedescendant={highlighted ? `${listboxId}-opt-${highlighted.id}` : undefined}
          aria-label="search parameters"
          className="w-full bg-[#0f0e12] text-[#f5f5f5] font-mono text-[13px] tracking-[0.08em] px-2 py-1 rounded-none outline-none border border-transparent focus:border-[#ff6600]"
          placeholder={
            totalCount > PARAM_POPOVER_SUGGESTION_LIMIT
              ? `search ${totalCount} parameters…`
              : "search params…"
          }
          value={query}
          spellCheck={false}
          onChange={(event) => { setQuery(event.target.value); }}
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.preventDefault();
              onClose();
            } else if (event.key === "ArrowDown") {
              event.preventDefault();
              setHighlightIndex((index) => Math.min(index + 1, Math.max(0, results.length - 1)));
            } else if (event.key === "ArrowUp") {
              event.preventDefault();
              setHighlightIndex((index) => Math.max(0, index - 1));
            } else if (event.key === "Enter") {
              event.preventDefault();
              if (highlighted) onPick(highlighted);
            }
          }}
        />
      </div>
      <div
        ref={listRef}
        role="listbox"
        id={listboxId}
        aria-label="parameter suggestions"
        className="overflow-y-auto flex-1 flex flex-col pt-1"
      >
        {results.length === 0 ? (
          <div className="px-3 py-2 text-[11px] text-[#b2b2b2] font-mono text-center lowercase">no matches</div>
        ) : (
          results.map((param, index) => (
            <div
              key={param.id}
              id={`${listboxId}-opt-${param.id}`}
              role="option"
              aria-selected={index === highlightIndex}
              data-highlighted={index === highlightIndex ? "true" : undefined}
              onMouseMove={() => { setHighlightIndex(index); }}
              onClick={() => { onPick(param); }}
              className={`px-3 py-1.5 text-left text-[13px] font-mono transition-colors truncate flex-shrink-0 lowercase tracking-[0.08em] cursor-pointer ${
                index === highlightIndex
                  ? "bg-[#ff6600]/10 text-[#f5f5f5]"
                  : "text-[#b2b2b2] hover:bg-[#ff6600]/10 hover:text-[#f5f5f5]"
              }`}
              title={param.title}
            >
              {param.title.toLowerCase()}
            </div>
          ))
        )}
      </div>
    </div>
  );
}

/** Presentation states of the grid-area discovery indicator. */
type ParamDiscoveryPresentation = "pending" | "error" | "empty" | "idle";

/**
 * Grid-area status shown while the plugin's descriptor catalog is absent.
 * It occupies exactly one slot row — the same footprint as the minimal empty
 * grid — so it introduces no layout shift when the catalog lands, and it is
 * pointer-transparent (except the error retry) so the card stays draggable
 * and nothing about the node is blocked or dimmed. Rendered only when no
 * descriptor exists; live controls are never overlaid.
 */
function ParamDiscoveryBlock({
  presentation,
  error,
  nodeLabel,
  onRetry,
}: {
  presentation: ParamDiscoveryPresentation;
  error?: string;
  nodeLabel: string;
  onRetry: () => void;
}) {
  return (
    <div
      className="pointer-events-none col-span-2 flex h-[104px] w-full items-center justify-center"
      data-param-discovery={presentation}
      role={presentation === "error" ? "alert" : "status"}
    >
      {presentation === "pending" && (
        <span className="flex items-center gap-2 font-mono text-[11px] lowercase tracking-[0.08em] text-[#b2b2b2]">
          <span className="te-discovery-pulse h-1.5 w-1.5 rounded-none bg-[#ff6600]" aria-hidden="true" />
          discovering parameters…
        </span>
      )}
      {presentation === "error" && (
        <span className="flex items-center gap-2 font-mono text-[11px] lowercase tracking-[0.08em]">
          <span className="text-[#ef4444]" title={error}>parameter discovery failed</span>
          <button
            type="button"
            onClick={(event) => {
              event.stopPropagation();
              onRetry();
            }}
            className="pointer-events-auto nodrag cursor-pointer text-[#ff9f43] transition-colors hover:text-[#f5f5f5] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Retry parameter discovery"
            aria-label={`retry parameter discovery for ${nodeLabel}`}
          >
            [ retry ]
          </button>
        </span>
      )}
      {presentation === "empty" && (
        <span className="font-mono text-[11px] lowercase tracking-[0.08em] text-[#b2b2b2]">
          no parameters discovered
        </span>
      )}
      {presentation === "idle" && (
        <span className="font-mono text-[11px] lowercase tracking-[0.08em] text-[#b2b2b2]">
          no parameters yet
        </span>
      )}
    </div>
  );
}

function PluginLoadFailureBlock({
  status,
  message,
}: {
  status: "error" | "quarantined";
  message: string;
}) {
  return (
    <div
      className="pointer-events-none col-span-2 flex h-[104px] w-full items-center justify-center"
      data-plugin-load={status}
      role="alert"
      title={message}
    >
      <span className="flex max-w-[320px] items-center gap-2 text-center font-mono text-[11px] lowercase tracking-[0.08em] text-[#ef4444]">
        {status === "quarantined" ? "plugin quarantined — enable and retry from the node menu" : "plugin load failed — retry from the node menu"}
      </span>
    </div>
  );
}

function DetailedPatchNode({ id, data, selected }: NodeProps<Node<PatchNodeData>>) {
  const isInput = data.type === "input";
  const isOutput = data.type === "output";
  const isMidiInput = data.type === "midi_input";
  const updateNodeInternals = useUpdateNodeInternals();
  const { selectNode } = useGraphZoom();
  // Hoisted above the `isMidiInput` branch below so hook order stays stable
  // across node types; it idles at `false` for everything but MIDI inputs.
  const receiving = useMidiActivityPulse(data.midiActivity);
  const selectFocusedNode = () => {
    selectNode(id);
  };

  // The node-card aria label is derived purely from `data`, which is
  // immutable and replaced wholesale on meaningful state changes. Compute it
  // once per data change and share it across every render branch below.
  const cardLabel = useMemo(() => accessibleNodeLabel(data), [data]);

  // Async parameter-discovery lifecycle for this node (idle → pending →
  // ready | error). The store lives outside node data, so a transition
  // re-renders only this node — and only while the catalog is absent does it
  // affect what the parameter grid renders.
  const paramDiscovery = usePluginParamDiscoveryState(id);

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
  /** Assigned param IDs whose targeted hydration request was rejected. */
  const [failedParamIds, setFailedParamIds] = useState<ReadonlySet<number>>(() => new Set());
  const { entering: nodeEntering, onAnimationEnd: onNodeAnimationEnd } = useNodeEntrance();

  /** The element that opened the add/replace popover; Escape returns focus here. */
  const popoverOriginRef = useRef<HTMLElement | null>(null);
  /** Assigned IDs this node already asked the engine to deep-hydrate. */
  const hydrationRequestedRef = useRef<Set<number>>(new Set());

  // Descriptor-driven parameter pipeline. The engine-event lane keeps
  // `data.params` referentially stable across value-only updates (live values
  // flow through parameterStore), so keying these memos on descriptor
  // identity recomputes them only on real descriptor events — never per
  // knob move.
  const paramsById = useMemo(() => {
    const map = new Map<number, ParamDescriptor>();
    for (const param of data.params ?? []) map.set(param.id, param);
    return map;
  }, [data.params]);

  // Eligible params via shared helper (must match App addParamPage counts),
  // in the shared curated-first ordering.
  const orderedParams = useMemo(
    () => prioritizeCommonNodeParams(filterEligibleNodeParams(data.params)),
    [data.params],
  );
  const eligibleCount = orderedParams.length;

  // User pageCount (when set) floors total pages above pure param-derived count;
  // the shared helper enforces the hard five-page cap.
  const totalPages = resolveTotalParamPages(eligibleCount, data.pageCount);
  // Clamp restored/out-of-range currentPage (e.g. 4/1 after pageCount shrink).
  const currentPage = clampParamPage(data.currentPage, totalPages);

  // Canonical page-aware map (legacy flat paramGrid → page 0).
  const paramPages = useMemo(
    () => normalizeParamPages(data.paramPages, data.paramGrid),
    [data.paramPages, data.paramGrid],
  );
  const pageGrid = useMemo(
    () => getParamPageGrid(paramPages, currentPage),
    [paramPages, currentPage],
  );
  // null page → auto; explicit grid (incl. all -1) → configured/cleared, not auto.
  const isPageConfigured = pageGrid !== null;

  // Auto-populated baseline for the current page when user hasn't configured it.
  const autoPageParams = useMemo(
    () => orderedParams.slice(
      currentPage * PARAM_GRID_SLOTS,
      currentPage * PARAM_GRID_SLOTS + PARAM_GRID_SLOTS,
    ),
    [orderedParams, currentPage],
  );

  const currentGrid = useMemo(() => {
    if (pageGrid) return pageGrid;
    const ids: number[] = Array(PARAM_GRID_SLOTS).fill(-1);
    for (let i = 0; i < PARAM_GRID_SLOTS; i += 1) {
      const param = autoPageParams[i];
      if (param) ids[i] = param.id;
    }
    return ids;
  }, [pageGrid, autoPageParams]);

  const gridSlots = useMemo(() => {
    const slots: (ParamDescriptor | null)[] = Array(PARAM_GRID_SLOTS).fill(null);
    for (let i = 0; i < PARAM_GRID_SLOTS; i += 1) {
      const paramId = currentGrid[i];
      if (paramId !== -1) slots[i] = paramsById.get(paramId) ?? null;
    }
    return slots;
  }, [currentGrid, paramsById]);

  // In normal mode, keep the grid's leading empty slots (they preserve the
  // user's column/row placement) but remove empty rows after the last active
  // slot. Configuration mode intentionally shows the complete grid so every
  // slot remains available for editing. The calculation is row-based and does
  // not depend on which column contains the last active parameter.
  const visibleSlotCount = useMemo(() => {
    if (data.configureMode) return PARAM_GRID_SLOTS;
    const lastActiveRow = gridSlots.reduce((lastRow, slot, index) => {
      return slot ? Math.max(lastRow, Math.floor(index / 2)) : lastRow;
    }, -1);
    return Math.max(2, (lastActiveRow + 1) * 2);
  }, [data.configureMode, gridSlots]);

  // A parameter may only be assigned once across the entire node, not once
  // per page. Include both explicitly configured pages and auto-populated
  // pages so the add-parameter menu cannot create cross-page duplicates.
  const assignedParamIds = useMemo(() => {
    const assigned = new Set<number>();
    for (let page = 0; page < totalPages; page += 1) {
      const configuredPage = getParamPageGrid(paramPages, page);
      if (configuredPage !== null) {
        for (const paramId of configuredPage) {
          if (paramId !== -1) assigned.add(paramId);
        }
        continue;
      }
      const autoParams = orderedParams.slice(
        page * PARAM_GRID_SLOTS,
        page * PARAM_GRID_SLOTS + PARAM_GRID_SLOTS,
      );
      for (const param of autoParams) assigned.add(param.id);
    }
    return assigned;
  }, [totalPages, paramPages, orderedParams]);

  // Popover source: every eligible descriptor not assigned anywhere, in
  // curated-first rank order. Search deliberately includes the non-curated
  // params the auto pages omit once the curated cap is reached.
  const searchableParams = useMemo(
    () => orderedParams.filter((param) => !assignedParamIds.has(param.id)),
    [orderedParams, assignedParamIds],
  );

  const allSlotsUsed = assignedParamIds.size >= MAX_CURATED_PARAMS;

  // What actually renders in the grid (occupancy + visible rows), used as the
  // geometry trigger for handle re-measurement — never live descriptor values.
  const slotSignature = useMemo(() => {
    const slotIds = gridSlots.map((slot) => slot?.id ?? -1).join(",");
    return `${visibleSlotCount}|${slotIds}`;
  }, [gridSlots, visibleSlotCount]);

  // Hydrate parameter store with current values from descriptors. Value-only
  // updates must never re-walk the list: the key covers stable descriptor
  // metadata (IDs + deep-hydration flags) and changes only on descriptor
  // events, so this stays an initial-hydration step.
  const paramsHydrationKey = useMemo(() => {
    if (!data.params) return "";
    return data.params.map((param) => `${param.id}${param.isHydrated ? "h" : ""}`).join("|");
  }, [data.params]);

  useEffect(() => {
    if (!data.params) return;
    for (const param of data.params) {
      parameterStore.hydrate(`${id}:${param.id}`, param.currentValueNormalized);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- gated by metadata key, not array identity
  }, [id, paramsHydrationKey]);

  // Cancel any in-flight drag and close the popover when the grid context
  // (mode, page, assignments) changes under the gesture.
  useEffect(() => {
    setDraggedIndex(null);
    setAddingAtIndex(null);
  }, [data.configureMode, currentPage, paramPages, currentGrid]);

  // Assigned slots whose descriptors are still partial get one targeted
  // hydration request (e.g. a restored layout referencing params the
  // lightweight discovery pass has not detailed yet), so configured grids do
  // not stall on placeholders. requestPluginParams dedupes per node.
  useEffect(() => {
    const missing = currentGrid.filter((paramId) => {
      if (paramId === -1 || hydrationRequestedRef.current.has(paramId)) return false;
      const descriptor = paramsById.get(paramId);
      return !!descriptor && !descriptor.isHydrated;
    });
    if (missing.length === 0) return;
    for (const paramId of missing) hydrationRequestedRef.current.add(paramId);
    void requestPluginParams(id, missing).catch(() => {
      for (const paramId of missing) hydrationRequestedRef.current.delete(paramId);
      setFailedParamIds((current) => {
        const next = new Set(current);
        for (const paramId of missing) next.add(paramId);
        return next;
      });
    });
  }, [id, currentGrid, paramsById]);

  // Native discovery runs after the accepting invoke has resolved. Its typed
  // async failure therefore arrives through the lifecycle store, not the
  // Promise catch above. Convert every partial slot owned by that failed job
  // into a retry state and release local in-flight markers.
  useEffect(() => {
    if (paramDiscovery.status !== "error" || hydrationRequestedRef.current.size === 0) return;
    const failed: number[] = [];
    for (const paramId of Array.from(hydrationRequestedRef.current)) {
      const descriptor = paramsById.get(paramId);
      if (assignedParamIds.has(paramId) && descriptor && !descriptor.isHydrated) {
        failed.push(paramId);
      }
      hydrationRequestedRef.current.delete(paramId);
    }
    if (failed.length === 0) return;
    setFailedParamIds((current) => {
      const next = new Set(current);
      for (const paramId of failed) next.add(paramId);
      return next;
    });
  }, [paramDiscovery.status, assignedParamIds, paramsById]);

  // Local request markers are scoped to an assignment and its current
  // descriptor. Successful hydration, removal, and catalog invalidation all
  // make that bookkeeping obsolete; clearing it permits a replacement plugin
  // that reuses the same partial ParamID to issue a fresh request.
  useEffect(() => {
    for (const paramId of Array.from(hydrationRequestedRef.current)) {
      const descriptor = paramsById.get(paramId);
      if (!assignedParamIds.has(paramId) || !descriptor || descriptor.isHydrated) {
        hydrationRequestedRef.current.delete(paramId);
      }
    }
  }, [assignedParamIds, paramsById]);

  // Drop failure markers once the slot is emptied, the id leaves the node, or
  // a retry lands (descriptor becomes hydrated).
  useEffect(() => {
    if (failedParamIds.size === 0) return;
    let changed = false;
    const next = new Set<number>();
    for (const paramId of failedParamIds) {
      const descriptor = paramsById.get(paramId);
      const stillFailed =
        assignedParamIds.has(paramId) && descriptor != null && !descriptor.isHydrated;
      if (stillFailed) next.add(paramId);
      else changed = true;
    }
    if (changed) setFailedParamIds(next);
  }, [failedParamIds, assignedParamIds, paramsById]);

  // Handles are positioned relative to the node's rendered height. Re-measure
  // once on the next frame — and only for geometry/membership inputs (page,
  // configure, collapsed, rendered slot signature, MIDI capability, channel
  // membership) — never for live descriptor values.
  useEffect(() => {
    const frame = window.requestAnimationFrame(() => updateNodeInternals(id));
    return () => window.cancelAnimationFrame(frame);
  }, [
    id,
    updateNodeInternals,
    nodeEntering,
    data.collapsed,
    data.configureMode,
    currentPage,
    data.pageCount,
    slotSignature,
    data.selectedChannels,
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
    const overflow = data.midiActivity?.overflow_count ?? 0;
    return (
      <div
        className="node-card relative flex w-[300px] select-none flex-col"
        data-node-kind="midi_input"
        role="group"
        aria-label={cardLabel}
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
            <span className="flex items-center gap-2">
              <span data-midi-source-status={`[ ${status} ]`} className={status === "connected" ? "text-[#00ff66]" : status === "error" ? "text-[#ef4444]" : "text-[#ff9f43]"}>
                [ {status} ]
              </span>
              {data.midiErrorCode && <span className="text-[#ef4444]">{data.midiErrorCode}</span>}
              {/* The receiving light rides the status row rather than owning a
                  section of its own: it answers a follow-up to "connected"
                  ("...and is anything actually coming through?"), and the two
                  are read together. */}
              <span
                className="ml-auto flex items-center gap-1.5 text-[#8f8f94]"
                data-midi-activity={receiving ? "receiving" : "idle"}
              >
                <span
                  className={`h-1.5 w-1.5 ${receiving ? "te-midi-led-live bg-[#ff6600]" : "te-midi-led bg-[#4a4a52]"}`}
                  aria-hidden="true"
                />
                {receiving ? "rx" : "idle"}
              </span>
            </span>
          </div>
          {/* Overflow only means something when it happens: the ring buffer
              filled and queued notes were dropped. A permanent "overflow: 0"
              is noise, so this line stays absent until there is a real loss to
              report. `useEngineEvents` also toasts on the transition. */}
          {overflow > 0 && (
            <p role="alert" data-midi-overflow={overflow} className="text-[#ef4444]">
              dropped {overflow} message{overflow === 1 ? "" : "s"}
            </p>
          )}
          {/* Screen readers get the state change without the visual row. */}
          <span className="sr-only" aria-live="polite" data-midi-activity-text>
            {receiving ? "receiving midi" : "no midi"}
          </span>
          <div className="relative flex items-center justify-between border-t border-[#e5e5e5]/10 pt-2">
            <button
              type="button"
              className="nodrag text-[#b2b2b2] hover:text-[#ff9f43] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
              onClick={() => data.onMidiPanic?.({ kind: "source", identifier: bound?.identifier, node_id: id })}
            >
              [ panic ]
            </button>
            {/* The port hangs off the label so it tracks the label's baseline
                row; the negative right offset walks it back out to the card edge. */}
            <span className="relative flex items-center text-[#f5f5f5]" data-midi-output-label>
              out
              <Handle
                id="out-midi"
                type="source"
                position={Position.Right}
                className={`${MIDI_PORT_ANCHOR_CLASS} !h-3 !w-0`}
                style={{
                  right: `${DETAILED_MIDI_OUTPUT_HANDLE_RIGHT}px`,
                  top: "calc(50% - 6px)",
                  transform: "none",
                }}
                data-midi-output-port
                aria-label="MIDI output"
              >
                <MidiPortVisual anchorAtTip side="right" />
              </Handle>
            </span>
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
        aria-label={cardLabel}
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
        aria-label={cardLabel}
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

  const commitGrid = (nextGrid: number[]) => {
    data.onUpdateParamGrid?.(id, currentPage, nextGrid);
  };

  const openParamPopover = (slotIndex: number, origin: HTMLElement | null) => {
    popoverOriginRef.current = origin;
    setAddingAtIndex(slotIndex);
  };

  const closeParamPopover = () => {
    setAddingAtIndex(null);
    popoverOriginRef.current?.focus();
    popoverOriginRef.current = null;
  };

  /** Ask the engine to deep-hydrate one assigned param; failures stay local. */
  const requestHydration = (paramId: number) => {
    setFailedParamIds((current) => {
      if (!current.has(paramId)) return current;
      const next = new Set(current);
      next.delete(paramId);
      return next;
    });
    hydrationRequestedRef.current.add(paramId);
    void requestPluginParams(id, [paramId]).catch(() => {
      hydrationRequestedRef.current.delete(paramId);
      setFailedParamIds((current) => {
        const next = new Set(current);
        next.add(paramId);
        return next;
      });
    });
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

  // Occupies the slot immediately (even before deep metadata lands), then
  // asks the engine to hydrate partial descriptors; the slot renders a
  // placeholder until the descriptor event completes it.
  const handleAddParam = (slotIndex: number, param: ParamDescriptor) => {
    const nextGrid = [...currentGrid];
    nextGrid[slotIndex] = param.id;
    commitGrid(nextGrid);
    closeParamPopover();
    if (!param.isHydrated) requestHydration(param.id);
  };

  // Per-page reset: only offered for explicitly configured pages; auto pages
  // have nothing to reset. `null` writes the page back to auto-population.
  const handleResetPage = () => {
    data.onUpdateParamGrid?.(id, currentPage, null);
  };

  // Configure-mode status line: explains the curated cap and why no further
  // adds are possible when every slot is occupied.
  const configureNote = allSlotsUsed && addingAtIndex === null
    ? `all ${MAX_CURATED_PARAMS} slots in use — remove one first`
    : eligibleCount > MAX_CURATED_PARAMS
      ? `top ${MAX_CURATED_PARAMS} of ${eligibleCount} shown`
      : "";

  // Discovery indicator: rendered only while the descriptor catalog is absent
  // entirely. Once any descriptor exists, the grid below renders unchanged —
  // even if targeted hydration is still pending or failed — so live controls
  // are never overlaid. `idle` before the first request keeps the card from
  // reading hollow without claiming discovery has started; an empty catalog
  // that already landed reads as the empty state even if the lifecycle store
  // has not been marked ready yet.
  const hasDescriptors = !!data.params && data.params.length > 0;
  const discoveryPresentation: ParamDiscoveryPresentation | null = data.pluginLoadFailure
    ? null
    : hasDescriptors
    ? null
    : paramDiscovery.status === "error"
      ? "error"
      : paramDiscovery.status === "pending"
        ? "pending"
        : paramDiscovery.status === "ready" || data.params
          ? "empty"
          : "idle";

  // Retry re-issues the base catalog request; the request coordinator cleared
  // its in-flight markers on the failure, so this always sends a new invoke
  // and flips the lifecycle back to pending synchronously.
  const retryParamDiscovery = () => {
    void requestPluginParams(id).catch(() => {});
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
      aria-label={cardLabel}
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
            <MidiPortVisual anchorAtTip side="left" />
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
          <div className="fixed inset-0 z-40 nodrag" onClick={closeParamPopover} />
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
          {data.pluginLoadFailure && (
            <span
              className="shrink-0 font-mono text-[9px] text-[#ef4444]"
              title={data.pluginLoadFailure.message}
              data-plugin-load-badge={data.pluginLoadFailure.status}
            >
              {data.pluginLoadFailure.status === "quarantined" ? "[ quarantined ]" : "[ load error ]"}
            </span>
          )}
          {!data.pluginLoadFailure && data.midiCapabilities?.status === "pending" && (
            <span className="shrink-0 font-mono text-[9px] text-[#b2b2b2]">[ midi pending ]</span>
          )}
          {!data.pluginLoadFailure && data.midiCapabilities?.status === "error" && (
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
            disabled={data.pluginLoadFailure != null}
            onClick={() => {
              if (data.pluginLoadFailure) return;
              if (data.editorOpen) {
                data.onCloseEditor?.(id);
              } else {
                data.onOpenEditor?.(id, data.label);
              }
            }}
            className={`font-mono text-[13px] tracking-[0.08em] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] disabled:cursor-not-allowed disabled:opacity-30 ${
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
          {data.pluginLoadFailure && (
            <PluginLoadFailureBlock
              status={data.pluginLoadFailure.status}
              message={data.pluginLoadFailure.message}
            />
          )}
          {discoveryPresentation && (
            <ParamDiscoveryBlock
              presentation={discoveryPresentation}
              error={paramDiscovery.error}
              nodeLabel={data.label}
              onRetry={retryParamDiscovery}
            />
          )}
          {!data.pluginLoadFailure && !discoveryPresentation && gridSlots.slice(0, visibleSlotCount).map((slot, index) => {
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
                      <>
                        {/* Configure-only replacement: opens the same popover
                            for this slot, so an occupied slot never requires a
                            forced remove-then-add two-step. */}
                        <button
                          onClick={(e) => {
                            e.stopPropagation();
                            if (addingAtIndex !== index) {
                              openParamPopover(index, e.currentTarget);
                            }
                          }}
                          className="absolute top-1 left-1 font-mono text-[13px] text-[#b2b2b2] hover:text-[#ff9f43] bg-[#0a090d] transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                          title="Replace Parameter"
                          aria-label={`replace ${slot.title}`}
                        >
                          [ r ]
                        </button>
                        <button
                          onClick={(e) => {
                            e.stopPropagation();
                            handleRemove(index);
                          }}
                          className="absolute top-1 right-1 font-mono text-[13px] text-[#b2b2b2] hover:text-[#ef4444] bg-[#0a090d] transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                          title="Remove Parameter"
                          aria-label={`remove ${slot.title}`}
                        >
                          [ × ]
                        </button>
                      </>
                    )}
                    {slot.isHydrated ? (
                      <ParamWidget
                        nodeId={id}
                        param={slot}
                        onCommit={(v) => onCommitParam(slot.id, v)}
                      />
                    ) : failedParamIds.has(slot.id) ? (
                      // Assignment is preserved; only the metadata request
                      // failed, so offer a local retry instead of a widget on
                      // incomplete metadata.
                      <div
                        className="flex flex-col items-center gap-1 font-mono text-[11px] lowercase tracking-[0.08em] text-[#b2b2b2]"
                        data-param-slot-status="unavailable"
                      >
                        <span>parameter unavailable</span>
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            requestHydration(slot.id);
                          }}
                          className="nodrag text-[#ff9f43] hover:text-[#f5f5f5] transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                          title="Retry loading this parameter"
                          aria-label={`retry loading ${slot.title}`}
                        >
                          [ retry ]
                        </button>
                      </div>
                    ) : (
                      <span
                        className="font-mono text-[11px] lowercase tracking-[0.08em] text-[#b2b2b2]"
                        data-param-slot-status="loading"
                      >
                        loading parameter…
                      </span>
                    )}
                    {addingAtIndex === index && data.configureMode && (
                      <ParamSearchPopover
                        listboxId={`param-popover-${id}-${index}`}
                        searchable={searchableParams}
                        totalCount={eligibleCount}
                        onPick={(param) => handleAddParam(index, param)}
                        onClose={closeParamPopover}
                      />
                    )}
                  </div>
              );
            } else {
              return (
                <div
                  key={`slot-${index}-empty`}
                  draggable={data.configureMode}
                  role={data.configureMode ? "button" : undefined}
                  tabIndex={data.configureMode ? 0 : undefined}
                  aria-label={data.configureMode ? `add parameter to slot ${index + 1}` : undefined}
                  onDragStart={(e) => handleDragStart(e, index)}
                  onDragEnd={handleDragEnd}
                  onDragOver={handleDragOver}
                  onDrop={(e) => handleDrop(e, index)}
                  onClick={data.configureMode ? (e) => {
                    if (addingAtIndex !== index) {
                      openParamPopover(index, e.currentTarget);
                    }
                  } : undefined}
                  onKeyDown={data.configureMode ? (e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      e.stopPropagation();
                      if (addingAtIndex !== index) {
                        openParamPopover(index, e.currentTarget);
                      }
                    }
                  } : undefined}
                  className={`w-full h-[104px] flex flex-col items-center justify-center rounded-none transition-[border-color,background-color,opacity] duration-150 nodrag relative focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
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

                  {addingAtIndex === index && data.configureMode && (
                    <ParamSearchPopover
                      listboxId={`param-popover-${id}-${index}`}
                      searchable={searchableParams}
                      totalCount={eligibleCount}
                      onPick={(param) => handleAddParam(index, param)}
                      onClose={closeParamPopover}
                    />
                  )}
                </div>
              );
            }
          })}
        </div>

        {/* Configure-mode status row: curated-cap note / full-grid explanation
            on the left, per-page reset on the right. Rendered in the body so
            the 32px footer and 400px card width stay untouched. */}
        {data.configureMode && (configureNote !== "" || isPageConfigured) && (
          <div
            className="flex items-center justify-between gap-3 px-4 pb-3 font-mono text-[11px] lowercase tracking-[0.08em] text-[#b2b2b2]"
            data-edit-plugin-status
          >
            <span className="min-w-0 truncate" aria-live="polite">
              {configureNote}
            </span>
            {isPageConfigured && (
              <button
                type="button"
                onClick={handleResetPage}
                className="nodrag shrink-0 text-[#b2b2b2] hover:text-[#ff6600] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                title="Reset this page to the plugin's top parameters"
                aria-label={`reset parameter page ${currentPage + 1} to auto`}
              >
                [ reset ]
              </button>
            )}
          </div>
        )}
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
                    aria-label={`previous parameter page for ${data.label}`}
                  >
                    ◀
                  </button>
                  <span
                    role="status"
                    aria-label={`parameter page ${currentPage + 1} of ${totalPages}`}
                    className="font-mono text-[13px] tracking-[0.08em] select-none text-[#b2b2b2] whitespace-nowrap"
                  >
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
                    aria-label={`next parameter page for ${data.label}`}
                  >
                    ▶
                  </button>
                </>
              )}
              {totalPages === 1 && data.configureMode && (
                <span
                  role="status"
                  aria-label="parameter page 1 of 1"
                  className="font-mono text-[13px] tracking-[0.08em] select-none text-[#b2b2b2] whitespace-nowrap"
                >
                  <span className="text-[#ff6600] font-semibold">1</span>/1
                </span>
              )}
              {data.configureMode && (
                // Stays visible at the five-page cap; only its affordance and
                // copy change so the limit is explained, not hidden.
                <button
                  onClick={() => data.onAddParamPage?.(id)}
                  disabled={totalPages >= MAX_PARAM_PAGES}
                  aria-disabled={totalPages >= MAX_PARAM_PAGES ? "true" : undefined}
                  className="font-mono text-[13px] tracking-[0.08em] text-[#b2b2b2] hover:text-[#ff6600] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] disabled:opacity-30 disabled:pointer-events-none"
                  title={totalPages >= MAX_PARAM_PAGES ? "maximum of 5 pages" : "Add Page"}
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
