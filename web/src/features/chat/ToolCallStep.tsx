import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Collapsible } from "@base-ui/react/collapsible";
import { Check, ChevronRight, ShieldAlert, X } from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import type { ApprovalDecision, PendingApproval } from "../../api/types";
import { formatElapsedMs, useElapsedTimer } from "../../hooks/useElapsedTimer";
import { ApprovalCard } from "./ApprovalBanner";
import type { AssistantStepItem } from "./groupMessages";
import {
  CodeDiffView,
  parseEditDiffArgs,
  parseSubagentResult,
  parseWebSearchResults,
  SubagentResultView,
  TerminalOutputView,
  WebSearchResultsView,
} from "./ToolResultViews";

type ToolStepItem = Extract<AssistantStepItem, { kind: "tool" }>;

const TOOL_LABELS = {
  read: ["toolRead", "toolReading"],
  write: ["toolWrite", "toolWriting"],
  edit: ["toolEdit", "toolEditing"],
  current_time: ["toolCurrentTime", "toolCheckingTime"],
  todo_write: ["toolTodoWrite", "toolTodoWriting"],
  subagent: ["toolSubagent", "toolSubagentRunning"],
} as const;

type ToolLabelKey = (typeof TOOL_LABELS)[keyof typeof TOOL_LABELS][number];

const QUERY_KEYS = [
  "label",
  "path",
  "file_path",
  "filePath",
  "query",
  "pattern",
  "url",
  "command",
  "name",
];

const FILE_ENVELOPE_RE =
  /^<path>([\s\S]*?)<\/path>\n<type>([\s\S]*?)<\/type>\n<content>\n([\s\S]*)\n<\/content>$/;
const VERBATIM_PREFIX = "\\\\?\\";
const VERBATIM_UNC_PREFIX = "\\\\?\\UNC\\";

export interface FileToolEnvelope {
  path: string;
  type: string;
  content: string;
}

/** Removes the Windows verbatim prefix that `canonicalize` adds for display. */
export function normalizeDisplayPath(path: string): string {
  if (path.startsWith(VERBATIM_UNC_PREFIX)) {
    return `\\\\${path.slice(VERBATIM_UNC_PREFIX.length)}`;
  }
  if (path.startsWith(VERBATIM_PREFIX)) {
    return path.slice(VERBATIM_PREFIX.length);
  }
  return path;
}

/** Parses the file-tool result envelope into path/type/content for display. */
export function parseFileEnvelope(result: string): FileToolEnvelope | null {
  const match = FILE_ENVELOPE_RE.exec(result.replace(/\r\n/g, "\n"));
  if (!match) return null;
  const [, path, type, content] = match;
  if (path === undefined || type === undefined || content === undefined) {
    return null;
  }
  return {
    path: normalizeDisplayPath(path),
    type,
    content,
  };
}

function parseArguments(value: unknown): Record<string, unknown> | null {
  if (typeof value === "string") {
    try {
      const parsed: unknown = JSON.parse(value);
      if (parsed !== null && typeof parsed === "object" && !Array.isArray(parsed)) {
        return parsed as Record<string, unknown>;
      }
    } catch {
      return null;
    }
    return null;
  }
  if (value !== null && typeof value === "object" && !Array.isArray(value)) {
    return value as Record<string, unknown>;
  }
  return null;
}

/** Extracts the short argument shown in the collapsed tool-call chip. */
export function toolCallQuery(argumentsValue: unknown): string {
  const record = parseArguments(argumentsValue);
  if (!record) {
    return typeof argumentsValue === "string" ? argumentsValue.trim() : "";
  }

  if (Array.isArray(record.items)) {
    let completed = 0;
    let activeTotal = 0;
    for (const entry of record.items) {
      if (entry && typeof entry === "object" && "status" in entry) {
        const status = (entry as { status?: unknown }).status;
        if (status === "completed") {
          completed += 1;
          activeTotal += 1;
        } else if (status === "pending" || status === "in_progress") {
          activeTotal += 1;
        }
      }
    }
    return `${completed}/${activeTotal}`;
  }

  for (const key of QUERY_KEYS) {
    const value = record[key];
    if (typeof value === "string" && value.trim()) {
      return value.trim();
    }
  }

  for (const value of Object.values(record)) {
    if (typeof value === "string" && value.trim()) {
      return value.trim();
    }
  }

  return Object.keys(record).length > 0 ? JSON.stringify(record) : "";
}

/** Formats tool arguments as the readable request shown in the panel. */
export function toolCallRequest(argumentsValue: unknown): string {
  if (argumentsValue === undefined) return "{}";
  if (typeof argumentsValue === "string") {
    try {
      return JSON.stringify(JSON.parse(argumentsValue), null, 2);
    } catch {
      return argumentsValue;
    }
  }
  try {
    return JSON.stringify(argumentsValue, null, 2);
  } catch {
    return String(argumentsValue);
  }
}

function SwapLabel({
  active,
  children,
}: {
  active: 0 | 1;
  children: [ReactNode, ReactNode];
}) {
  const firstRef = useRef<HTMLSpanElement>(null);
  const secondRef = useRef<HTMLSpanElement>(null);
  const [width, setWidth] = useState<number | null>(null);

  useLayoutEffect(() => {
    const target = active === 0 ? firstRef.current : secondRef.current;
    if (!target) return undefined;
    const measure = () => setWidth(Math.ceil(target.getBoundingClientRect().width));
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(target);
    return () => observer.disconnect();
  }, [active]);

  const layers = [firstRef, secondRef];

  return (
    <span
      style={width === null ? undefined : { width }}
      className="grid shrink-0 overflow-x-clip whitespace-nowrap text-start transition-[width] duration-300 ease-[cubic-bezier(0.23,1,0.32,1)] motion-reduce:transition-none"
    >
      {children.map((layer, index) => (
        <span
          key={index === 0 ? "running" : "settled"}
          ref={layers[index]}
          aria-hidden={active !== index}
          className={`col-start-1 row-start-1 flex w-max items-center gap-1.5 leading-none transition-[opacity,filter] duration-300 ease-[cubic-bezier(0.23,1,0.32,1)] motion-reduce:transition-none ${
            active === index
              ? "opacity-100 blur-none"
              : "pointer-events-none select-none opacity-0 blur-[2px]"
          }`}
        >
          {layer}
        </span>
      ))}
    </span>
  );
}

export function ToolCallStep({
  item,
  pendingApproval,
  onResolveApproval,
}: {
  item: ToolStepItem;
  pendingApproval?: PendingApproval;
  onResolveApproval?: (
    approvalId: string,
    decision: ApprovalDecision,
  ) => Promise<void>;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);

  const hasResult = item.result !== undefined;
  const running = !hasResult;
  const elapsedMs = useElapsedTimer(running);
  const failed = item.result?.is_error ?? false;
  const labelKeys = (
    TOOL_LABELS as Record<string, readonly [ToolLabelKey, ToolLabelKey]>
  )[item.name];
  const label = labelKeys ? t(labelKeys[0]) : item.name;
  const activeLabel = labelKeys
    ? t(labelKeys[1])
    : t("toolRunning", { name: item.name });
  const parsedArgs = parseArguments(item.arguments);
  const query = toolCallQuery(item.arguments);
  const request = toolCallRequest(item.arguments);
  const result = item.result?.content ?? "";
  const fileResult = parseFileEnvelope(result);
  const editDiff =
    item.name === "edit" ? parseEditDiffArgs(parsedArgs) : null;
  const execCommand =
    item.name === "exec" && typeof parsedArgs?.command === "string"
      ? parsedArgs.command.trim()
      : null;
  const searchHits =
    item.name === "search_web" && hasResult && !failed
      ? parseWebSearchResults(result)
      : [];
  const subagentResult =
    item.name === "subagent" && hasResult && !failed
      ? parseSubagentResult(result)
      : null;

  return (
    <Collapsible.Root
      data-slot="tool-call"
      open={open}
      onOpenChange={setOpen}
      className="w-full"
    >
      <Collapsible.Trigger
        aria-busy={running}
        className="flex w-full items-center gap-2 rounded-md py-1 text-[13.5px] text-[var(--text-muted)] outline-none transition-colors hover:text-[var(--text-primary)]"
      >
        <ChevronRight
          className="h-3.5 w-3.5 shrink-0 opacity-60 transition-transform duration-200 ease-[cubic-bezier(0.32,0.72,0,1)] motion-reduce:transition-none"
          style={{ transform: open ? "rotate(90deg)" : "rotate(0deg)" }}
          aria-hidden="true"
        />
        <SwapLabel active={running ? 0 : 1}>
          <span className={running ? "tool-label-shimmer inline-block" : "inline-block"}>
            {activeLabel}
          </span>
          <span>{label}</span>
        </SwapLabel>
        {query && (
          <span className="min-w-0 truncate rounded-md bg-[var(--bg-hover)] px-1.5 py-0.5 font-mono text-[11px] tracking-tight text-[var(--text-secondary)]">
            {query}
          </span>
        )}
        <span className="ml-auto flex shrink-0 items-center justify-end gap-1.5">
          {elapsedMs !== null && (
            <span className="font-mono text-[11px] tabular-nums text-[var(--text-muted)] opacity-75">
              {formatElapsedMs(elapsedMs)}
            </span>
          )}
          {pendingApproval ? (
            <ShieldAlert
              className="h-3.5 w-3.5"
              style={{ color: "var(--accent-warm)" }}
              aria-hidden="true"
            />
          ) : (
            <>
              {!running && (
                <span className="sr-only">
                  {failed ? t("toolFailed") : t("toolCompleted")}
                </span>
              )}
              {!running &&
                (failed ? (
                  <X
                    className="tool-icon-in h-3.5 w-3.5 text-[var(--status-error)]"
                    aria-hidden="true"
                  />
                ) : (
                  <Check
                    className="tool-icon-in h-3.5 w-3.5 text-[var(--status-run)]"
                    aria-hidden="true"
                  />
                ))}
            </>
          )}
        </span>
      </Collapsible.Trigger>

      <AnimatePresence initial={false}>
        {pendingApproval && onResolveApproval && (
          <motion.div
            key={pendingApproval.approval_id}
            initial={{ height: 0, opacity: 0, y: -4 }}
            animate={{ height: "auto", opacity: 1, y: 0 }}
            exit={{ height: 0, opacity: 0, y: -4 }}
            transition={{ duration: 0.2, ease: [0.22, 1, 0.36, 1] }}
            className="overflow-hidden"
          >
            <div className="mb-1.5 mt-1.5">
              <ApprovalCard
                item={pendingApproval}
                onResolve={onResolveApproval}
                inline
              />
            </div>
          </motion.div>
        )}
      </AnimatePresence>

      <Collapsible.Panel className="h-[var(--collapsible-panel-height)] overflow-hidden transition-[height,opacity] duration-200 ease-out data-[ending-style]:h-0 data-[ending-style]:opacity-0 data-[starting-style]:h-0 data-[starting-style]:opacity-0">
        {editDiff ? (
          <CodeDiffView
            diff={editDiff}
            resultText={fileResult ? fileResult.content : result}
          />
        ) : execCommand ? (
          <TerminalOutputView
            command={execCommand}
            output={result}
            failed={failed}
          />
        ) : searchHits.length > 0 ? (
          <WebSearchResultsView hits={searchHits} />
        ) : subagentResult ? (
          <SubagentResultView data={subagentResult} />
        ) : (
          <div className="mt-2 overflow-hidden rounded-2xl bg-[var(--bg-subtle)] text-xs">
            <div className="px-3.5 pb-2 pt-2.5">
              <p className="mb-1 font-mono text-[11px] tracking-tight text-[var(--text-muted)]">
                {t("toolRequest")}
              </p>
              <p className="thin-scroll max-h-48 overflow-y-auto whitespace-pre-wrap break-words font-mono text-[11px] leading-relaxed text-[var(--text-secondary)]">
                {request}
              </p>
            </div>
            <div className="mx-3.5 h-px bg-[var(--border-hairline)]" />
            <div className="px-3.5 pb-2.5 pt-2">
              <div className="mb-1 flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
                <p className="font-mono text-[11px] tracking-tight text-[var(--text-muted)]">
                  {t("toolResult")}
                </p>
                {fileResult && (
                  <span className="break-all font-mono text-[10.5px] text-[var(--text-muted)]">
                    {t("toolPath")}: {fileResult.path}
                  </span>
                )}
              </div>
              <p className="thin-scroll max-h-80 overflow-y-auto whitespace-pre-wrap break-words font-mono text-[11.5px] leading-relaxed text-[var(--text-primary)]">
                {fileResult ? fileResult.content : result}
              </p>
            </div>
          </div>
        )}
      </Collapsible.Panel>
    </Collapsible.Root>
  );
}
