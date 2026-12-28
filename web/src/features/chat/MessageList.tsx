import { useEffect, useRef } from "react";
import type { Message } from "../../api/types";
import { MessageItem } from "./MessageItem";

interface MessageListProps {
  messages: Message[];
  hasSession: boolean;
  loading: boolean;
}

export function MessageList({
  messages,
  hasSession,
  loading,
}: MessageListProps) {
  const bottomRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [messages.length]);

  if (!hasSession) {
    return (
      <div className="fade-in flex flex-1 flex-col items-center justify-center px-6 text-center">
        <h1 className="editorial-title text-3xl text-[var(--text-primary)]">
          ai-harness-rs
        </h1>
        <p className="mt-2 max-w-md text-sm text-[var(--text-secondary)]">
          Create or select a session from the sidebar to begin a conversation.
        </p>
      </div>
    );
  }

  if (loading) {
    return (
      <div className="flex flex-1 items-center justify-center text-sm text-[var(--text-muted)]">
        Loading conversation...
      </div>
    );
  }

  if (messages.length === 0) {
    return (
      <div className="flex flex-1 items-center justify-center px-6 text-center text-sm text-[var(--text-muted)]">
        Send a message to start this session.
      </div>
    );
  }

  return (
    <div className="thin-scroll flex-1 overflow-y-auto px-5 py-6">
      <div className="mx-auto flex w-full max-w-[720px] flex-col gap-5">
        {messages.map((message, index) => (
          <MessageItem key={index} message={message} />
        ))}
        <div ref={bottomRef} />
      </div>
    </div>
  );
}
