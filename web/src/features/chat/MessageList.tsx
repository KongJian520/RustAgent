import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { Message } from "../../api/types";
import { ChatWidthResizeHandles } from "../../components/ChatWidthResizeHandles";
import { ConversationMinimap } from "../../components/ConversationMinimap";
import { MarkdownRenderer } from "../../components/ui/MarkdownRenderer";
import { ScrollPane } from "../../components/ui/ScrollPane";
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
  activeTurnId: string | null;
  providerLabel?: string;
  modelLabel?: string;
  regenerateDisabled: boolean;
  stoppedRun: StoppedRunState | null;
  onRegenerate: (turnId?: string) => Promise<void> | void;
  onDismissStoppedRun: () => void;
}

export function MessageList({
  sessionId,
  messages,
  streams,
  hasSession,
  loading,
  turnRunning,
  activeTurnId,
  providerLabel,
  modelLabel,
  regenerateDisabled,
  stoppedRun,
  onRegenerate,
  onDismissStoppedRun,
}: MessageListProps) {
  const { t } = useTranslation();
  const bottomRef = useRef<HTMLDivElement | null>(null);
  const messagesColRef = useRef<HTMLDivElement | null>(null);
  const [viewportEl, setViewportEl] = useState<HTMLDivElement | null>(null);
  const stickToBottomRef = useRef(true);
  const needsInitialJumpRef = useRef(true);
  const groups = useMemo(() => groupMessages(messages), [messages]);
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
  const groupTurnIds = useMemo(() => {
    let turnIndex = 0;
    return groups.map((group) =>
      group.kind === "user" ? `turn-${turnIndex++}` : null,
    );
  }, [groups]);
  const streamSignature = streams
    .map((s) => `${s.turn_id}:${s.last_stream_index}`)
    .join("|");

  useEffect(() => {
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
    if (!viewportEl || loading) return;
    if (needsInitialJumpRef.current) {
      viewportEl.scrollTop = viewportEl.scrollHeight;
      needsInitialJumpRef.current = false;
      stickToBottomRef.current = true;
      return;
    }
    if (stickToBottomRef.current) {
      viewportEl.scrollTop = viewportEl.scrollHeight;
    }
  }, [viewportEl, loading, sessionId, messages.length, streamSignature]);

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
      <ConversationMinimap messages={messages} viewportEl={viewportEl} />
      <ScrollPane
        className="min-h-0 flex-1"
        viewportRef={setViewportEl}
        viewportClassName="h-full overflow-y-auto px-5 py-6"
        contentClassName="w-full"
        contentStyle={{ minWidth: 0 }}
      >
        <div ref={messagesColRef} className="chat-width-col relative">
          <ChatWidthResizeHandles containerRef={messagesColRef} />
          <div className="chat-width-content flex flex-col gap-6">
            {groups.map((group, index) => {
              if (group.kind === "user") {
                return (
                  <div
                    key={`u-${index}`}
                    data-turn-id={groupTurnIds[index] ?? undefined}
                    className="scroll-mt-6"
                  >
                    <UserMessageItem message={group.message} />
                  </div>
                );
              }
              const turnId = group.turnId;
              // Explicit ids can always target their user turn; the latest
              // legacy (untagged) group uses the backend's latest-turn
              // fallback, while older legacy groups cannot be addressed.
              const onRegenerateForTurn =
                turnId !== null
                  ? () => onRegenerate(turnId)
                  : index === lastAssistantIndex
                    ? () => onRegenerate()
                    : undefined;
              return (
                <AssistantTurnItem
                  key={`a-${index}`}
                  group={group}
                  hideActions={shouldHideAssistantActions(
                    groups,
                    index,
                    { activeTurnId, turnRunning },
                  )}
                  providerLabel={providerLabel}
                  modelLabel={modelLabel}
                  regenerateDisabled={regenerateDisabled}
                  onRegenerate={onRegenerateForTurn}
                />
              );
            })}
            {streams.map((stream) => {
              // Streams restored from older state snapshots may lack the field.
              const liveToolCalls = stream.tool_calls ?? [];
              return (
                <div
                  key={stream.turn_id}
                  className="fade-in flex flex-col gap-2"
                >
                  {stream.reasoning && (
                    <div className="border-l-2 border-[var(--border-strong)] pl-3 text-[12.5px] leading-relaxed text-[var(--text-secondary)]">
                      <div className="whitespace-pre-wrap break-words">
                        {stream.reasoning}
                      </div>
                    </div>
                  )}
                  {liveToolCalls.length > 0 && (
                    <div className="space-y-1">
                      {liveToolCalls.map((toolCall) => (
                        <ToolCallStep
                          key={toolCall.call_id}
                          item={{
                            kind: "tool",
                            call_id: toolCall.call_id,
                            name: toolCall.name,
                            arguments: toolCall.arguments,
                          }}
                        />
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
                  !regenerateDisabled
                    ? () => {
                        // No prompt resend: regenerate rewinds the cancelled
                        // turn through the dedicated endpoint. The fallback is
                        // dismissed by the 202 handler or the new turn_started.
                        void onRegenerate(visibleStoppedRun.turn_id);
                      }
                    : undefined
                }
                onDiscard={onDismissStoppedRun}
              />
            )}
          </div>
          <div ref={bottomRef} />
        </div>
      </ScrollPane>
    </div>
  );
}
