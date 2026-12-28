import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { Message, TokenUsage } from "../../api/types";
import { ChatWidthResizeHandles } from "../../components/ChatWidthResizeHandles";
import { ConversationMinimap } from "../../components/ConversationMinimap";
import { MarkdownRenderer } from "../../components/ui/MarkdownRenderer";
import { ScrollPane } from "../../components/ui/ScrollPane";
import type { StoppedRunState, StreamState } from "./chatReducer";
import { groupMessages } from "./groupMessages";
import { AssistantTurnItem, UserMessageItem } from "./MessageItem";
import { StoppedRun } from "./StoppedRun";
import { ToolCallStep } from "./ToolCallStep";

interface MessageListProps {
  messages: Message[];
  streams: StreamState[];
  hasSession: boolean;
  loading: boolean;
  sessionUsage: TokenUsage;
  providerLabel?: string;
  modelLabel?: string;
  regenerateDisabled: boolean;
  stoppedRun: StoppedRunState | null;
  onRegenerate: (prompt: string) => Promise<void> | void;
  onDismissStoppedRun: () => void;
}

function messageText(message: Message): string {
  return message.parts
    .filter(
      (part): part is { type: "text"; text: string } =>
        part.type === "text",
    )
    .map((part) => part.text)
    .join("\n")
    .trim();
}

export function MessageList({
  messages,
  streams,
  hasSession,
  loading,
  sessionUsage,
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
  const groups = useMemo(() => groupMessages(messages), [messages]);
  const { promptsByGroup, lastUserPrompt, lastAssistantIndex } = useMemo(() => {
    let lastPrompt = "";
    let lastAssistant = -1;
    const prompts = groups.map((group, index) => {
      if (group.kind === "user") {
        lastPrompt = messageText(group.message);
        return null;
      }
      lastAssistant = index;
      return lastPrompt;
    });
    return {
      promptsByGroup: prompts,
      lastUserPrompt: lastPrompt,
      lastAssistantIndex: lastAssistant,
    };
  }, [groups]);
  const stoppedWords = stoppedRun
    ? (stoppedRun.text.trim() || stoppedRun.reasoning.trim())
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
    bottomRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [messages.length, streamSignature]);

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
      <div className="flex flex-1 items-center justify-center text-[13px] text-[var(--text-muted)]">
        {t("loadingConversation")}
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
            {groups.map((group, index) =>
              group.kind === "user" ? (
                <div
                  key={`u-${index}`}
                  data-turn-id={groupTurnIds[index] ?? undefined}
                  className="scroll-mt-6"
                >
                  <UserMessageItem message={group.message} />
                </div>
              ) : (
                <AssistantTurnItem
                  key={`a-${index}`}
                  group={group}
                  isLatest={index === lastAssistantIndex}
                  sessionUsage={sessionUsage}
                  providerLabel={providerLabel}
                  modelLabel={modelLabel}
                  regenerateDisabled={regenerateDisabled}
                  onRegenerate={
                    promptsByGroup[index]
                      ? () => onRegenerate(promptsByGroup[index] as string)
                      : undefined
                  }
                />
              ),
            )}
            {streams.map((stream) => {
              // Streams restored from older state snapshots may lack the field.
              const liveToolCalls = stream.tool_calls ?? [];
              return (
                <div
                  key={stream.turn_id}
                  className="fade-in flex flex-col gap-2"
                >
                  <div className="flex items-center gap-2 text-[11px] font-medium uppercase tracking-wider text-[var(--text-muted)]">
                    <span className="dot-pulse h-1.5 w-1.5 rounded-full bg-[var(--accent-warm)]" />
                    {t("streamingLabel")}
                  </div>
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
            {stoppedRun && (
              <StoppedRun
                words={stoppedWords}
                reason={t("stoppedReason")}
                onContinue={
                  lastUserPrompt && !regenerateDisabled
                    ? () => {
                        onDismissStoppedRun();
                        void onRegenerate(lastUserPrompt);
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
