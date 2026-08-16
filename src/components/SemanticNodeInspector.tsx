import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Panel, type Edge, type Node } from "@xyflow/react";

import type { ParamDescriptor, PatchNodeData } from "../types";
import { PARAM_GRID_SLOTS } from "../types";
import {
  clampParamPage,
  filterEligibleNodeParams,
  getParamPageGrid,
  normalizeParamPages,
  prioritizeCommonNodeParams,
  resolveTotalParamPages,
} from "../utils/graphUtils";
import { parameterStore } from "../stores/parameterStore";
import { usePluginParamDiscoveryState } from "../stores/pluginParamDiscoveryStore";
import {
  getPluginParamCatalogParams,
  usePluginParamCatalogState,
} from "../stores/pluginParamCatalogStore";
import { requestPluginParams } from "../app/pluginParamRequests";
import { ParamWidget } from "./controls/ParamWidget";
import { MidiLearnTarget } from "./MidiLearnTarget";
import { useMidiActivityPulse } from "./useMidiActivityPulse";
import {
  describeNodeStatus,
  nodeBindingSummary,
  nodeTypeLabel,
  type GraphZoomTier,
} from "./GraphZoomContext";

type SemanticNodeInspectorProps = {
  nodes: Node<PatchNodeData>[];
  edges: Edge[];
  tier: GraphZoomTier;
  onClearSelection: (nodeId: string) => void;
  onConfigureIoNode: (nodeId: string) => void;
};

function inspectorParameterPage(data: PatchNodeData, catalogParams: ParamDescriptor[]): {
  currentPage: number;
  params: ParamDescriptor[];
  totalPages: number;
} {
  const ordered = prioritizeCommonNodeParams(filterEligibleNodeParams(catalogParams));
  const totalPages = resolveTotalParamPages(ordered.length, data.pageCount);
  const currentPage = clampParamPage(data.currentPage, totalPages);
  const pages = normalizeParamPages(data.paramPages, data.paramGrid);
  const configured = getParamPageGrid(pages, currentPage);

  if (configured !== null) {
    return {
      currentPage,
      totalPages,
      params: configured
        .filter((paramId) => paramId !== -1)
        .map((paramId) => catalogParams.find((param) => param.id === paramId))
        .filter((param): param is ParamDescriptor => Boolean(param)),
    };
  }

  return {
    currentPage,
    totalPages,
    params: ordered.slice(
      currentPage * PARAM_GRID_SLOTS,
      currentPage * PARAM_GRID_SLOTS + PARAM_GRID_SLOTS,
    ),
  };
}

function safePartialDescriptor(param: ParamDescriptor): ParamDescriptor {
  if (
    param.isHydrated ||
    param.discreteOptions.length > 0 ||
    (param.widgetType !== "Dropdown" && param.widgetType !== "Segmented")
  ) return param;
  return { ...param, widgetType: param.stepCount === 1 ? "Toggle" : "Knob" };
}

function InspectorAction({
  active = false,
  ariaLabel,
  children,
  danger = false,
  onClick,
}: {
  active?: boolean;
  ariaLabel: string;
  children: string;
  danger?: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      aria-label={ariaLabel}
      onClick={onClick}
      className={`min-h-7 whitespace-nowrap border px-1 py-1 font-mono text-label tracking-[0.04em] outline-none transition-colors focus-visible:ring-2 focus-visible:ring-[#ff6600] focus-visible:ring-offset-1 focus-visible:ring-offset-[#0a090d] ${
        danger
          ? "border-[#ef4444]/30 text-[#ef4444] hover:border-[#ef4444]/60"
          : active
            ? "border-[#ff6600]/60 bg-[#ff6600]/10 text-[#ff6600]"
            : "border-[#e5e5e5]/15 text-[#c9c9c9] hover:border-[#e5e5e5]/35 hover:text-white"
      }`}
    >
      {children}
    </button>
  );
}

function InspectorEditableTitle({
  label,
  nodeId,
  titleId,
  onRename,
}: {
  label: string;
  nodeId: string;
  titleId: string;
  onRename?: (label: string) => void;
}) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(label);
  const inputRef = useRef<HTMLInputElement>(null);
  const ignoreBlurRef = useRef(false);

  useEffect(() => {
    setEditing(false);
    setDraft(label);
  }, [nodeId]);

  useEffect(() => {
    if (!editing) setDraft(label);
  }, [editing, label]);

  useEffect(() => {
    if (!editing) return;
    inputRef.current?.focus();
    inputRef.current?.select();
  }, [editing]);

  const startEditing = () => {
    ignoreBlurRef.current = false;
    setDraft(label);
    setEditing(true);
  };

  const commit = (suppressBlur = false) => {
    if (!suppressBlur && ignoreBlurRef.current) {
      ignoreBlurRef.current = false;
      return;
    }
    if (suppressBlur) ignoreBlurRef.current = true;
    const nextLabel = draft.trim();
    if (nextLabel && nextLabel !== label) onRename?.(nextLabel);
    else if (!nextLabel) setDraft(label);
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
        id={titleId}
        ref={inputRef}
        className="h-7 w-full min-w-0 select-text border border-[#ff6600] bg-[#0f0e12] px-1 font-mono text-body font-semibold tracking-[0.02em] text-white outline-none"
        value={draft}
        aria-label="inspector node label"
        spellCheck={false}
        onChange={(event) => { setDraft(event.target.value); }}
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
        onBlur={() => { commit(); }}
      />
    );
  }

  return (
    <h2
      id={titleId}
      className="truncate font-mono text-body font-semibold tracking-[0.02em] text-white decoration-[#ff6600]/60 underline-offset-[3px] outline-none hover:underline focus-visible:ring-1 focus-visible:ring-[#ff6600]"
      title={`${label} - double-click to rename`}
      aria-label={`rename ${label}`}
      tabIndex={0}
      onDoubleClick={startEditing}
      onKeyDown={(event) => {
        if (event.key === "Enter" || event.key === "F2") {
          event.preventDefault();
          event.stopPropagation();
          startEditing();
        }
      }}
    >
      {label}
    </h2>
  );
}

export function SemanticNodeInspector({
  nodes,
  edges,
  tier,
  onClearSelection,
  onConfigureIoNode,
}: SemanticNodeInspectorProps) {
  const selectedNode = useMemo(() => {
    const selected = nodes.filter((node) => node.selected);
    return selected.length === 1 ? selected[0] : null;
  }, [nodes]);

  // Stable semantic inputs for the page computation. Dragging recreates the
  // selected node object every pointer move (position changes), but `id` and
  // the `data` reference only change on meaningful state changes — so the
  // catalog-scaled sort/search below never runs per move. Switching nodes or
  // any data change still recomputes.
  const selectedNodeId = selectedNode?.id ?? null;
  const selectedNodeData = selectedNode?.data ?? null;
  const selectedPluginPath = selectedNodeData?.type === "plugin" ? (selectedNodeData.path ?? "") : "";

  // Discovery lifecycle for the selected node (idle when there is none);
  // consulted only for plugins without a descriptor catalog below.
  const paramDiscovery = usePluginParamDiscoveryState(selectedNodeId ?? "");
  const paramCatalog = usePluginParamCatalogState(selectedNodeId ?? "");
  const catalogParams = useMemo(
    () => getPluginParamCatalogParams(selectedNodeId ?? ""),
    [selectedNodeId, paramCatalog.revision],
  );

  const page = useMemo(() => {
    // The inspector renders nothing in the edit tier; skip the work entirely.
    if (tier === "edit") return null;
    return selectedNodeData?.type === "plugin"
      ? inspectorParameterPage(selectedNodeData, catalogParams)
      : null;
  }, [tier, selectedNodeId, selectedNodeData, catalogParams]);

  // Overview cards do not expose their inline parameter grid, so the
  // inspector owns the visible page's targeted hydration lifecycle. Keep the
  // request markers outside React state (they do not affect presentation),
  // while failures are keyed by node ID so switching selections can never
  // leak an unavailable state onto a different plugin that reuses a ParamID.
  const inspectorHydrationRequestsRef = useRef(new Map<string, Set<number>>());
  const inspectorHydrationIdentityRef = useRef<{ nodeId: string; pluginPath: string } | null>(null);
  const [failedInspectorHydrations, setFailedInspectorHydrations] = useState<{
    nodeId: string;
    paramIds: Set<number>;
  }>({ nodeId: "", paramIds: new Set() });
  const partialInspectorParamIds = useMemo(
    () => page?.params.filter((param) => !param.isHydrated).map((param) => param.id) ?? [],
    [page],
  );
  const partialInspectorParamKey = partialInspectorParamIds.join(",");

  // Identity cleanup must run in the commit phase. A rapid delete followed by
  // undo can otherwise commit the restored node before a passive effect for
  // the brief no-selection render runs, leaving the outgoing request marker
  // attached to the restored node ID.
  useLayoutEffect(() => {
    const nodeId = selectedNodeData?.type === "plugin" ? selectedNodeId : null;
    const previousIdentity = inspectorHydrationIdentityRef.current;
    const identityChanged = nodeId === null
      ? previousIdentity !== null
      : previousIdentity === null ||
        previousIdentity.nodeId !== nodeId ||
        previousIdentity.pluginPath !== selectedPluginPath;
    if (!identityChanged) return;

    inspectorHydrationRequestsRef.current.clear();
    inspectorHydrationIdentityRef.current = nodeId
      ? { nodeId, pluginPath: selectedPluginPath }
      : null;
    setFailedInspectorHydrations((current) => {
      if (current.nodeId === "" && !nodeId) return current;
      return { nodeId: nodeId ?? "", paramIds: new Set() };
    });
  }, [selectedNodeId, selectedNodeData?.type, selectedPluginPath]);

  useEffect(() => {
    const nodeId = selectedNodeData?.type === "plugin" ? selectedNodeId : null;
    const partialIds = new Set(partialInspectorParamIds);

    // Successful hydration, page changes, and catalog invalidation all prune
    // obsolete local request/failure markers. Invalidation can later publish
    // the same ParamID for a replacement instance, which must be requestable
    // again rather than inheriting the outgoing instance's marker.
    if (nodeId) {
      const requested = inspectorHydrationRequestsRef.current.get(nodeId);
      if (requested) {
        const retained = new Set(Array.from(requested).filter((paramId) => partialIds.has(paramId)));
        if (retained.size === 0) {
          inspectorHydrationRequestsRef.current.delete(nodeId);
        } else if (
          retained.size !== requested.size ||
          Array.from(retained).some((paramId) => !requested.has(paramId))
        ) {
          // A page/catalog transition owns a new request set. Promise catches
          // capture the old Set identity and therefore cannot mutate the page
          // that replaced it while the transport was still settling.
          inspectorHydrationRequestsRef.current.set(nodeId, retained);
        }
      }
    }
    setFailedInspectorHydrations((current) => {
      if (current.nodeId !== nodeId) {
        return current.nodeId === "" && !nodeId
          ? current
          : { nodeId: nodeId ?? "", paramIds: new Set() };
      }
      const next = new Set(Array.from(current.paramIds).filter((paramId) => partialIds.has(paramId)));
      const unchanged =
        next.size === current.paramIds.size &&
        Array.from(next).every((paramId) => current.paramIds.has(paramId));
      return unchanged ? current : { nodeId: current.nodeId, paramIds: next };
    });

    if (
      tier === "edit" ||
      !nodeId ||
      selectedNodeData?.type !== "plugin" ||
      partialInspectorParamIds.length === 0
    ) {
      return;
    }

    let requested = inspectorHydrationRequestsRef.current.get(nodeId);
    if (!requested) {
      requested = new Set<number>();
      inspectorHydrationRequestsRef.current.set(nodeId, requested);
    }
    const missing = partialInspectorParamIds.filter((paramId) => !requested!.has(paramId));
    if (missing.length === 0) return;
    for (const paramId of missing) requested.add(paramId);
    const requestSet = requested;
    void requestPluginParams(nodeId, missing).catch(() => {
      const currentRequests = inspectorHydrationRequestsRef.current.get(nodeId);
      // Deletion, replacement, or a page/catalog transition installs a new
      // request set. A late rejection from the outgoing identity must not
      // remove markers or paint unavailable state onto that replacement.
      if (currentRequests !== requestSet) return;
      for (const paramId of missing) currentRequests?.delete(paramId);
      setFailedInspectorHydrations((current) => {
        const next = current.nodeId === nodeId ? new Set(current.paramIds) : new Set<number>();
        for (const paramId of missing) next.add(paramId);
        return { nodeId, paramIds: next };
      });
    });
    // The joined ID key deliberately represents the semantic partial set;
    // descriptor value refreshes must not reissue targeted requests.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tier, selectedNodeId, selectedNodeData?.type, selectedPluginPath, partialInspectorParamKey]);

  useEffect(() => {
    const nodeId = selectedNodeId;
    if (!nodeId || paramDiscovery.failedParamIds.size === 0 || partialInspectorParamIds.length === 0) return;
    const requested = inspectorHydrationRequestsRef.current.get(nodeId);
    const failed = partialInspectorParamIds.filter((paramId) =>
      requested?.has(paramId) && paramDiscovery.failedParamIds.has(paramId),
    );
    if (failed.length === 0) return;
    for (const paramId of failed) requested?.delete(paramId);
    setFailedInspectorHydrations((current) => {
      const next = current.nodeId === nodeId ? new Set(current.paramIds) : new Set<number>();
      for (const paramId of failed) next.add(paramId);
      return { nodeId, paramIds: next };
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [paramDiscovery.failedParamIds, selectedNodeId, partialInspectorParamKey]);

  // Above the early return so hook order survives selection changes; idles at
  // `false` whenever the selection is not a MIDI input.
  const midiReceiving = useMidiActivityPulse(selectedNodeData?.midiActivity);

  if (tier === "edit" || !selectedNode) return null;

  const { data, id } = selectedNode;
  const status = describeNodeStatus(data);
  const connectionCount = edges.filter((edge) => edge.source === id || edge.target === id).length;
  const inspectorId = `semantic-node-inspector-${id}`;
  const titleId = `${inspectorId}-title`;
  const isPlugin = data.type === "plugin";
  const isMidiInput = data.type === "midi_input";
  const midiOverflow = data.midiActivity?.overflow_count ?? 0;

  const commitParameter = (paramId: number, value: number) => {
    parameterStore.update(`${id}:${paramId}`, value);
    data.onSetParam?.(id, paramId, value);
  };

  // Discovery messaging mirrors the node grid: shown only while the catalog
  // is absent entirely; any landed descriptors render the normal page below.
  const inspectorNoCatalog = isPlugin && catalogParams.length === 0;
  const discoveryPresentation = !inspectorNoCatalog
    ? null
    : paramCatalog.status === "error"
      ? "error"
      : paramCatalog.status === "pending"
        ? "pending"
        : paramCatalog.status === "ready"
          ? "empty"
          : "idle";

  const retryParamDiscovery = () => {
    void requestPluginParams(id).catch(() => {});
  };

  const retryInspectorParamHydration = (paramId: number) => {
    let requested = inspectorHydrationRequestsRef.current.get(id);
    if (!requested) {
      requested = new Set<number>();
      inspectorHydrationRequestsRef.current.set(id, requested);
    }
    if (requested.has(paramId)) return;
    requested.add(paramId);
    const requestSet = requested;
    setFailedInspectorHydrations((current) => {
      if (current.nodeId !== id || !current.paramIds.has(paramId)) return current;
      const next = new Set(current.paramIds);
      next.delete(paramId);
      return { nodeId: id, paramIds: next };
    });
    void requestPluginParams(id, [paramId]).catch(() => {
      const currentRequests = inspectorHydrationRequestsRef.current.get(id);
      if (currentRequests !== requestSet) return;
      currentRequests.delete(paramId);
      setFailedInspectorHydrations((current) => {
        const next = current.nodeId === id ? new Set(current.paramIds) : new Set<number>();
        next.add(paramId);
        return { nodeId: id, paramIds: next };
      });
    });
  };

  return (
    <Panel position="top-right" className="m-4">
      <aside
        id={inspectorId}
        data-node-inspector
        data-node-id={id}
        aria-labelledby={titleId}
        className="nowheel nopan nodrag flex max-h-[calc(100vh-14rem)] w-[320px] max-w-[calc(100vw-2rem)] flex-col overflow-y-auto border border-[#e5e5e5]/25 bg-[#0a090d]/[0.98] text-label text-[#f5f5f5] shadow-[0_10px_32px_rgba(0,0,0,0.55)]"
      >
        <header className="sticky top-0 z-10 flex items-start justify-between gap-3 border-b border-[#e5e5e5]/15 bg-[#0a090d] px-4 py-3">
          <div className="min-w-0 flex-1">
            <div className="mb-1 flex items-center gap-2">
              <span className="semantic-status-mark" data-status-tone={status.tone} aria-hidden="true" />
              <span className="font-mono text-tiny uppercase tracking-[0.12em] text-[#a9a9ad]">
                selected node inspector
              </span>
            </div>
            <InspectorEditableTitle
              label={data.label}
              nodeId={id}
              titleId={titleId}
              onRename={(label) => data.onRename?.(id, label)}
            />
          </div>
          <button
            type="button"
            aria-label="close selected node inspector"
            onClick={() => onClearSelection(id)}
            className="min-h-7 min-w-7 border border-transparent font-mono text-label text-[#b2b2b2] outline-none hover:border-[#e5e5e5]/20 hover:text-white focus-visible:ring-2 focus-visible:ring-[#ff6600]"
          >
            [ × ]
          </button>
        </header>

        <div className="grid grid-cols-2 gap-x-4 gap-y-2 border-b border-[#e5e5e5]/10 px-4 py-3 font-mono">
          <span className="text-[#8f8f94]">type</span>
          <span>{nodeTypeLabel(data.type)}</span>
          <span className="text-[#8f8f94]">state</span>
          <span data-status-tone={status.tone} className="semantic-status-text">{status.label}</span>
          <span className="text-[#8f8f94]">routing</span>
          <span>{nodeBindingSummary(data, id)}</span>
          <span className="text-[#8f8f94]">connections</span>
          <span data-inspector-connection-count>{connectionCount}</span>
        </div>

        <div
          className="flex flex-nowrap items-center justify-between gap-1 border-b border-[#e5e5e5]/10 px-4 py-3"
          data-inspector-actions
        >
          {isPlugin ? (
            <>
              <MidiLearnTarget
                target={{ type: "node_action", node_id: id, action: "bypass" }}
                label={`${data.label} → bypass`}
              >
                <InspectorAction
                  active={Boolean(data.bypassed)}
                  ariaLabel={`${data.bypassed ? "unbypass" : "bypass"} ${data.label}`}
                  onClick={() => data.onToggleBypass?.(id)}
                >
                  {data.bypassed ? "[ bypassed ]" : "[ bypass ]"}
                </InspectorAction>
              </MidiLearnTarget>
              <MidiLearnTarget
                target={{ type: "node_action", node_id: id, action: "mute" }}
                label={`${data.label} → mute`}
              >
                <InspectorAction
                  active={Boolean(data.muted)}
                  ariaLabel={`${data.muted ? "unmute" : "mute"} ${data.label}`}
                  onClick={() => data.onToggleMute?.(id)}
                >
                  {data.muted ? "[ muted ]" : "[ mute ]"}
                </InspectorAction>
              </MidiLearnTarget>
              <InspectorAction
                active={Boolean(data.editorOpen)}
                ariaLabel={`${data.editorOpen ? "close" : "open"} ${data.label} plugin interface`}
                onClick={() => {
                  if (data.editorOpen) data.onCloseEditor?.(id);
                  else data.onOpenEditor?.(id, data.label);
                }}
              >
                [ gui ]
              </InspectorAction>
              <InspectorAction
                danger
                ariaLabel={`delete ${data.label}`}
                onClick={() => data.onDelete?.(id)}
              >
                [ delete ]
              </InspectorAction>
            </>
          ) : isMidiInput ? (
            <InspectorAction
              ariaLabel={`send panic for ${data.label}`}
              onClick={() => data.onMidiPanic?.({
                kind: "source",
                node_id: id,
                identifier: data.midi_binding?.identifier,
              })}
            >
              [ send panic ]
            </InspectorAction>
          ) : (
            <InspectorAction
              ariaLabel={`configure channels for ${data.label}`}
              onClick={() => onConfigureIoNode(id)}
            >
              [ configure channels ]
            </InspectorAction>
          )}
        </div>

        {isPlugin && page && (
          <section aria-label={`${data.label} parameters`} className="px-4 py-3">
            <div className="mb-3 flex min-h-7 items-center justify-between gap-3">
              <h3 className="font-mono text-label uppercase tracking-[0.1em] text-[#a9a9ad]">parameters</h3>
              {page.totalPages > 1 && (
                <div className="flex items-center gap-2 font-mono text-label">
                  <button
                    type="button"
                    disabled={page.currentPage === 0}
                    title="Previous Page"
                    aria-label={`previous parameter page for ${data.label}`}
                    onClick={() => data.onPageChange?.(id, page.currentPage - 1)}
                    className="min-h-6 min-w-6 text-[#b2b2b2] outline-none hover:text-white disabled:opacity-30 focus-visible:ring-2 focus-visible:ring-[#ff6600]"
                  >
                    ◀
                  </button>
                  <span
                    role="status"
                    aria-label={`parameter page ${page.currentPage + 1} of ${page.totalPages}`}
                  >
                    {page.currentPage + 1}/{page.totalPages}
                  </span>
                  <button
                    type="button"
                    disabled={page.currentPage >= page.totalPages - 1}
                    title="Next Page"
                    aria-label={`next parameter page for ${data.label}`}
                    onClick={() => data.onPageChange?.(id, page.currentPage + 1)}
                    className="min-h-6 min-w-6 text-[#b2b2b2] outline-none hover:text-white disabled:opacity-30 focus-visible:ring-2 focus-visible:ring-[#ff6600]"
                  >
                    ▶
                  </button>
                </div>
              )}
            </div>

            {discoveryPresentation === "pending" ? (
              <div
                className="grid grid-cols-2 gap-x-4 gap-y-4"
                data-param-discovery="pending"
                role="status"
              >
                <span className="sr-only">discovering parameters…</span>
                {Array.from({ length: PARAM_GRID_SLOTS }, (_, index) => (
                  <div
                    key={index}
                    aria-hidden="true"
                    data-param-skeleton-cell
                    className="flex min-h-[84px] items-center justify-center border border-[#e5e5e5]/10 bg-[#0f0e12] p-2"
                  >
                    <span className="te-discovery-pulse h-9 w-9 border border-[#e5e5e5]/10 bg-[#e5e5e5]/5" />
                  </div>
                ))}
              </div>
            ) : discoveryPresentation ? (
              <div
                className="flex min-h-[84px] items-center justify-center border border-[#e5e5e5]/10 bg-[#0f0e12] p-2"
                data-param-discovery={discoveryPresentation}
                role={discoveryPresentation === "error" ? "alert" : "status"}
              >
                {discoveryPresentation === "error" && (
                  <span className="flex items-center gap-2 font-mono text-label lowercase tracking-[0.08em]">
                    <span className="text-[#ef4444]" title={paramCatalog.error}>parameter discovery failed</span>
                    <button
                      type="button"
                      onClick={(event) => {
                        event.stopPropagation();
                        retryParamDiscovery();
                      }}
                      className="cursor-pointer text-[#ff9f43] transition-colors hover:text-[#f5f5f5] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                      title="Retry parameter discovery"
                      aria-label={`retry parameter discovery for ${data.label}`}
                    >
                      [ retry ]
                    </button>
                  </span>
                )}
                {discoveryPresentation === "empty" && (
                  <span className="font-mono text-label lowercase tracking-[0.08em] text-[#8f8f94]">
                    no parameters discovered
                  </span>
                )}
                {discoveryPresentation === "idle" && (
                  <span className="font-mono text-label lowercase tracking-[0.08em] text-[#8f8f94]">
                    no parameters yet
                  </span>
                )}
              </div>
            ) : page.params.length > 0 ? (
              <div className="grid grid-cols-2 gap-x-4 gap-y-4">
                {Array.from({ length: PARAM_GRID_SLOTS }, (_, index) => {
                  const param = page.params[index];
                  if (!param) {
                    return (
                      <div
                        key={`empty-${index}`}
                        aria-hidden="true"
                        className="min-h-[84px] border border-transparent"
                      />
                    );
                  }
                  return (
                  <div
                    key={param.id}
                    role="group"
                    aria-label={`${data.label}: ${param.title}`}
                    className="flex min-h-[84px] items-center justify-center border border-[#e5e5e5]/10 bg-[#0f0e12] p-2"
                  >
                    {param.isHydrated ? (
                      <ParamWidget
                        nodeId={id}
                        nodeLabel={data.label}
                        param={param}
                        onCommit={(value) => commitParameter(param.id, value)}
                      />
                    ) : failedInspectorHydrations.nodeId === id && failedInspectorHydrations.paramIds.has(param.id) ? (
                      <div
                        className="flex flex-col items-center gap-1 font-mono text-label lowercase tracking-[0.08em] text-[#8f8f94]"
                        data-param-slot-status="unavailable"
                      >
                        <span title={paramDiscovery.error}>parameter unavailable</span>
                        <button
                          type="button"
                          onClick={(event) => {
                            event.stopPropagation();
                            retryInspectorParamHydration(param.id);
                          }}
                          className="text-[#ff9f43] transition-colors hover:text-[#f5f5f5] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                          title="Retry loading this parameter"
                          aria-label={`retry loading ${param.title} in inspector`}
                        >
                          [ retry ]
                        </button>
                      </div>
                    ) : (
                      <div
                        className="relative flex h-full w-full items-center justify-center opacity-80"
                        data-param-slot-status="loading"
                        aria-busy="true"
                      >
                        <ParamWidget
                          nodeId={id}
                          nodeLabel={data.label}
                          param={safePartialDescriptor(param)}
                          onCommit={(value) => commitParameter(param.id, value)}
                        />
                        <span
                          className="te-discovery-pulse pointer-events-none absolute right-0 top-0 h-1.5 w-1.5 bg-[#ff6600]"
                          aria-hidden="true"
                        />
                      </div>
                    )}
                  </div>
                  );
                })}
              </div>
            ) : (
              <p className="font-mono text-label text-[#8f8f94]">no parameters assigned to this page</p>
            )}
          </section>
        )}

        {isMidiInput && (
          <div className="px-4 py-3 font-mono text-label leading-5 text-[#a9a9ad]">
            <label className="flex flex-col gap-1">
              exact midi source
              <select
                aria-label={`midi source for ${data.label}`}
                value={data.midi_binding?.identifier ?? ""}
                onChange={(event) => {
                  const input = data.midiInputs?.find((candidate) => candidate.identifier === event.target.value);
                  if (input) data.onMidiBindingChange?.(id, input);
                }}
                className="h-8 border border-[#e5e5e5]/20 bg-[#0f0e12] px-2 text-[#f5f5f5] outline-none focus:border-[#ff6600]"
              >
                {data.midi_binding && !data.midiInputs?.some((input) => input.identifier === data.midi_binding?.identifier) && (
                  <option value={data.midi_binding.identifier}>{data.midi_binding.name} [ missing ]</option>
                )}
                {(data.midiInputs ?? []).map((input) => (
                  <option key={input.identifier} value={input.identifier}>{input.name}{input.available ? "" : " [ unavailable ]"}</option>
                ))}
              </select>
            </label>
            <p className="mt-2 flex items-center gap-1.5" aria-live="polite" data-midi-activity={midiReceiving ? "receiving" : "idle"}>
              <span
                className={`h-1.5 w-1.5 ${midiReceiving ? "te-midi-led-live bg-[#ff6600]" : "te-midi-led bg-[#4a4a52]"}`}
                aria-hidden="true"
              />
              {midiReceiving ? "receiving midi" : "no midi"}
            </p>
            {midiOverflow > 0 && (
              <p role="alert" className="mt-1 text-[#ef4444]">
                dropped {midiOverflow} message{midiOverflow === 1 ? "" : "s"}
              </p>
            )}
          </div>
        )}

        {!isPlugin && !isMidiInput && (
          <div className="px-4 py-3 font-mono text-label leading-5 text-[#a9a9ad]">
            <p className="truncate text-[#f5f5f5]" title={data.driverName}>{data.driverName || "no device open"}</p>
            {data.bindingError && <p role="alert" className="mt-2 text-[#ef4444]">{data.bindingError}</p>}
          </div>
        )}
      </aside>
    </Panel>
  );
}
