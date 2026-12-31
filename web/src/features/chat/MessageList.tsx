import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useVirtualizer } from "@tanstack/react-virtual";
import type {
  ApprovalDecision,
  BranchPoint,
  Message,
  PendingApproval,
} from "../../api/types";
import { ChatWidthResizeHandles } from "../../components/ChatWidthResizeHandles";
import { ConversationMinimap } from "../../components/ConversationMinimap";
import { MarkdownRenderer } from "../../components/ui/MarkdownRenderer";
import { ScrollPane } from "../../components/ui/ScrollPane";
import { SectionErrorBoundary } from "../../components/ui/SectionErrorBoundary";
import type { StoppedRunState, StreamState } from "./chatReducer";
import { groupMessages, shouldHideAssistantActions } from "./groupMessages";
import { AssistantTurnItem, UserMessageItem } from "./MessageItem";
import { StoppedRun } from "./StoppedRun";
import { ToolCallStep } from "./ToolCallStep";

interface MessageListProps {
  sessionId?: string | null;
  messages: Message[];
  streams: StreamState[];
  hasSession: boolean;
  loading: boolean;
  turnRunning: boolean;
  turnCancelled?: boolean;
  activeTurnId: string | null;
  providerLabel?: string;
  modelLabel?: string;
  regenerateDisabled: boolean;
  stoppedRun: StoppedRunState | null;
  branches?: readonly BranchPoint[];
  pendingApprovalsByCallId?: ReadonlyMap<string, PendingApproval>;
  onResolveApproval?: (
    approvalId: string,
    decision: ApprovalDecision,
  ) => Promise<void>;
  onEditMessage?: (turnId: string, content: string) => Promise<void> | void;
  onSelectBranch?: (turnId: string) => Promise<void> | void;
  onRegenerate: (turnId?: string) => Promise<void> | void;
  onContinue?: () => Promise<void> | void;
  onDismissStoppedRun: () => void;
}

export const MessageList = memo(function MessageList({
  sessionId,
  messages,
  streams,
  hasSession,
  loading,
  turnRunning,
  turnCancelled = false,
  activeTurnId,
  providerLabel,
  modelLabel,
  regenerateDisabled,
  stoppedRun,
  branches,
  pendingApprovalsByCallId,
  onResolveApproval,
  onEditMessage,
  onSelectBranch,
  onRegenerate,
  onContinue,
  onDismissStoppedRun,
}: MessageListProps) {
  const { t } = useTranslation();
  const bottomRef = useRef<HTMLDivElement | null>(null);
  const messagesColRef = useRef<HTMLDivElement | null>(null);
  const [viewportEl, setViewportEl] = useState<HTMLDivElement | null>(null);
  const stickToBottomRef = useRef(true);
  const needsInitialJumpRef = useRef(true);
  const groups = useMemo(() => groupMessages(messages), [messages]);
  const branchByTurnId = useMemo(() => {
    const map = new Map<string, BranchPoint>();
    for (const point of branches ?? []) {
      map.set(point.active_turn_id, point);
    }
    return map;
  }, [branches]);
  const lastAssistantIndex = useMemo(() => {
    let lastAssistant = -1;
    for (let index = groups.length - 1; index >= 0; index -= 1) {
      if (groups[index]?.kind === "assistant_turn") {
        lastAssistant = index;
        break;
      }
    }
    return lastAssistant;
  }, [groups]);
  // The backend now persists cancelled partial output as a durable assistant
  // message. Suppress a legacy stopped-run fallback when that durable message
  // already exists so the partial reply is never rendered twice.
  const visibleStoppedRun =
    stoppedRun &&
    !messages.some(
      (message) =>
        message.role === "assistant" &&
        message.turn_id === stoppedRun.turn_id,
    )
      ? stoppedRun
      : null;
  const stoppedWords = visibleStoppedRun
    ? (visibleStoppedRun.text.trim() || visibleStoppedRun.reasoning.trim())
        .split(/\s+/)
        .filter(Boolean)
    : [];
  const { groupKeys, groupTurnIds, groupToTurnId, turnIdToGroupIndex, lastTurnId } =
    useMemo(() => {
      const seenKeys = new Map<string, number>();
      const keys: string[] = [];
      const turnIds: Array<string | null> = [];
      const ownerTurnIds: Array<string | null> = [];
      const indexByTurn = new Map<string, number>();
      let turnIndex = 0;
      let currentTurnId: string | null = null;

      for (let i = 0; i < groups.length; i += 1) {
        const group = groups[i];
        const baseKey =
          group.kind === "user"
            ? group.message.turn_id
              ? `u-${group.message.turn_id}`
              : `u-legacy-${i}`
            : group.turnId
              ? `a-${group.turnId}`
              : `a-legacy-${i}`;
        const count = seenKeys.get(baseKey) ?? 0;
        seenKeys.set(baseKey, count + 1);
        keys.push(count === 0 ? baseKey : `${baseKey}-${count}`);

        if (group.kind === "user") {
          const turnId = `turn-${turnIndex++}`;
          currentTurnId = turnId;
          turnIds.push(turnId);
          ownerTurnIds.push(turnId);
          indexByTurn.set(turnId, i);
        } else {
          turnIds.push(null);
          ownerTurnIds.push(currentTurnId);
        }
      }

      return {
        groupKeys: keys,
        groupTurnIds: turnIds,
        groupToTurnId: ownerTurnIds,
        turnIdToGroupIndex: indexByTurn,
        lastTurnId: currentTurnId,
      };
    }, [groups]);

  const virtualizer = useVirtualizer({
    count: groups.length,
    getScrollElement: () => viewportEl,
    estimateSize: (index) => (groups[index]?.kind === "user" ? 72 : 180),
    getItemKey: (index) => groupKeys[index] ?? index,
    overscan: 6,
    gap: 24,
  });

  const virtualItems = virtualizer.getVirtualItems();
  const totalSize = virtualizer.getTotalSize();

  const activeMinimapTurnId = useMemo(() => {
    if (!lastTurnId) return null;
    if (!viewportEl || virtualItems.length === 0) return lastTurnId;
    if (
      viewportEl.scrollHeight - viewportEl.scrollTop - viewportEl.clientHeight <
      28
    ) {
      return lastTurnId;
    }
    const anchorOffset = Math.min(140, viewportEl.clientHeight * 0.25);
    const anchorScroll = viewportEl.scrollTop + anchorOffset;
    let bestTurnId: string | null = null;
    for (const item of virtualItems) {
      const owner = groupToTurnId[item.index];
      if (owner && bestTurnId === null) {
        bestTurnId = owner;
      }
      if (item.start <= anchorScroll) {
        if (owner) bestTurnId = owner;
      } else {
        break;
      }
    }
    return bestTurnId ?? lastTurnId;
  }, [viewportEl, virtualItems, groupToTurnId, lastTurnId]);

  const handleJumpToTurn = useCallback(
    (turnId: string, behavior: ScrollBehavior) => {
      const groupIndex = turnIdToGroupIndex.get(turnId);
      if (groupIndex === undefined) return;
      if (turnId !== lastTurnId) {
        stickToBottomRef.current = false;
      }
      virtualizer.scrollToIndex(groupIndex, {
        align: "start",
        behavior: behavior === "smooth" ? "smooth" : "auto",
      });
    },
    [turnIdToGroupIndex, lastTurnId, virtualizer],
  );

  const streamSignature = streams
    .map((s) => `${s.turn_id}:${s.last_stream_index}`)
    .join("|");

  useEffect(() => {
    void sessionId;
    needsInitialJumpRef.current = true;
    stickToBottomRef.current = true;
  }, [sessionId]);

  useEffect(() => {
    if (loading) {
      needsInitialJumpRef.current = true;
    }
  }, [loading]);

  useEffect(() => {
    if (!viewportEl) return;
    const onScroll = () => {
      const distanceFromBottom =
        viewportEl.scrollHeight - viewportEl.scrollTop - viewportEl.clientHeight;
      stickToBottomRef.current = distanceFromBottom < 96;
    };
    viewportEl.addEventListener("scroll", onScroll, { passive: true });
    return () => viewportEl.removeEventListener("scroll", onScroll);
  }, [viewportEl]);

  useEffect(() => {
    void sessionId;
    void streamSignature;
    void totalSize;
    if (!viewportEl || loading) return;
    if (needsInitialJumpRef.current) {
      if (groups.length > 0 && streams.length === 0) {
        virtualizer.scrollToIndex(groups.length - 1, { align: "end" });
      }
      viewportEl.scrollTop = viewportEl.scrollHeight;
      needsInitialJumpRef.current = false;
      stickToBottomRef.current = true;
      return;
    }
    if (stickToBottomRef.current) {
      viewportEl.scrollTop = viewportEl.scrollHeight;
    }
  }, [
    viewportEl,
    loading,
    sessionId,
    groups.length,
    streams.length,
    streamSignature,
    totalSize,
    virtualizer,
  ]);

  if (!hasSession) {
    return (
      <div className="fade-in flex flex-1 flex-col items-center justify-center px-6 text-center">
        <h1 className="editorial-title text-[34px] text-[var(--text-primary)]">
          {t("emptyTitle")}
        </h1>
        <p className="mt-2 max-w-md text-[13.5px] text-[var(--text-secondary)]">
          {t("emptySubtitle")}
        </p>
      </div>
    );
  }

  if (loading) {
    return (
      <div
        role="status"
        aria-label={t("loadingConversation")}
        className="skeleton-delayed flex-1 overflow-hidden px-5 py-6"
      >
        <div className="chat-width-col flex flex-col gap-7" aria-hidden="true">
          <div className="flex justify-end">
            <div className="h-10 w-[52%] animate-pulse rounded-2xl bg-[var(--bg-subtle)] motion-reduce:animate-none" />
          </div>
          <div className="flex flex-col gap-2.5">
            <div className="h-3.5 w-[92%] animate-pulse rounded-md bg-[var(--bg-hover)] motion-reduce:animate-none" />
            <div className="h-3.5 w-[78%] animate-pulse rounded-md bg-[var(--bg-hover)] motion-reduce:animate-none" />
            <div className="h-3.5 w-[56%] animate-pulse rounded-md bg-[var(--bg-hover)] motion-reduce:animate-none" />
          </div>
          <div className="flex justify-end">
            <div className="h-9 w-[38%] animate-pulse rounded-2xl bg-[var(--bg-subtle)] motion-reduce:animate-none" />
          </div>
          <div className="flex flex-col gap-2.5">
            <div className="h-3.5 w-[84%] animate-pulse rounded-md bg-[var(--bg-hover)] motion-reduce:animate-none" />
            <div className="h-3.5 w-[62%] animate-pulse rounded-md bg-[var(--bg-hover)] motion-reduce:animate-none" />
          </div>
        </div>
      </div>
    );
  }

  if (messages.length === 0 && streams.length === 0) {
    return (
      <div className="flex flex-1 items-center justify-center px-6 text-center text-[13px] text-[var(--text-muted)]">
        {t("startConversation")}
      </div>
    );
  }

  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <ConversationMinimap
        messages={messages}
        viewportEl={viewportEl}
        activeTurnId={activeMinimapTurnId}
        onJumpToTurn={handleJumpToTurn}
      />
      <ScrollPane
        className="min-h-0 flex-1"
        viewportRef={setViewportEl}
        viewportClassName="h-full overflow-y-auto px-5 py-6"
        contentClassName="w-full"
        contentStyle={{ minWidth: 0 }}
      >
        <div ref={messagesColRef} className="chat-width-col relative">
          <ChatWidthResizeHandles containerRef={messagesColRef} />
          <div className="chat-width-content flex flex-col">
            {groups.length > 0 && (
              <div
                className="relative w-full"
                style={{ height: `${totalSize}px` }}
              >
                {virtualItems.map((virtualItem) => {
                  const index = virtualItem.index;
                  const group = groups[index];
                  if (!group) return null;
                  const key = groupKeys[index] ?? String(virtualItem.key);

                  if (group.kind === "user") {
                    return (
                      <div
                        key={key}
                        data-index={index}
                        ref={virtualizer.measureElement}
                        data-turn-id={groupTurnIds[index] ?? undefined}
                        className="absolute left-0 top-0 w-full scroll-mt-6"
                        style={{
                          transform: `translateY(${virtualItem.start}px)`,
                        }}
                      >
                        <SectionErrorBoundary resetKeys={[key]}>
                          <UserMessageItem
                            message={group.message}
                            branch={
                              group.message.turn_id
                                ? branchByTurnId.get(group.message.turn_id)
                                : undefined
                            }
                            editDisabled={regenerateDisabled}
                            onEdit={onEditMessage}
                            onSelectBranch={onSelectBranch}
                          />
                        </SectionErrorBoundary>
                      </div>
                    );
                  }

                  const canRegenerate =
                    group.turnId !== null || index === lastAssistantIndex;
                  return (
                    <div
                      key={key}
                      data-index={index}
                      ref={virtualizer.measureElement}
                      className="absolute left-0 top-0 w-full"
                      style={{
                        transform: `translateY(${virtualItem.start}px)`,
                      }}
                    >
                      <SectionErrorBoundary resetKeys={[key]}>
                        <AssistantTurnItem
                          group={group}
                          hideActions={shouldHideAssistantActions(
                            groups,
                            index,
                            {
                              activeTurnId,
                              turnRunning,
                            },
                          )}
                          providerLabel={providerLabel}
                          modelLabel={modelLabel}
                          regenerateDisabled={regenerateDisabled}
                          canRegenerate={canRegenerate}
                          pendingApprovalsByCallId={pendingApprovalsByCallId}
                          onResolveApproval={onResolveApproval}
                          onRegenerate={onRegenerate}
                          onContinue={
                            turnCancelled && index === lastAssistantIndex
                              ? onContinue
                              : undefined
                          }
                        />
                      </SectionErrorBoundary>
                    </div>
                  );
                })}
              </div>
            )}
            {(streams.length > 0 || visibleStoppedRun) && (
              <div
                className={`flex flex-col gap-6 ${groups.length > 0 ? "mt-6" : ""}`}
              >
                {streams.map((stream) => {
                  // Streams restored from older state snapshots may lack the field.
                  const liveToolCalls = stream.tool_calls ?? [];
                  return (
                    <div
                      key={stream.turn_id}
                      className="fade-in flex flex-col gap-2"
                    >
                      {stream.reasoning && (
                        <div className="border-l-2 border-[var(--border-strong)] pl-4">
                          <MarkdownRenderer
                            content={stream.reasoning}
                            variant="compact"
                          />
                        </div>
                      )}
                      {liveToolCalls.length > 0 && (
                        <div className="space-y-1">
                          {liveToolCalls.map((toolCall) => (
                            <SectionErrorBoundary
                              key={toolCall.call_id}
                              label={toolCall.name}
                            >
                              <ToolCallStep
                                item={{
                                  kind: "tool",
                                  call_id: toolCall.call_id,
                                  name: toolCall.name,
                                  arguments: toolCall.arguments,
                                }}
                                pendingApproval={pendingApprovalsByCallId?.get(
                                  toolCall.call_id,
                                )}
                                onResolveApproval={onResolveApproval}
                              />
                            </SectionErrorBoundary>
                          ))}
                        </div>
                      )}
                      {stream.text && <MarkdownRenderer content={stream.text} />}
                    </div>
                  );
                })}
                {visibleStoppedRun && (
                  <StoppedRun
                    words={stoppedWords}
                    reason={t("stoppedReason")}
                    onContinue={
                      !regenerateDisabled && onContinue
                        ? () => {
                            void onContinue();
                          }
                        : undefined
                    }
                    onDiscard={onDismissStoppedRun}
                  />
                )}
              </div>
            )}
          </div>
          <div ref={bottomRef} />
        </div>
      </ScrollPane>
    </div>
  );
});
