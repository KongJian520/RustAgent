import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, Copy, ExternalLink, Terminal } from "lucide-react";

export interface EditDiffData {
  path: string;
  removedLines: string[];
  addedLines: string[];
}

export interface SearchHitView {
  title: string;
  url: string;
  site?: string;
  summary?: string;
}

/** Extracts `edit` tool old/new strings into a clean diff preview. */
export function parseEditDiffArgs(
  args: Record<string, unknown> | null,
): EditDiffData | null {
  if (!args) return null;
  const oldStr =
    typeof args.old_string === "string"
      ? args.old_string
      : typeof args.old_text === "string"
        ? args.old_text
        : null;
  const newStr =
    typeof args.new_string === "string"
      ? args.new_string
      : typeof args.new_text === "string"
        ? args.new_text
        : null;
  if (oldStr === null || newStr === null) return null;
  const path =
    typeof args.path === "string"
      ? args.path
      : typeof args.file_path === "string"
        ? args.file_path
        : "";
  return {
    path,
    removedLines: oldStr.length > 0 ? oldStr.replace(/\r\n/g, "\n").split("\n") : [],
    addedLines: newStr.length > 0 ? newStr.replace(/\r\n/g, "\n").split("\n") : [],
  };
}

const UNTRUSTED_INNER_RE =
  /<untrusted_web_content\b[^>]*>\n([\s\S]*?)\n<\/untrusted_web_content\b[^>]*>/i;

function isSafeHttpUrl(raw: string): boolean {
  try {
    const parsed = new URL(raw);
    return parsed.protocol === "http:" || parsed.protocol === "https:";
  } catch {
    return false;
  }
}

/** Parses `search_web` tool output into structured clickable source cards. */
export function parseWebSearchResults(result: string): SearchHitView[] {
  const normalized = result.replace(/\r\n/g, "\n");
  const inner = UNTRUSTED_INNER_RE.exec(normalized)?.[1] ?? normalized;
  const lines = inner.split("\n");
  const items: SearchHitView[] = [];
  let current: Partial<SearchHitView> | null = null;

  const flush = () => {
    if (current?.title && current.url && isSafeHttpUrl(current.url)) {
      items.push({
        title: current.title,
        url: current.url,
        ...(current.site ? { site: current.site } : {}),
        ...(current.summary ? { summary: current.summary } : {}),
      });
    }
    current = null;
  };

  for (const rawLine of lines) {
    const titleMatch = /^\d+\.\s+(.+)$/.exec(rawLine.trim());
    if (titleMatch?.[1]) {
      flush();
      current = { title: titleMatch[1].trim() };
      continue;
    }
    if (!current) continue;
    const trimmed = rawLine.trim();
    if (trimmed.startsWith("URL:")) {
      current.url = trimmed.slice(4).trim();
    } else if (trimmed.startsWith("Site:")) {
      current.site = trimmed.slice(5).trim();
    } else if (trimmed.startsWith("Summary:")) {
      current.summary = trimmed.slice(8).trim();
    }
  }
  flush();
  return items;
}

export function CodeDiffView({
  diff,
  resultText,
}: {
  diff: EditDiffData;
  resultText: string;
}) {
  return (
    <div className="mt-2 overflow-hidden rounded-xl border bg-[var(--bg-subtle)] text-xs" style={{ borderColor: "var(--border-hairline)" }}>
      <div
        className="flex items-center justify-between gap-2 border-b px-3 py-1.5 font-mono text-[11px]"
        style={{ borderColor: "var(--border-hairline)" }}
      >
        <span className="truncate text-[var(--text-secondary)]">
          {diff.path || "edit"}
        </span>
        <span className="flex shrink-0 items-center gap-1.5">
          {diff.removedLines.length > 0 && (
            <span style={{ color: "var(--status-error)" }}>
              -{diff.removedLines.length}
            </span>
          )}
          {diff.addedLines.length > 0 && (
            <span style={{ color: "var(--status-run)" }}>
              +{diff.addedLines.length}
            </span>
          )}
        </span>
      </div>
      <div className="thin-scroll max-h-80 overflow-auto py-1 font-mono text-[11.5px] leading-relaxed">
        {diff.removedLines
          .map((text, lineNo) => ({ key: `rem-${lineNo + 1}`, text }))
          .map((entry) => (
            <div
              key={entry.key}
              className="flex whitespace-pre-wrap break-all px-3 py-0.5"
              style={{
                background: "rgba(220, 38, 38, 0.08)",
                color: "var(--text-primary)",
              }}
            >
              <span
                className="mr-2 select-none"
                style={{ color: "var(--status-error)" }}
              >
                -
              </span>
              <span>{entry.text || " "}</span>
            </div>
          ))}
        {diff.addedLines
          .map((text, lineNo) => ({ key: `add-${lineNo + 1}`, text }))
          .map((entry) => (
            <div
              key={entry.key}
              className="flex whitespace-pre-wrap break-all px-3 py-0.5"
              style={{
                background: "rgba(22, 163, 74, 0.08)",
                color: "var(--text-primary)",
              }}
            >
              <span
                className="mr-2 select-none"
                style={{ color: "var(--status-run)" }}
              >
                +
              </span>
              <span>{entry.text || " "}</span>
            </div>
          ))}
      </div>
      {resultText && (
        <div
          className="border-t px-3 py-1.5 font-mono text-[11px]"
          style={{
            borderColor: "var(--border-hairline)",
            color: "var(--text-muted)",
          }}
        >
          {resultText}
        </div>
      )}
    </div>
  );
}

export function TerminalOutputView({
  command,
  output,
  failed,
}: {
  command: string;
  output: string;
  failed: boolean;
}) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);

  const handleCopy = () => {
    void navigator.clipboard?.writeText(output || command).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    });
  };

  return (
    <div
      className="mt-2 overflow-hidden rounded-xl border text-xs"
      style={{
        borderColor: "var(--border-hairline)",
        background: "var(--bg-canvas)",
      }}
    >
      <div
        className="flex items-center justify-between gap-2 border-b px-3 py-1.5 font-mono text-[11px]"
        style={{
          borderColor: "var(--border-hairline)",
          background: "var(--bg-subtle)",
        }}
      >
        <div className="flex min-w-0 items-center gap-1.5 text-[var(--text-primary)]">
          <Terminal className="h-3 w-3 shrink-0 text-[var(--text-muted)]" />
          <span className="truncate">$ {command}</span>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {failed && (
            <span
              className="rounded px-1.5 py-0.5 text-[10px]"
              style={{
                background: "rgba(220, 38, 38, 0.1)",
                color: "var(--status-error)",
              }}
            >
              {t("toolFailed")}
            </span>
          )}
          <button
            type="button"
            onClick={handleCopy}
            aria-label={t("copy")}
            className="flex h-5 w-5 items-center justify-center rounded text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {copied ? (
              <Check className="h-3 w-3 text-[var(--status-run)]" />
            ) : (
              <Copy className="h-3 w-3" />
            )}
          </button>
        </div>
      </div>
      <pre className="thin-scroll max-h-80 overflow-auto whitespace-pre-wrap break-words px-3 py-2 font-mono text-[11.5px] leading-relaxed text-[var(--text-primary)]">
        {output || "(no output)"}
      </pre>
    </div>
  );
}

export function WebSearchResultsView({ hits }: { hits: SearchHitView[] }) {
  return (
    <div
      className="mt-2 divide-y overflow-hidden rounded-xl border bg-[var(--bg-surface)]"
      style={{ borderColor: "var(--border-hairline)" }}
    >
      {hits.map((hit) => (
        <a
          key={hit.url}
          href={hit.url}
          target="_blank"
          rel="noopener noreferrer"
          className="block px-3.5 py-2.5 transition-colors hover:bg-[var(--bg-hover)]"
        >
          <div className="flex items-start justify-between gap-2">
            <span className="text-[12.5px] font-medium text-[var(--text-primary)]">
              {hit.title}
            </span>
            <ExternalLink className="mt-0.5 h-3 w-3 shrink-0 text-[var(--text-muted)]" />
          </div>
          <div className="mt-0.5 truncate font-mono text-[10.5px] text-[var(--text-muted)]">
            {hit.site ? `${hit.site} · ${hit.url}` : hit.url}
          </div>
          {hit.summary && (
            <p className="mt-1 line-clamp-2 text-[11.5px] leading-relaxed text-[var(--text-secondary)]">
              {hit.summary}
            </p>
          )}
        </a>
      ))}
    </div>
  );
}
