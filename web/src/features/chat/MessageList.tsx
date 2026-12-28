import { useEffect, useMemo, useRef } from "react";
import { useTranslation } from "react-i18next";
import type { Message } from "../../api/types";
import { MarkdownRenderer } from "../../components/ui/MarkdownRenderer";
import type { StreamState } from "./chatReducer";
import { groupMessages } from "./groupMessages";
import { AssistantTurnItem, UserMessageItem } from "./MessageItem";

interface MessageListProps {
  messages: Message[];
  streams: StreamState[];
  hasSession: boolean;
  loading: boolean;
}

export function MessageList({
  messages,
  streams,
  hasSession,
  loading,
}: MessageListProps) {
  const { t } = useTranslation();
  const bottomRef = useRef<HTMLDivElement | null>(null);
  const groups = useMemo(() => groupMessages(messages), [messages]);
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
    <div className="thin-scroll flex-1 overflow-y-auto px-5 py-6">
      <div className="mx-auto flex w-full max-w-[680px] flex-col gap-6">
        {groups.map((group, index) =>
          group.kind === "user" ? (
            <UserMessageItem key={`u-${index}`} message={group.message} />
          ) : (
            <AssistantTurnItem key={`a-${index}`} group={group} />
          ),
        )}
        {streams.map((stream) => (
          <div key={stream.turn_id} className="fade-in flex flex-col gap-2">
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
            {stream.text && <MarkdownRenderer content={stream.text} />}
          </div>
        ))}
        <div ref={bottomRef} />
      </div>
    </div>
  );
}
