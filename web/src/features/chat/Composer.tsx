import { useRef, useState, type KeyboardEvent, type FormEvent } from "react";
import type { Messages } from "../../i18n";

interface ComposerProps {
  disabled: boolean;
  sending: boolean;
  t: Messages;
  onSend: (content: string) => Promise<void>;
}

export function Composer({ disabled, sending, t, onSend }: ComposerProps) {
  const [draft, setDraft] = useState("");
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);

  const resize = () => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 160)}px`;
  };

  const submit = async () => {
    const content = draft.trim();
    if (!content || disabled || sending) return;
    setDraft("");
    if (textareaRef.current) {
      textareaRef.current.style.height = "auto";
    }
    await onSend(content);
  };

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    void submit();
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void submit();
    }
  };

  return (
    <div className="shrink-0 px-5 pb-4 pt-2">
      <form
        onSubmit={handleSubmit}
        className="surface-card mx-auto flex w-full max-w-[720px] items-end gap-2 rounded-2xl p-2.5 transition-colors focus-within:border-[var(--border-strong)]"
      >
        <textarea
          ref={textareaRef}
          rows={1}
          value={draft}
          disabled={disabled || sending}
          onChange={(e) => {
            setDraft(e.target.value);
            resize();
          }}
          onKeyDown={handleKeyDown}
          placeholder={
            disabled ? t.selectSessionPlaceholder : t.messagePlaceholder
          }
          className="max-h-40 min-h-[36px] flex-1 resize-none bg-transparent px-2 py-1.5 text-sm text-[var(--text-primary)] placeholder:text-[var(--text-muted)] outline-none disabled:opacity-50"
        />
        <button
          type="submit"
          disabled={disabled || sending || !draft.trim()}
          className="shrink-0 rounded-xl bg-[var(--accent-solid)] px-3.5 py-2 text-xs font-medium text-[var(--accent-solid-text)] transition-opacity disabled:opacity-35"
        >
          {sending ? t.sending : t.send}
        </button>
      </form>
    </div>
  );
}
