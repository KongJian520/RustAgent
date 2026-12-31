import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Dialog } from "@base-ui/react/dialog";
import {
  Crosshair,
  GitBranch,
  GitFork,
  Minus,
  Plus,
  Trash2,
  Wrench,
  X,
} from "lucide-react";
import type { ConversationTreeNodeSummary } from "../../api/types";
import {
  computeRoadmapLayout,
  ROADMAP_NODE_HEIGHT,
  ROADMAP_NODE_WIDTH,
} from "./roadmapLayout";

interface BranchRoadmapDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  nodes: readonly ConversationTreeNodeSummary[];
  disabled?: boolean;
  onSelectBranch: (turnId: string) => Promise<void> | void;
  onForkBranch?: (parentTurnId: string) => Promise<void> | void;
  onPruneBranch?: (turnId: string) => Promise<void> | void;
}

interface ViewportTransform {
  x: number;
  y: number;
  zoom: number;
}

const MIN_ZOOM = 0.35;
const MAX_ZOOM = 1.8;
const ZOOM_STEP = 0.15;
const DRAG_THRESHOLD_PX = 4;
const DOT_GRID_GAP = 20;

function clampZoom(value: number): number {
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, Number(value.toFixed(3))));
}

export function BranchRoadmapDialog({
  open,
  onOpenChange,
  nodes,
  disabled = false,
  onSelectBranch,
  onForkBranch,
  onPruneBranch,
}: BranchRoadmapDialogProps) {
  const { t } = useTranslation();
  const [viewport, setViewport] = useState<ViewportTransform>({
    x: 0,
    y: 0,
    zoom: 1,
  });
  const [dragging, setDragging] = useState(false);
  const [animateTransform, setAnimateTransform] = useState(false);
  const [busyNodeId, setBusyNodeId] = useState<string | null>(null);
  const [confirmPruneId, setConfirmPruneId] = useState<string | null>(null);
  const [viewportEl, setViewportEl] = useState<HTMLDivElement | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const viewportStateRef = useRef<ViewportTransform>(viewport);
  viewportStateRef.current = viewport;

  const dragRef = useRef<{
    startX: number;
    startY: number;
    originX: number;
    originY: number;
    moved: boolean;
  } | null>(null);
  // Suppresses accidental node click right after panning over a node card.
  const suppressClickRef = useRef(false);

  const layout = useMemo(() => computeRoadmapLayout(nodes), [nodes]);
  const activeLeaf = useMemo(
    () => layout.nodes.find((item) => item.isActiveLeaf) ?? layout.nodes[0],
    [layout.nodes],
  );

  const centerOnActive = useCallback(
    (targetZoom?: number, smooth = true) => {
      const el = viewportRef.current;
      if (!el || !activeLeaf) return;
      const nextZoom = clampZoom(targetZoom ?? viewportStateRef.current.zoom);
      const nodeCenterX = activeLeaf.x + ROADMAP_NODE_WIDTH / 2;
      const nodeCenterY = activeLeaf.y + ROADMAP_NODE_HEIGHT / 2;
      setAnimateTransform(smooth);
      setViewport({
        x: el.clientWidth / 2 - nodeCenterX * nextZoom,
        y: el.clientHeight / 2 - nodeCenterY * nextZoom,
        zoom: nextZoom,
      });
    },
    [activeLeaf],
  );

  const zoomAroundCenter = useCallback((nextZoomRaw: number) => {
    const el = viewportRef.current;
    const nextZoom = clampZoom(nextZoomRaw);
    setAnimateTransform(true);
    setViewport((prev) => {
      if (!el) return { ...prev, zoom: nextZoom };
      const cx = el.clientWidth / 2;
      const cy = el.clientHeight / 2;
      const ratio = nextZoom / prev.zoom;
      return {
        x: cx - (cx - prev.x) * ratio,
        y: cy - (cy - prev.y) * ratio,
        zoom: nextZoom,
      };
    });
  }, []);

  // Infinite canvas pan + cursor-anchored wheel zoom + strict non-selection.
  useEffect(() => {
    if (!viewportEl) return;

    const handleMouseDown = (event: MouseEvent) => {
      if (event.button !== 0) return;
      // Prevent browser text selection & ghost drags across the canvas.
      event.preventDefault();
      suppressClickRef.current = false;
      setAnimateTransform(false);
      dragRef.current = {
        startX: event.clientX,
        startY: event.clientY,
        originX: viewportStateRef.current.x,
        originY: viewportStateRef.current.y,
        moved: false,
      };
    };

    const handleMouseMove = (event: MouseEvent) => {
      const drag = dragRef.current;
      if (!drag) return;
      const dx = event.clientX - drag.startX;
      const dy = event.clientY - drag.startY;
      if (!drag.moved && Math.hypot(dx, dy) > DRAG_THRESHOLD_PX) {
        drag.moved = true;
        setDragging(true);
        setConfirmPruneId(null);
      }
      if (drag.moved) {
        setViewport((prev) => ({
          ...prev,
          x: drag.originX + dx,
          y: drag.originY + dy,
        }));
      }
    };

    const handleMouseUp = () => {
      const drag = dragRef.current;
      if (drag?.moved) {
        suppressClickRef.current = true;
        window.setTimeout(() => {
          suppressClickRef.current = false;
        }, 0);
      }
      dragRef.current = null;
      setDragging(false);
    };

    const handleWheel = (event: WheelEvent) => {
      event.preventDefault();
      const rect = viewportEl.getBoundingClientRect();
      const cursorX = event.clientX - rect.left;
      const cursorY = event.clientY - rect.top;
      const factor = event.deltaY < 0 ? 1.1 : 1 / 1.1;
      setAnimateTransform(false);
      setViewport((prev) => {
        const nextZoom = clampZoom(prev.zoom * factor);
        const ratio = nextZoom / prev.zoom;
        return {
          x: cursorX - (cursorX - prev.x) * ratio,
          y: cursorY - (cursorY - prev.y) * ratio,
          zoom: nextZoom,
        };
      });
    };

    const handleDragStart = (event: DragEvent) => {
      event.preventDefault();
    };

    viewportEl.addEventListener("mousedown", handleMouseDown);
    viewportEl.addEventListener("wheel", handleWheel, { passive: false });
    viewportEl.addEventListener("dragstart", handleDragStart);
    window.addEventListener("mousemove", handleMouseMove);
    window.addEventListener("mouseup", handleMouseUp);
    return () => {
      viewportEl.removeEventListener("mousedown", handleMouseDown);
      viewportEl.removeEventListener("wheel", handleWheel);
      viewportEl.removeEventListener("dragstart", handleDragStart);
      window.removeEventListener("mousemove", handleMouseMove);
      window.removeEventListener("mouseup", handleMouseUp);
      dragRef.current = null;
      setDragging(false);
    };
  }, [viewportEl]);

  useEffect(() => {
    if (!open) {
      setConfirmPruneId(null);
      return;
    }
    if (!viewportEl) return;
    const frame = window.requestAnimationFrame(() => {
      centerOnActive(1, false);
    });
    return () => window.cancelAnimationFrame(frame);
  }, [open, viewportEl, centerOnActive]);

  const handleSelect = async (turnId: string) => {
    if (suppressClickRef.current || disabled || busyNodeId) return;
    setConfirmPruneId(null);
    setBusyNodeId(turnId);
    try {
      await onSelectBranch(turnId);
      onOpenChange(false);
    } finally {
      setBusyNodeId(null);
    }
  };

  const handleFork = async (parentTurnId: string) => {
    if (!onForkBranch || suppressClickRef.current || disabled || busyNodeId) {
      return;
    }
    setConfirmPruneId(null);
    setBusyNodeId(parentTurnId);
    try {
      await onForkBranch(parentTurnId);
      onOpenChange(false);
    } finally {
      setBusyNodeId(null);
    }
  };

  const handlePrune = async (turnId: string) => {
    if (!onPruneBranch || suppressClickRef.current || disabled || busyNodeId) {
      return;
    }
    setConfirmPruneId(null);
    setBusyNodeId(turnId);
    try {
      await onPruneBranch(turnId);
    } finally {
      setBusyNodeId(null);
    }
  };

  const gridSpacing = DOT_GRID_GAP * viewport.zoom;

  return (
    <Dialog.Root open={open} onOpenChange={onOpenChange}>
      <Dialog.Portal>
        <Dialog.Backdrop className="fixed inset-0 z-[70] bg-black/35 transition-opacity duration-150 data-[ending-style]:opacity-0 data-[starting-style]:opacity-0" />
        <Dialog.Popup
          className="fixed left-1/2 top-1/2 z-[75] flex h-[min(78vh,680px)] w-[min(92vw,960px)] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-2xl border shadow-2xl outline-none transition-[opacity,transform] duration-150 data-[ending-style]:scale-95 data-[ending-style]:opacity-0 data-[starting-style]:scale-95 data-[starting-style]:opacity-0"
          style={{
            background: "var(--bg-surface)",
            borderColor: "var(--border-strong)",
            color: "var(--text-primary)",
          }}
        >
          {/* Header */}
          <div
            className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b px-4 py-3 select-none"
            style={{ borderColor: "var(--border-hairline)" }}
          >
            <div className="flex min-w-0 items-center gap-2">
              <GitBranch
                className="h-4 w-4 shrink-0"
                style={{ color: "var(--accent-warm)" }}
              />
              <Dialog.Title className="truncate text-[14px] font-semibold">
                {t("roadmapTitle")}
              </Dialog.Title>
              <span
                className="text-[12px]"
                style={{ color: "var(--text-muted)" }}
              >
                {t("roadmapStats", {
                  nodes: layout.nodes.length,
                  branches: Math.max(1, layout.leafCount),
                })}
              </span>
            </div>

            <div className="flex items-center gap-1">
              <Button
                type="button"
                onClick={() => zoomAroundCenter(viewport.zoom - ZOOM_STEP)}
                disabled={viewport.zoom <= MIN_ZOOM}
                aria-label={t("roadmapZoomOut")}
                className="flex h-7 w-7 items-center justify-center rounded-lg border transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{ borderColor: "var(--border-hairline)" }}
              >
                <Minus className="h-3.5 w-3.5" />
              </Button>
              <Button
                type="button"
                onClick={() => zoomAroundCenter(1)}
                className="h-7 min-w-[46px] rounded-lg px-1.5 font-mono text-[11px] transition-colors hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-secondary)" }}
              >
                {Math.round(viewport.zoom * 100)}%
              </Button>
              <Button
                type="button"
                onClick={() => zoomAroundCenter(viewport.zoom + ZOOM_STEP)}
                disabled={viewport.zoom >= MAX_ZOOM}
                aria-label={t("roadmapZoomIn")}
                className="flex h-7 w-7 items-center justify-center rounded-lg border transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{ borderColor: "var(--border-hairline)" }}
              >
                <Plus className="h-3.5 w-3.5" />
              </Button>
              <Button
                type="button"
                onClick={() => centerOnActive(undefined, true)}
                disabled={!activeLeaf}
                title={t("roadmapCenterActive")}
                className="ml-1 inline-flex h-7 items-center gap-1 rounded-lg border px-2 text-[11.5px] transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{
                  borderColor: "var(--border-hairline)",
                  color: "var(--text-secondary)",
                }}
              >
                <Crosshair className="h-3.5 w-3.5" />
                <span>{t("roadmapCenterActive")}</span>
              </Button>
              <Dialog.Close
                aria-label={t("close")}
                className="ml-1 flex h-7 w-7 items-center justify-center rounded-lg transition-colors hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-secondary)" }}
              >
                <X className="h-4 w-4" />
              </Dialog.Close>
            </div>
          </div>

          {/* Infinite Canvas Viewport (React Flow style: non-selectable, unbounded pan, cursor-anchored wheel zoom) */}
          <div
            ref={(node) => {
              viewportRef.current = node;
              setViewportEl(node);
            }}
            className={`relative min-h-0 flex-1 overflow-hidden select-none touch-none ${
              dragging ? "cursor-grabbing" : "cursor-grab"
            }`}
            style={{
              backgroundColor: "var(--bg-canvas)",
              backgroundImage:
                "radial-gradient(circle, color-mix(in srgb, var(--border-strong) 55%, transparent) 1px, transparent 1px)",
              backgroundSize: `${gridSpacing}px ${gridSpacing}px`,
              backgroundPosition: `${viewport.x}px ${viewport.y}px`,
            }}
          >
            {layout.nodes.length === 0 ? (
              <div
                className="flex h-full items-center justify-center text-[13px]"
                style={{ color: "var(--text-muted)" }}
              >
                {t("roadmapEmpty")}
              </div>
            ) : (
              <div
                className={`absolute left-0 top-0 origin-top-left will-change-transform ${
                  animateTransform
                    ? "transition-transform duration-150 ease-out"
                    : ""
                }`}
                style={{
                  width: layout.width,
                  height: layout.height,
                  transform: `translate3d(${viewport.x}px, ${viewport.y}px, 0) scale(${viewport.zoom})`,
                }}
              >
                {/* SVG Bezier Edges */}
                <svg
                  width={layout.width}
                  height={layout.height}
                  className="pointer-events-none absolute inset-0 overflow-visible"
                  aria-hidden="true"
                >
                  {layout.edges.map((edge) => (
                    <path
                      key={edge.id}
                      d={edge.path}
                      fill="none"
                      stroke={
                        edge.isActive
                          ? "var(--accent-warm)"
                          : "var(--border-strong)"
                      }
                      strokeWidth={edge.isActive ? 2 : 1.5}
                      strokeDasharray={edge.isActive ? undefined : "4 4"}
                    />
                  ))}
                </svg>

                {/* Clickable Turn Node Cards */}
                {layout.nodes.map((item) => {
                  const { node, depth, x, y, isActiveLeaf } = item;
                  const busy = busyNodeId === node.turn_id;
                  const confirmingPrune = confirmPruneId === node.turn_id;
                  return (
                    <div
                      key={node.turn_id}
                      style={{
                        left: x,
                        top: y,
                        width: ROADMAP_NODE_WIDTH,
                        height: ROADMAP_NODE_HEIGHT,
                      }}
                      className="group absolute select-none"
                    >
                      <Button
                        type="button"
                        draggable={false}
                        disabled={disabled || busyNodeId !== null}
                        onClick={() => void handleSelect(node.turn_id)}
                        style={{
                          background: "var(--bg-surface)",
                          borderColor: node.is_active
                            ? "var(--accent-warm)"
                            : "var(--border-hairline)",
                          opacity: node.is_active ? 1 : 0.88,
                        }}
                        className="flex h-full w-full select-none flex-col justify-between rounded-xl border px-3 py-2 text-left transition-[border-color,opacity,transform] duration-150 hover:border-[var(--border-strong)] hover:opacity-100 active:scale-[0.99] disabled:cursor-not-allowed"
                      >
                        <div className="flex items-center justify-between gap-2 text-[10.5px]">
                          <span
                            className="font-mono"
                            style={{ color: "var(--text-muted)" }}
                          >
                            #{depth + 1}
                          </span>
                          <div className="flex items-center gap-1.5 transition-opacity group-hover:opacity-0">
                            {node.tool_call_count > 0 && (
                              <span
                                className="inline-flex items-center gap-0.5 font-mono"
                                style={{ color: "var(--text-muted)" }}
                              >
                                <Wrench className="h-2.5 w-2.5" />
                                {node.tool_call_count}
                              </span>
                            )}
                            {isActiveLeaf && (
                              <span
                                className="font-medium"
                                style={{ color: "var(--accent-warm)" }}
                              >
                                {t("roadmapCurrent")}
                              </span>
                            )}
                            {busy && (
                              <span style={{ color: "var(--text-muted)" }}>
                                …
                              </span>
                            )}
                          </div>
                        </div>

                        <div
                          className="truncate text-[12px] font-medium"
                          style={{ color: "var(--text-primary)" }}
                        >
                          {node.user_preview || t("roadmapUntitledTurn")}
                        </div>

                        <div
                          className="truncate text-[11px]"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {node.assistant_preview ?? t("roadmapNoReply")}
                        </div>
                      </Button>

                      {/* Floating node actions (Fork / Prune) */}
                      {!disabled && (onForkBranch || onPruneBranch) && (
                        <div
                          className={`absolute right-1.5 top-1.5 z-10 flex items-center gap-0.5 rounded-md border px-0.5 py-0.5 transition-opacity duration-150 ${
                            confirmingPrune
                              ? "opacity-100"
                              : "opacity-0 group-hover:opacity-100 focus-within:opacity-100"
                          }`}
                          style={{
                            background: "var(--bg-surface)",
                            borderColor: "var(--border-hairline)",
                          }}
                        >
                          {confirmingPrune ? (
                            <>
                              <Button
                                type="button"
                                disabled={busyNodeId !== null}
                                onClick={() => void handlePrune(node.turn_id)}
                                className="h-5 rounded px-1.5 text-[10.5px] font-medium transition-colors hover:bg-[var(--bg-hover)]"
                                style={{ color: "var(--status-error)" }}
                              >
                                {t("roadmapPruneConfirm")}
                              </Button>
                              <Button
                                type="button"
                                onClick={() => setConfirmPruneId(null)}
                                aria-label={t("cancel")}
                                className="flex h-5 w-5 items-center justify-center rounded transition-colors hover:bg-[var(--bg-hover)]"
                                style={{ color: "var(--text-muted)" }}
                              >
                                <X className="h-3 w-3" />
                              </Button>
                            </>
                          ) : (
                            <>
                              {onForkBranch && (
                                <Button
                                  type="button"
                                  disabled={busyNodeId !== null}
                                  title={t("roadmapForkBranch")}
                                  aria-label={t("roadmapForkBranch")}
                                  onClick={() => void handleFork(node.turn_id)}
                                  className="flex h-5 w-5 items-center justify-center rounded transition-colors hover:bg-[var(--bg-hover)]"
                                  style={{ color: "var(--text-secondary)" }}
                                >
                                  <GitFork className="h-3 w-3" />
                                </Button>
                              )}
                              {onPruneBranch && (
                                <Button
                                  type="button"
                                  disabled={busyNodeId !== null}
                                  title={t("roadmapPruneBranch")}
                                  aria-label={t("roadmapPruneBranch")}
                                  onClick={() =>
                                    setConfirmPruneId(node.turn_id)
                                  }
                                  className="flex h-5 w-5 items-center justify-center rounded transition-colors hover:bg-[var(--bg-hover)]"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  <Trash2 className="h-3 w-3" />
                                </Button>
                              )}
                            </>
                          )}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>

          {/* Footer hint */}
          <div
            className="flex shrink-0 select-none items-center justify-between border-t px-4 py-2 text-[11.5px]"
            style={{
              borderColor: "var(--border-hairline)",
              color: "var(--text-muted)",
            }}
          >
            <span>
              {disabled ? t("roadmapRunningHint") : t("roadmapClickHint")}
            </span>
          </div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
