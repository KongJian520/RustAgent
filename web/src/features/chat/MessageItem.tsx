import type { ContentPart, Message } from "../../api/types";
import type { Messages } from "../../i18n";

interface MessageItemProps {
  message: Message;
  t: Messages;
}

function renderPart(part: ContentPart, index: number, t: Messages) {
  switch (part.type) {
    case "text":
      return (
        <div
          key={index}
          className="whitespace-pre-wrap break-words text-sm leading-relaxed text-[var(--text-primary)]"
        >
          {part.text}
        </div>
      );
    case "reasoning":
      return (
        <details
          key={index}
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-3 py-2 text-xs text-[var(--text-secondary)]"
        >
          <summary className="cursor-pointer select-none font-medium text-[var(--text-muted)]">
            {t.reasoning}
          </summary>
          <div className="mt-1.5 whitespace-pre-wrap break-words">
            {part.text}
          </div>
        </details>
      );
    case "tool_call":
      return (
        <details
          key={index}
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-3 py-2 text-xs text-[var(--text-secondary)]"
        >
          <summary className="cursor-pointer select-none font-mono text-[11px] text-[var(--accent-warm)]">
            tool_call · {part.name}
          </summary>
          <pre className="mt-1.5 overflow-x-auto whitespace-pre-wrap break-words font-mono text-[11px]">
            {JSON.stringify(part.arguments, null, 2)}
          </pre>
        </details>
      );
    case "tool_result":
      return (
        <details
          key={index}
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-3 py-2 text-xs text-[var(--text-secondary)]"
        >
          <summary className="cursor-pointer select-none font-mono text-[11px] text-[var(--text-muted)]">
            tool_result · {part.name}
            {part.is_error ? " (error)" : ""}
          </summary>
          <pre className="mt-1.5 overflow-x-auto whitespace-pre-wrap break-words font-mono text-[11px]">
            {part.content}
          </pre>
        </details>
      );
  }
}

export function MessageItem({ message, t }: MessageItemProps) {
  const isUser = message.role === "user";

  if (isUser) {
    return (
      <div className="fade-in flex justify-end">
        <div className="max-w-[82%] rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-4 py-2.5">
          {message.parts.map((part, index) => renderPart(part, index, t))}
        </div>
      </div>
    );
  }

  return (
    <div className="fade-in flex flex-col gap-2">
      <div className="text-[11px] font-medium uppercase tracking-wider text-[var(--text-muted)]">
        {message.role}
      </div>
      <div className="space-y-2">
        {message.parts.map((part, index) => renderPart(part, index, t))}
      </div>
    </div>
  );
}
