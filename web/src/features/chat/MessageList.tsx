import { useEffect, useRef } from "react";
import type { Message } from "../../api/types";
import type { Messages } from "../../i18n";
import type { StreamState } from "./chatReducer";
import { MessageItem } from "./MessageItem";

interface MessageListProps {
  messages: Message[];
  streams: StreamState[];
  hasSession: boolean;
  loading: boolean;
  t: Messages;
}

export function MessageList({
  messages,
  streams,
  hasSession,
  loading,
  t,
}: MessageListProps) {
  const bottomRef = useRef<HTMLDivElement | null>(null);
  const streamSignature = streams
    .map((s) => `${s.turn_id}:${s.last_stream_index}`)
    .join("|");

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [messages.length, streamSignature]);

  if (!hasSession) {
    return (
      <div className="fade-in flex flex-1 flex-col items-center justify-center px-6 text-center">
        <h1 className="editorial-title text-3xl text-[var(--text-primary)]">
          {t.emptyTitle}
        </h1>
        <p className="mt-2 max-w-md text-sm text-[var(--text-secondary)]">
          {t.emptySubtitle}
        </p>
      </div>
    );
  }

  if (loading) {
    return (
      <div className="flex flex-1 items-center justify-center text-sm text-[var(--text-muted)]">
        {t.loadingConversation}
      </div>
    );
  }

  if (messages.length === 0 && streams.length === 0) {
    return (
      <div className="flex flex-1 items-center justify-center px-6 text-center text-sm text-[var(--text-muted)]">
        {t.startConversation}
      </div>
    );
  }

  return (
    <div className="thin-scroll flex-1 overflow-y-auto px-5 py-6">
      <div className="mx-auto flex w-full max-w-[720px] flex-col gap-5">
        {messages.map((message, index) => (
          <MessageItem key={index} message={message} t={t} />
        ))}
        {streams.map((stream) => (
          <div key={stream.turn_id} className="fade-in flex flex-col gap-2">
            <div className="flex items-center gap-2 text-[11px] font-medium uppercase tracking-wider text-[var(--text-muted)]">
              <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-[var(--accent-warm)]" />
              {t.streamingLabel}
            </div>
            {stream.reasoning && (
              <div className="rounded-lg border border-dashed border-[var(--border-strong)] bg-[var(--bg-subtle)] px-3 py-2 text-xs text-[var(--text-secondary)]">
                <div className="whitespace-pre-wrap break-words">
                  {stream.reasoning}
                </div>
              </div>
            )}
            {stream.text && (
              <div className="whitespace-pre-wrap break-words text-sm leading-relaxed text-[var(--text-primary)]">
                {stream.text}
              </div>
            )}
          </div>
        ))}
        <div ref={bottomRef} />
      </div>
    </div>
  );
}
