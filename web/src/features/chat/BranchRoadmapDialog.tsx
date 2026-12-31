import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Dialog } from "@base-ui/react/dialog";
import {
  Crosshair,
  GitBranch,
  Minus,
  Plus,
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
}

const MIN_ZOOM = 0.6;
const MAX_ZOOM = 1.4;
const ZOOM_STEP = 0.15;

export function BranchRoadmapDialog({
  open,
  onOpenChange,
  nodes,
  disabled = false,
  onSelectBranch,
}: BranchRoadmapDialogProps) {
  const { t } = useTranslation();
  const [zoom, setZoom] = useState(1);
  const [selectingId, setSelectingId] = useState<string | null>(null);
  const [viewportEl, setViewportEl] = useState<HTMLDivElement | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const dragRef = useRef<{
    startX: number;
    startY: number;
    scrollLeft: number;
    scrollTop: number;
  } | null>(null);

  useEffect(() => {
    if (!viewportEl) return;
    const handleMouseDown = (event: MouseEvent) => {
      if (
        event.target instanceof HTMLElement &&
        event.target.closest("button")
      ) {
        return;
      }
      dragRef.current = {
        startX: event.clientX,
        startY: event.clientY,
        scrollLeft: viewportEl.scrollLeft,
        scrollTop: viewportEl.scrollTop,
      };
    };
    const handleMouseMove = (event: MouseEvent) => {
      const drag = dragRef.current;
      if (!drag) return;
      viewportEl.scrollLeft = drag.scrollLeft - (event.clientX - drag.startX);
      viewportEl.scrollTop = drag.scrollTop - (event.clientY - drag.startY);
    };
    const handleMouseUp = () => {
      dragRef.current = null;
    };

    viewportEl.addEventListener("mousedown", handleMouseDown);
    window.addEventListener("mousemove", handleMouseMove);
    window.addEventListener("mouseup", handleMouseUp);
    return () => {
      viewportEl.removeEventListener("mousedown", handleMouseDown);
      window.removeEventListener("mousemove", handleMouseMove);
      window.removeEventListener("mouseup", handleMouseUp);
      dragRef.current = null;
    };
  }, [viewportEl]);

  const layout = useMemo(() => computeRoadmapLayout(nodes), [nodes]);
  const activeLeaf = useMemo(
    () => layout.nodes.find((item) => item.isActiveLeaf) ?? layout.nodes[0],
    [layout.nodes],
  );

  const centerOnActive = (targetZoom = zoom) => {
    const el = viewportRef.current;
    if (!el || !activeLeaf) return;
    const targetX =
      (activeLeaf.x + ROADMAP_NODE_WIDTH / 2) * targetZoom -
      el.clientWidth / 2;
    const targetY =
      (activeLeaf.y + ROADMAP_NODE_HEIGHT / 2) * targetZoom -
      el.clientHeight / 2;
    el.scrollTo({
      left: Math.max(0, targetX),
      top: Math.max(0, targetY),
      behavior: "smooth",
    });
  };

  useEffect(() => {
    if (!open) return;
    const timer = window.setTimeout(() => {
      const el = viewportRef.current;
      if (!el || !activeLeaf) return;
      el.scrollLeft = Math.max(
        0,
        (activeLeaf.x + ROADMAP_NODE_WIDTH / 2) * zoom - el.clientWidth / 2,
      );
      el.scrollTop = Math.max(
        0,
        (activeLeaf.y + ROADMAP_NODE_HEIGHT / 2) * zoom - el.clientHeight / 2,
      );
    }, 30);
    return () => window.clearTimeout(timer);
  }, [open, activeLeaf, zoom]);

  const handleSelect = async (turnId: string) => {
    if (disabled || selectingId) return;
    setSelectingId(turnId);
    try {
      await onSelectBranch(turnId);
      onOpenChange(false);
    } finally {
      setSelectingId(null);
    }
  };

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
            className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b px-4 py-3"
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
                onClick={() =>
                  setZoom((prev) =>
                    Math.max(MIN_ZOOM, Number((prev - ZOOM_STEP).toFixed(2))),
                  )
                }
                disabled={zoom <= MIN_ZOOM}
                aria-label={t("roadmapZoomOut")}
                className="flex h-7 w-7 items-center justify-center rounded-lg border transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{ borderColor: "var(--border-hairline)" }}
              >
                <Minus className="h-3.5 w-3.5" />
              </Button>
              <Button
                type="button"
                onClick={() => setZoom(1)}
                className="h-7 min-w-[46px] rounded-lg px-1.5 font-mono text-[11px] transition-colors hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-secondary)" }}
              >
                {Math.round(zoom * 100)}%
              </Button>
              <Button
                type="button"
                onClick={() =>
                  setZoom((prev) =>
                    Math.min(MAX_ZOOM, Number((prev + ZOOM_STEP).toFixed(2))),
                  )
                }
                disabled={zoom >= MAX_ZOOM}
                aria-label={t("roadmapZoomIn")}
                className="flex h-7 w-7 items-center justify-center rounded-lg border transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{ borderColor: "var(--border-hairline)" }}
              >
                <Plus className="h-3.5 w-3.5" />
              </Button>
              <Button
                type="button"
                onClick={() => centerOnActive(zoom)}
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

          {/* Interactive Tree Canvas */}
          <div
            ref={(node) => {
              viewportRef.current = node;
              setViewportEl(node);
            }}
            className="thin-scroll relative min-h-0 flex-1 cursor-grab overflow-auto active:cursor-grabbing"
            style={{ background: "var(--bg-canvas)" }}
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
                className="relative"
                style={{
                  width: layout.width * zoom,
                  height: layout.height * zoom,
                }}
              >
                <div
                  className="relative origin-top-left"
                  style={{
                    width: layout.width,
                    height: layout.height,
                    transform: `scale(${zoom})`,
                  }}
                >
                  {/* SVG Bezier Edges */}
                  <svg
                    width={layout.width}
                    height={layout.height}
                    className="pointer-events-none absolute inset-0"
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
                    const busy = selectingId === node.turn_id;
                    return (
                      <Button
                        key={node.turn_id}
                        type="button"
                        disabled={disabled || selectingId !== null}
                        onClick={() => void handleSelect(node.turn_id)}
                        style={{
                          left: x,
                          top: y,
                          width: ROADMAP_NODE_WIDTH,
                          height: ROADMAP_NODE_HEIGHT,
                          background: "var(--bg-surface)",
                          borderColor: node.is_active
                            ? "var(--accent-warm)"
                            : "var(--border-hairline)",
                          opacity: node.is_active ? 1 : 0.85,
                        }}
                        className="absolute flex flex-col justify-between rounded-xl border px-3 py-2 text-left transition-[border-color,opacity,transform] duration-150 hover:opacity-100 hover:border-[var(--border-strong)] active:scale-[0.99] disabled:cursor-not-allowed"
                      >
                        <div className="flex items-center justify-between gap-2 text-[10.5px]">
                          <span
                            className="font-mono"
                            style={{ color: "var(--text-muted)" }}
                          >
                            #{depth + 1}
                          </span>
                          <div className="flex items-center gap-1.5">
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
                    );
                  })}
                </div>
              </div>
            )}
          </div>

          {/* Footer hint */}
          <div
            className="flex shrink-0 items-center justify-between border-t px-4 py-2 text-[11.5px]"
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
