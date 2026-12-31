import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Menu } from "@base-ui/react/menu";
import { Popover } from "@base-ui/react/popover";
import {
  ArrowRight,
  Check,
  Copy,
  Database,
  Download,
  MoreHorizontal,
  RefreshCw,
} from "lucide-react";
import type { TokenUsage } from "../../api/types";
import { formatTokenCompact } from "./ContextMeter";
import { computeUsageBreakdown, formatCacheHitRate } from "./usageDetails";

interface MessageActionsProps {
  text: string;
  usage: TokenUsage | null;
  providerLabel?: string;
  modelLabel?: string;
  onRegenerate?: () => Promise<void> | void;
  regenerateDisabled?: boolean;
  onContinue?: () => Promise<void> | void;
  className?: string;
}

const BUTTON_BASE =
  "h-7 w-7 rounded-full text-[var(--text-muted)] outline-none transition-[background-color,color,transform] duration-150 hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] active:scale-[0.96] focus-visible:ring-1 focus-visible:ring-[var(--border-strong)] disabled:pointer-events-none disabled:opacity-35 motion-reduce:transition-none";

const ICON_SWAP =
  "col-start-1 row-start-1 h-3.5 w-3.5 transition-[opacity,transform,filter] duration-200 ease-[cubic-bezier(0.2,0,0,1)] motion-reduce:transition-none";

async function writeClipboard(text: string): Promise<void> {
  if (navigator.clipboard?.writeText) {
    await navigator.clipboard.writeText(text);
    return;
  }

  const textarea = document.createElement("textarea");
  textarea.value = text;
  textarea.style.position = "fixed";
  textarea.style.opacity = "0";
  document.body.appendChild(textarea);
  textarea.select();
  const copied = document.execCommand("copy");
  textarea.remove();
  if (!copied) throw new Error("copy failed");
}

function downloadMarkdown(text: string): void {
  const blob = new Blob([text], { type: "text/markdown;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = "assistant-reply.md";
  anchor.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 0);
}

function UsageRow({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-baseline justify-between gap-6">
      <span className="text-[var(--text-muted)]">{label}</span>
      <span className="text-right text-[var(--text-primary)]">{value}</span>
    </div>
  );
}

export function MessageActions({
  text,
  usage,
  providerLabel,
  modelLabel,
  onRegenerate,
  regenerateDisabled = false,
  onContinue,
  className,
}: MessageActionsProps) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);
  const [regenerating, setRegenerating] = useState(false);
  const [continuing, setContinuing] = useState(false);
  const copiedTimerRef = useRef<number>(0);

  useEffect(() => {
    return () => {
      if (copiedTimerRef.current) {
        window.clearTimeout(copiedTimerRef.current);
      }
    };
  }, []);

  const handleCopy = async () => {
    if (!text) return;
    try {
      await writeClipboard(text);
      setCopied(true);
      if (copiedTimerRef.current) {
        window.clearTimeout(copiedTimerRef.current);
      }
      copiedTimerRef.current = window.setTimeout(() => {
        copiedTimerRef.current = 0;
        setCopied(false);
      }, 2000);
    } catch {
      setCopied(false);
    }
  };

  const handleRegenerate = async () => {
    if (!onRegenerate || regenerateDisabled || regenerating) return;
    setRegenerating(true);
    try {
      await onRegenerate();
    } finally {
      setRegenerating(false);
    }
  };

  const handleContinue = async () => {
    if (!onContinue || regenerateDisabled || continuing) return;
    setContinuing(true);
    try {
      await onContinue();
    } finally {
      setContinuing(false);
    }
  };

  const usageBreakdown = usage ? computeUsageBreakdown(usage) : null;

  return (
    <div
      data-slot="message-actions"
      className={`flex w-full flex-wrap items-center gap-1 ${className ?? ""}`}
    >
      <Button
        type="button"
        aria-label={copied ? t("copiedResponse") : t("copyResponse")}
        disabled={!text}
        onClick={() => void handleCopy()}
        className={`grid place-items-center ${BUTTON_BASE}`}
        style={{ color: copied ? "var(--status-run)" : undefined }}
      >
        <Copy
          aria-hidden="true"
          className={`${ICON_SWAP} ${
            copied
              ? "scale-[0.25] opacity-0 blur-[4px]"
              : "scale-100 opacity-100 blur-none"
          }`}
        />
        <Check
          aria-hidden="true"
          className={`${ICON_SWAP} ${
            copied
              ? "scale-100 opacity-100 blur-none"
              : "scale-[0.25] opacity-0 blur-[4px]"
          }`}
        />
      </Button>

      <Button
        type="button"
        aria-label={t("regenerateResponse")}
        disabled={!onRegenerate || regenerateDisabled || regenerating}
        onClick={() => void handleRegenerate()}
        className={`flex items-center justify-center ${BUTTON_BASE}`}
      >
        <RefreshCw
          aria-hidden="true"
          className={`h-3.5 w-3.5 ${
            regenerating ? "animate-spin motion-reduce:animate-none" : ""
          }`}
        />
      </Button>

      {onContinue && (
        <Button
          type="button"
          disabled={regenerateDisabled || continuing}
          onClick={() => void handleContinue()}
          className="inline-flex h-7 items-center gap-1 rounded-full bg-[var(--bg-subtle)] px-2.5 text-xs font-medium text-[var(--text-secondary)] outline-none transition-[background-color,color,transform] duration-150 hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] active:scale-[0.96] focus-visible:ring-1 focus-visible:ring-[var(--border-strong)] disabled:pointer-events-none disabled:opacity-40 motion-reduce:transition-none"
        >
          <span>{t("continueResponse")}</span>
          <ArrowRight className="h-3 w-3" aria-hidden="true" />
        </Button>
      )}

      <Menu.Root>
        <Menu.Trigger
          type="button"
          aria-label={t("moreResponseActions")}
          className={`flex items-center justify-center ${BUTTON_BASE}`}
        >
          <MoreHorizontal aria-hidden="true" className="h-3.5 w-3.5" />
        </Menu.Trigger>
        <Menu.Portal>
          <Menu.Positioner
            side="bottom"
            align="start"
            sideOffset={6}
            className="z-[90]"
          >
            <Menu.Popup className="popover-surface min-w-[172px] origin-[var(--transform-origin)] rounded-xl p-1.5 outline-none transition-[opacity,transform] duration-100 data-[starting-style]:scale-95 data-[starting-style]:opacity-0 data-[ending-style]:scale-95 data-[ending-style]:opacity-0">
              <Menu.Item
                disabled={!text}
                onClick={() => downloadMarkdown(text)}
                className="flex cursor-default select-none items-center gap-2 rounded-lg px-2.5 py-1.5 text-sm leading-none text-[var(--text-secondary)] outline-none data-[highlighted]:bg-[var(--bg-hover)] data-[highlighted]:text-[var(--text-primary)] data-[disabled]:opacity-40"
              >
                <Download aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />
                <span>{t("exportMarkdown")}</span>
              </Menu.Item>
            </Menu.Popup>
          </Menu.Positioner>
        </Menu.Portal>
      </Menu.Root>

      {usage && usageBreakdown && (
        <Popover.Root>
          <Popover.Trigger className="flex h-7 shrink-0 items-center gap-1.5 rounded-lg bg-[var(--bg-subtle)] px-2 font-mono text-[11px] tabular-nums text-[var(--text-secondary)] outline-none transition-colors hover:bg-[var(--bg-active)] hover:text-[var(--text-primary)] focus-visible:ring-1 focus-visible:ring-[var(--border-strong)]">
            <Database
              className="h-3.5 w-3.5 shrink-0"
              style={{ color: "var(--accent-warm)" }}
              aria-hidden="true"
            />
            <span>
              {t("usageLabel")}{" "}
              {formatTokenCompact(usageBreakdown.totalTokens)} tok
            </span>
          </Popover.Trigger>
          <Popover.Portal>
            <Popover.Positioner
              side="top"
              align="end"
              sideOffset={8}
              className="z-[90]"
            >
              <Popover.Popup className="popover-surface min-w-[276px] origin-[var(--transform-origin)] rounded-xl px-3.5 py-3 font-mono text-[11.5px] leading-none outline-none transition-[opacity,transform] duration-150 data-[starting-style]:scale-95 data-[starting-style]:opacity-0 data-[ending-style]:scale-95 data-[ending-style]:opacity-0">
                <div className="flex flex-col gap-2.5">
                  <UsageRow
                    label={t("usageProviderModel")}
                    value={`${providerLabel ?? "—"} / ${modelLabel ?? "—"}`}
                  />
                  <div className="h-px bg-[var(--border-hairline)]" />
                  <UsageRow
                    label={t("usageCacheHit")}
                    value={formatCacheHitRate(usageBreakdown.cacheHitRate)}
                  />
                  <UsageRow
                    label={t("usageUncachedInput")}
                    value={`${usageBreakdown.uncachedInputTokens.toLocaleString()} tok`}
                  />
                  <UsageRow
                    label={t("usageCacheRead")}
                    value={`${usageBreakdown.cachedTokens.toLocaleString()} tok`}
                  />
                  <UsageRow
                    label={t("usageCacheWrite")}
                    value={`${usageBreakdown.cacheCreationTokens.toLocaleString()} tok`}
                  />
                  <UsageRow
                    label={t("usageReasoning")}
                    value={`${usageBreakdown.reasoningTokens.toLocaleString()} tok`}
                  />
                  <UsageRow
                    label={t("tokensOutput")}
                    value={`${usageBreakdown.completionTokens.toLocaleString()} tok`}
                  />
                  <div className="h-px bg-[var(--border-hairline)]" />
                  <UsageRow
                    label={t("tokensTotal")}
                    value={`${usageBreakdown.totalTokens.toLocaleString()} tok`}
                  />
                </div>
              </Popover.Popup>
            </Popover.Positioner>
          </Popover.Portal>
        </Popover.Root>
      )}
    </div>
  );
}
