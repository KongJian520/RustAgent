import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { ArrowRight, Square } from "lucide-react";

interface StoppedRunProps {
  words: readonly string[];
  reason: string;
  onContinue?: () => void;
  onDiscard?: () => void;
}

export function StoppedRun({
  words,
  reason,
  onContinue,
  onDiscard,
}: StoppedRunProps) {
  const { t } = useTranslation();

  return (
    <div
      data-slot="stopped-run"
      className="flex w-full flex-col gap-3"
    >
      <p className="text-[13.5px] leading-relaxed text-[var(--text-primary)]">
        <span>{words.join(" ")}</span>
        <span
          aria-hidden="true"
          className="ml-1 inline-block h-[1em] w-[2px] translate-y-[0.15em] rounded-full bg-[var(--text-muted)] opacity-40"
        />
      </p>

      <div className="flex flex-wrap items-center gap-2">
        <span className="inline-flex items-center gap-1.5 rounded-full bg-[var(--bg-subtle)] px-2.5 py-1 font-mono text-[11px] tracking-tight text-[var(--text-muted)]">
          <Square className="h-2.5 w-2.5 fill-current" aria-hidden="true" />
          {reason}
        </span>

        <Button
          type="button"
          disabled={!onContinue}
          onClick={onContinue}
          className="ml-auto flex h-7 items-center gap-1 rounded-full px-2.5 text-xs font-medium text-[var(--text-secondary)] transition-[background-color,color,transform] duration-150 hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] active:scale-[0.96] disabled:pointer-events-none disabled:opacity-40 motion-reduce:transition-none"
        >
          {t("stoppedContinue")}
          <ArrowRight className="h-3 w-3" aria-hidden="true" />
        </Button>
        <Button
          type="button"
          disabled={!onDiscard}
          onClick={onDiscard}
          className="flex h-7 items-center rounded-full px-2.5 text-xs font-medium text-[var(--text-muted)] transition-[background-color,color,transform] duration-150 hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] active:scale-[0.96] disabled:pointer-events-none disabled:opacity-40 motion-reduce:transition-none"
        >
          {t("stoppedDiscard")}
        </Button>
      </div>
    </div>
  );
}
