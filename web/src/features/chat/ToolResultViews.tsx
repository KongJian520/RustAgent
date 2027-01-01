import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, Copy, ExternalLink, Terminal } from "lucide-react";
import { MarkdownRenderer } from "../../components/ui/MarkdownRenderer";

export interface EditDiffData {
  path: string;
  removedLines: string[];
  addedLines: string[];
}

export interface DiffLine {
  key: string;
  kind: "context" | "removed" | "added";
  text: string;
  highlightRange?: [number, number];
}

export interface SearchHitView {
  title: string;
  url: string;
  site?: string;
  summary?: string;
}

export interface SubagentResultViewData {
  label: string;
  mode: "read_only" | "inherit";
  preset: string;
  model: string;
  status: "completed" | "max_steps_reached";
  steps: number;
  toolCalls: number;
  tokens: number;
  summary: string;
}

const SUBAGENT_ENVELOPE_RE =
  /^<subagent\s+([^>]+)>\n([\s\S]*?)\n<\/subagent>$/;
const ATTR_RE = /([a-z_]+)="([^"]*)"/g;

/** Parses the `<subagent ...>...</subagent>` summary envelope. */
export function parseSubagentResult(
  result: string,
): SubagentResultViewData | null {
  const match = SUBAGENT_ENVELOPE_RE.exec(result.replace(/\r\n/g, "\n").trim());
  if (!match?.[1] || match[2] === undefined) return null;
  const attrs: Record<string, string> = {};
  ATTR_RE.lastIndex = 0;
  let attrMatch = ATTR_RE.exec(match[1]);
  while (attrMatch) {
    if (attrMatch[1] && attrMatch[2] !== undefined) {
      attrs[attrMatch[1]] = attrMatch[2];
    }
    attrMatch = ATTR_RE.exec(match[1]);
  }
  const mode = attrs.mode === "inherit" ? "inherit" : "read_only";
  const status =
    attrs.status === "max_steps_reached" ? "max_steps_reached" : "completed";
  return {
    label: attrs.label ?? "",
    mode,
    preset: attrs.preset ?? "",
    model: attrs.model ?? "",
    status,
    steps: Number.parseInt(attrs.steps ?? "0", 10) || 0,
    toolCalls: Number.parseInt(attrs.tool_calls ?? "0", 10) || 0,
    tokens: Number.parseInt(attrs.tokens ?? "0", 10) || 0,
    summary: match[2].trim(),
  };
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
    removedLines:
      oldStr.length > 0 ? oldStr.replace(/\r\n/g, "\n").split("\n") : [],
    addedLines:
      newStr.length > 0 ? newStr.replace(/\r\n/g, "\n").split("\n") : [],
  };
}

/** Computes the differing span `[start, end)` between two single lines. */
export function computeChangedSpan(
  a: string,
  b: string,
): { aSpan?: [number, number]; bSpan?: [number, number] } {
  let prefix = 0;
  const minLen = Math.min(a.length, b.length);
  while (prefix < minLen && a[prefix] === b[prefix]) {
    prefix += 1;
  }
  let suffix = 0;
  while (
    suffix < minLen - prefix &&
    a[a.length - 1 - suffix] === b[b.length - 1 - suffix]
  ) {
    suffix += 1;
  }
  const aEnd = a.length - suffix;
  const bEnd = b.length - suffix;
  return {
    ...(aEnd > prefix ? { aSpan: [prefix, aEnd] as [number, number] } : {}),
    ...(bEnd > prefix ? { bSpan: [prefix, bEnd] as [number, number] } : {}),
  };
}

/**
 * Produces unified diff lines using LCS so unchanged context lines stay neutral
 * while removed/added lines get clear red/green and inline span highlighting.
 */
export function computeUnifiedDiffLines(
  oldLines: readonly string[],
  newLines: readonly string[],
): DiffLine[] {
  const m = oldLines.length;
  const n = newLines.length;

  // Guard against huge edits blowing up O(m*n) memory.
  if (m * n > 40_000) {
    return [
      ...oldLines.map((text, idx) => ({
        key: `rem-${idx + 1}`,
        kind: "removed" as const,
        text,
      })),
      ...newLines.map((text, idx) => ({
        key: `add-${idx + 1}`,
        kind: "added" as const,
        text,
      })),
    ];
  }

  const dp: number[][] = Array.from({ length: m + 1 }, () =>
    new Array<number>(n + 1).fill(0),
  );
  for (let i = m - 1; i >= 0; i -= 1) {
    const row = dp[i];
    const nextRow = dp[i + 1];
    if (!row || !nextRow) continue;
    for (let j = n - 1; j >= 0; j -= 1) {
      if (oldLines[i] === newLines[j]) {
        row[j] = (nextRow[j + 1] ?? 0) + 1;
      } else {
        row[j] = Math.max(nextRow[j] ?? 0, row[j + 1] ?? 0);
      }
    }
  }

  const raw: Omit<DiffLine, "key">[] = [];
  let i = 0;
  let j = 0;
  while (i < m && j < n) {
    if (oldLines[i] === newLines[j]) {
      raw.push({ kind: "context", text: oldLines[i] ?? "" });
      i += 1;
      j += 1;
    } else if ((dp[i + 1]?.[j] ?? 0) >= (dp[i]?.[j + 1] ?? 0)) {
      raw.push({ kind: "removed", text: oldLines[i] ?? "" });
      i += 1;
    } else {
      raw.push({ kind: "added", text: newLines[j] ?? "" });
      j += 1;
    }
  }
  while (i < m) {
    raw.push({ kind: "removed", text: oldLines[i] ?? "" });
    i += 1;
  }
  while (j < n) {
    raw.push({ kind: "added", text: newLines[j] ?? "" });
    j += 1;
  }

  // Pair 1-to-1 adjacent removed/added blocks for inline character highlight.
  let idx = 0;
  while (idx < raw.length) {
    const remStart = idx;
    while (idx < raw.length && raw[idx]?.kind === "removed") idx += 1;
    const remEnd = idx;
    const addStart = idx;
    while (idx < raw.length && raw[idx]?.kind === "added") idx += 1;
    const addEnd = idx;

    const remCount = remEnd - remStart;
    const addCount = addEnd - addStart;
    if (remCount > 0 && remCount === addCount) {
      for (let k = 0; k < remCount; k += 1) {
        const rem = raw[remStart + k];
        const add = raw[addStart + k];
        if (!rem || !add) continue;
        const { aSpan, bSpan } = computeChangedSpan(rem.text, add.text);
        if (aSpan) rem.highlightRange = aSpan;
        if (bSpan) add.highlightRange = bSpan;
      }
    }
    if (remCount === 0 && addCount === 0) {
      idx += 1;
    }
  }

  return raw.map((line, lineNo) => ({
    ...line,
    key: `${line.kind}-${lineNo + 1}`,
  }));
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

function renderDiffText(
  text: string,
  range: [number, number] | undefined,
  markBg: string,
) {
  if (!text) return " ";
  if (!range) return text;
  const [start, end] = range;
  return (
    <>
      {text.slice(0, start)}
      <mark
        className="rounded-sm px-0.5 text-inherit"
        style={{ background: markBg }}
      >
        {text.slice(start, end)}
      </mark>
      {text.slice(end)}
    </>
  );
}

export function CodeDiffView({
  diff,
  resultText,
}: {
  diff: EditDiffData;
  resultText?: string;
}) {
  const lines = computeUnifiedDiffLines(diff.removedLines, diff.addedLines);
  const removedCount = lines.filter((line) => line.kind === "removed").length;
  const addedCount = lines.filter((line) => line.kind === "added").length;

  return (
    <div
      className="mt-2 overflow-hidden rounded-xl border bg-[var(--bg-surface)] text-xs"
      style={{ borderColor: "var(--border-hairline)" }}
    >
      <div
        className="flex items-center justify-between gap-2 border-b px-3 py-1.5 font-mono text-[11px]"
        style={{
          borderColor: "var(--border-hairline)",
          background: "var(--bg-subtle)",
        }}
      >
        <span className="truncate text-[var(--text-secondary)]">
          {diff.path || "edit"}
        </span>
        <span className="flex shrink-0 items-center gap-1.5 font-medium">
          {removedCount > 0 && (
            <span style={{ color: "var(--status-error)" }}>
              -{removedCount}
            </span>
          )}
          {addedCount > 0 && (
            <span style={{ color: "var(--status-run)" }}>+{addedCount}</span>
          )}
        </span>
      </div>
      <div className="thin-scroll max-h-80 overflow-auto py-1 font-mono text-[11.5px] leading-relaxed">
        {lines.map((line) => {
          const isRemoved = line.kind === "removed";
          const isAdded = line.kind === "added";
          const rowBg = isRemoved
            ? "rgba(220, 38, 38, 0.14)"
            : isAdded
              ? "rgba(22, 163, 74, 0.14)"
              : "transparent";
          const gutterBg = isRemoved
            ? "rgba(220, 38, 38, 0.22)"
            : isAdded
              ? "rgba(22, 163, 74, 0.22)"
              : "transparent";
          const markBg = isRemoved
            ? "rgba(220, 38, 38, 0.30)"
            : "rgba(22, 163, 74, 0.30)";
          const sign = isRemoved ? "-" : isAdded ? "+" : " ";
          const signColor = isRemoved
            ? "var(--status-error)"
            : isAdded
              ? "var(--status-run)"
              : "var(--text-muted)";

          return (
            <div
              key={line.key}
              className="flex items-stretch whitespace-pre-wrap break-all"
              style={{
                background: rowBg,
                color:
                  line.kind === "context"
                    ? "var(--text-secondary)"
                    : "var(--text-primary)",
              }}
            >
              <span
                className="flex w-6 shrink-0 select-none items-center justify-center font-semibold"
                style={{ background: gutterBg, color: signColor }}
              >
                {sign}
              </span>
              <span className="min-w-0 flex-1 px-2.5 py-0.5">
                {renderDiffText(line.text, line.highlightRange, markBg)}
              </span>
            </div>
          );
        })}
      </div>
      {resultText && (
        <div
          className="border-t px-3 py-1.5 font-mono text-[11px]"
          style={{
            borderColor: "var(--border-hairline)",
            background: "var(--bg-subtle)",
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
                background: "rgba(220, 38, 38, 0.14)",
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

export function SubagentResultView({ data }: { data: SubagentResultViewData }) {
  const { t } = useTranslation();
  const tokenLabel =
    data.tokens >= 1000
      ? `${(data.tokens / 1000).toFixed(1)}k`
      : String(data.tokens);

  return (
    <div
      className="mt-2 overflow-hidden rounded-xl border bg-[var(--bg-surface)] text-xs"
      style={{ borderColor: "var(--border-hairline)" }}
    >
      <div
        className="flex flex-wrap items-center justify-between gap-2 border-b px-3 py-1.5 font-mono text-[11px]"
        style={{
          borderColor: "var(--border-hairline)",
          background: "var(--bg-subtle)",
        }}
      >
        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
          <span
            className="rounded px-1.5 py-0.5 font-sans text-[10.5px] font-medium"
            style={{
              background: "var(--bg-hover)",
              color: "var(--text-secondary)",
            }}
          >
            {data.mode === "inherit"
              ? t("subagentModeInherit")
              : t("subagentModeReadOnly")}
          </span>
          {data.preset && (
            <span className="text-[var(--text-muted)]">{data.preset}</span>
          )}
          {data.status === "max_steps_reached" && (
            <span
              className="rounded px-1.5 py-0.5 font-sans text-[10.5px]"
              style={{
                background: "rgba(220, 38, 38, 0.12)",
                color: "var(--status-error)",
              }}
            >
              {t("subagentMaxStepsBadge")}
            </span>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-2 tabular-nums text-[var(--text-muted)]">
          <span>{t("subagentSteps", { count: data.steps })}</span>
          <span>{t("subagentToolCalls", { count: data.toolCalls })}</span>
          {data.tokens > 0 && (
            <span>{t("subagentTokens", { value: tokenLabel })}</span>
          )}
        </div>
      </div>
      <div className="thin-scroll max-h-80 overflow-y-auto px-3.5 py-2.5">
        <MarkdownRenderer content={data.summary} variant="compact" />
      </div>
    </div>
  );
}
