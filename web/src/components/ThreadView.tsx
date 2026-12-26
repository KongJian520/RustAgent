import { useCallback, useRef, useState, type MutableRefObject, type RefObject } from "react";
import { Collapsible } from "@base-ui/react/collapsible";
import { Tabs } from "@base-ui/react/tabs";
import {
  ComposerPrimitive,
  MessagePrimitive,
  ThreadPrimitive,
  useAuiState,
  type ReasoningMessagePartComponent,
  type TextMessagePartComponent,
  type ToolCallMessagePartComponent,
} from "@assistant-ui/react";
import { AnimatePresence, motion } from "motion/react";
import {
  ArrowUp,
  BookmarkCheck,
  Check,
  CheckCircle2,
  ChevronDown,
  Code2,
  Compass,
  Copy,
  FileText,
  Link2,
  Loader2,
  Paperclip,
  RotateCcw,
  Sparkles,
  Square,
  Terminal,
} from "lucide-react";
import { useWorkbenchStore } from "../store/workbenchStore";
import { ComposerAttachmentsStrip, MessageAttachmentList } from "./AttachmentChips";
import { ChatWidthResizeHandles } from "./ChatWidthResizeHandles";
import { ContextMeter } from "./ContextMeter";
import { ConversationMinimap } from "./ConversationMinimap";
import { getDomainPluginByMode } from "../sdk/registry";
import { MarkdownRenderer } from "./MarkdownRenderer";
import { PluginErrorBoundary } from "./PluginErrorBoundary";
import { ModelAvatarHoverCard } from "./ModelAvatar";
import { ModelSelector } from "./ModelSelector";
import type { SteerIntent, UploadedFileItem } from "../types/protocol";

interface BlackboardFactPayload {
  description: string;
  evidence?: string[];
  tags?: string[];
}

interface BlackboardIntentPayload {
  description: string;
  from?: string[];
  lane?: string;
  after?: string[];
  waiting_on?: string;
}

interface BlackboardCompletePayload {
  description: string;
  from?: string[];
}

interface BlackboardRetractPayload {
  id: string;
  reason?: string;
}

interface BlackboardContractPayload {
  fact?: BlackboardFactPayload;
  facts?: BlackboardFactPayload[];
  intents?: BlackboardIntentPayload[];
  complete?: BlackboardCompletePayload;
  retract?: BlackboardRetractPayload[];
  abandon?: BlackboardRetractPayload[] | string;
  clear_waiting?: string[];
  noop?: string | boolean;
}

const CONTRACT_KEYS = new Set([
  "fact",
  "facts",
  "intents",
  "complete",
  "retract",
  "abandon",
  "clear_waiting",
  "noop",
]);

type TextOrBoardSegment =
  | { type: "prose"; text: string }
  | { type: "blackboard"; payload: BlackboardContractPayload; rawJson: string };

/** Scans text for balanced JSON objects matching the blackboard contract and splits them out. */
function splitBlackboardBlocks(raw: string): TextOrBoardSegment[] {
  const segments: TextOrBoardSegment[] = [];
  let cursor = 0;
  let i = 0;

  while (i < raw.length) {
    if (raw[i] !== "{") {
      i++;
      continue;
    }
    let depth = 0;
    let inStr = false;
    let escaped = false;
    let end = -1;
    for (let j = i; j < raw.length; j++) {
      const ch = raw[j];
      if (inStr) {
        if (escaped) {
          escaped = false;
        } else if (ch === "\\") {
          escaped = true;
        } else if (ch === '"') {
          inStr = false;
        }
        continue;
      }
      if (ch === '"') {
        inStr = true;
      } else if (ch === "{") {
        depth++;
      } else if (ch === "}") {
        depth--;
        if (depth === 0) {
          end = j;
          break;
        }
      }
    }

    if (end !== -1) {
      const candidate = raw.slice(i, end + 1);
      try {
        const parsed = JSON.parse(candidate) as unknown;
        if (
          parsed &&
          typeof parsed === "object" &&
          !Array.isArray(parsed) &&
          Object.keys(parsed as Record<string, unknown>).some((k) => CONTRACT_KEYS.has(k))
        ) {
          // Strip optional surrounding ```json ... ``` fence
          let segStart = i;
          let segEnd = end + 1;
          const before = raw.slice(cursor, i);
          const fenceBefore = before.match(/```(?:json)?\s*$/i);
          const after = raw.slice(end + 1);
          const fenceAfter = after.match(/^\s*```/);
          if (fenceBefore && fenceAfter) {
            segStart = i - fenceBefore[0].length;
            segEnd = end + 1 + fenceAfter[0].length;
          }
          const prose = raw.slice(cursor, segStart).trim();
          if (prose) {
            segments.push({ type: "prose", text: prose });
          }
          segments.push({
            type: "blackboard",
            payload: parsed as BlackboardContractPayload,
            rawJson: candidate,
          });
          cursor = segEnd;
          i = segEnd;
          continue;
        }
      } catch {
        // Not valid JSON; keep scanning
      }
    }
    i++;
  }

  const tail = raw.slice(cursor).trim();
  if (tail) {
    segments.push({ type: "prose", text: tail });
  }
  return segments;
}

function BlackboardCard({
  payload,
  rawJson,
}: {
  payload: BlackboardContractPayload;
  rawJson: string;
}) {
  const [showRaw, setShowRaw] = useState(false);

  const facts: BlackboardFactPayload[] = [];
  if (payload.fact && typeof payload.fact.description === "string") {
    facts.push(payload.fact);
  }
  if (Array.isArray(payload.facts)) {
    for (const f of payload.facts) {
      if (f && typeof f.description === "string") facts.push(f);
    }
  }
  const intents = Array.isArray(payload.intents)
    ? payload.intents.filter((it) => it && typeof it.description === "string")
    : [];
  const complete =
    payload.complete && typeof payload.complete.description === "string"
      ? payload.complete
      : null;
  const retracts = Array.isArray(payload.retract) ? payload.retract : [];
  const abandons = Array.isArray(payload.abandon) ? payload.abandon : [];
  const abandonReason = typeof payload.abandon === "string" ? payload.abandon : null;

  const isComplete = Boolean(complete);
  const isPlan = intents.length > 0 && facts.length === 0 && !isComplete;

  const headerTitle = isComplete
    ? "黑板结论 · 目标已达成"
    : facts.length > 0 && intents.length > 0
      ? "黑板沉淀与规划"
      : facts.length > 0
        ? "黑板沉淀 · 新增事实"
        : isPlan
          ? `黑板规划 · ${intents.length} 条探索方向`
          : retracts.length > 0 || abandons.length > 0 || abandonReason
            ? "黑板状态更新"
            : "黑板同步";

  const accentBorder = isComplete
    ? "rgba(22, 163, 74, 0.3)"
    : isPlan
      ? "rgba(37, 99, 235, 0.25)"
      : "var(--border-hairline)";
  const headerBg = isComplete
    ? "rgba(22, 163, 74, 0.06)"
    : isPlan
      ? "rgba(37, 99, 235, 0.05)"
      : "var(--bg-subtle)";

  return (
    <div
      className="my-2.5 rounded-xl border overflow-hidden text-[13px]"
      style={{ background: "var(--bg-surface)", borderColor: accentBorder }}
    >
      <div
        className="px-3 py-2 flex items-center justify-between gap-2 border-b"
        style={{ background: headerBg, borderColor: "var(--border-hairline)" }}
      >
        <div className="flex items-center gap-2 min-w-0">
          {isComplete ? (
            <CheckCircle2 className="w-3.5 h-3.5 shrink-0" style={{ color: "#15803d" }} />
          ) : isPlan ? (
            <Compass className="w-3.5 h-3.5 shrink-0" style={{ color: "#2563eb" }} />
          ) : facts.length > 0 ? (
            <BookmarkCheck className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--accent-warm)" }} />
          ) : (
            <RotateCcw className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--text-muted)" }} />
          )}
          <span className="text-[12px] font-medium truncate" style={{ color: "var(--text-primary)" }}>
            {headerTitle}
          </span>
        </div>
        <button
          type="button"
          onClick={() => setShowRaw((v) => !v)}
          className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-[10.5px] transition-colors hover:bg-black/5 shrink-0"
          style={{ color: "var(--text-muted)" }}
        >
          <Code2 className="w-3 h-3" />
          <span>{showRaw ? "隐藏 JSON" : "JSON"}</span>
        </button>
      </div>

      <div className="p-3 space-y-3">
        {complete && (
          <div className="space-y-1.5">
            {Array.isArray(complete.from) && complete.from.length > 0 && (
              <div className="flex items-center gap-1.5 flex-wrap">
                <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                  依据事实
                </span>
                {complete.from.map((fid) => (
                  <span
                    key={fid}
                    className="font-mono text-[10.5px] px-1.5 py-0.5 rounded font-medium"
                    style={{ background: "rgba(22, 163, 74, 0.1)", color: "#15803d" }}
                  >
                    {fid}
                  </span>
                ))}
              </div>
            )}
            <p className="leading-[1.65] break-words" style={{ color: "var(--text-primary)" }}>
              {complete.description}
            </p>
          </div>
        )}

        {facts.map((fact, idx) => (
          <div key={`fact-${idx}`} className="space-y-2">
            <div className="flex items-start justify-between gap-2">
              <p className="leading-[1.65] break-words flex-1" style={{ color: "var(--text-primary)" }}>
                {fact.description}
              </p>
              {Array.isArray(fact.tags) && fact.tags.length > 0 && (
                <div className="flex items-center gap-1 shrink-0 flex-wrap justify-end">
                  {fact.tags.map((tag) => (
                    <span
                      key={tag}
                      className="font-mono text-[10.5px] px-1.5 py-0.5 rounded font-medium"
                      style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}
                    >
                      #{tag}
                    </span>
                  ))}
                </div>
              )}
            </div>

            {Array.isArray(fact.evidence) && fact.evidence.length > 0 && (
              <Collapsible.Root
                className="rounded-lg border overflow-hidden"
                style={{ background: "var(--bg-canvas)", borderColor: "var(--border-hairline)" }}
              >
                <Collapsible.Trigger className="w-full px-2.5 py-1.5 flex items-center justify-between gap-2 text-left text-[11px] group">
                  <span className="font-medium" style={{ color: "var(--text-muted)" }}>
                    证据链 ({fact.evidence.length} 条)
                  </span>
                  <ChevronDown
                    className="w-3.5 h-3.5 transition-transform group-data-[panel-open]:rotate-180"
                    style={{ color: "var(--text-muted)" }}
                  />
                </Collapsible.Trigger>
                <Collapsible.Panel
                  className="border-t px-2.5 py-2 space-y-1.5 max-h-56 overflow-y-auto thin-scroll"
                  style={{ borderColor: "var(--border-hairline)" }}
                >
                  {fact.evidence.map((ev, evIdx) => (
                    <div
                      key={`ev-${evIdx}`}
                      className="flex items-start gap-2 font-mono text-[11px] leading-relaxed"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      <span
                        className="shrink-0 text-[10px] mt-0.5 px-1 rounded"
                        style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                      >
                        {evIdx + 1}
                      </span>
                      <span className="break-all whitespace-pre-wrap">{ev}</span>
                    </div>
                  ))}
                </Collapsible.Panel>
              </Collapsible.Root>
            )}
          </div>
        ))}

        {intents.length > 0 && (
          <div className="space-y-1.5">
            {facts.length > 0 && (
              <div className="text-[11px] font-medium" style={{ color: "var(--text-muted)" }}>
                下一步探索方向 ({intents.length})
              </div>
            )}
            <div className="space-y-1.5">
              {intents.map((intent, idx) => (
                <div
                  key={`intent-${idx}`}
                  className="rounded-lg border px-2.5 py-2 space-y-1"
                  style={{ background: "var(--bg-canvas)", borderColor: "var(--border-hairline)" }}
                >
                  <div className="flex items-center gap-1.5 flex-wrap">
                    <span
                      className="font-mono text-[10px] px-1.5 py-0.5 rounded font-medium"
                      style={{ background: "rgba(37, 99, 235, 0.1)", color: "#2563eb" }}
                    >
                      方向 {idx + 1}
                    </span>
                    {intent.lane && (
                      <span
                        className="font-mono text-[10px] px-1.5 py-0.5 rounded"
                        style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                      >
                        lane: {intent.lane}
                      </span>
                    )}
                    {Array.isArray(intent.from) &&
                      intent.from.map((fid) => (
                        <span
                          key={fid}
                          className="font-mono text-[10px] px-1.5 py-0.5 rounded"
                          style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}
                        >
                          from {fid}
                        </span>
                      ))}
                  </div>
                  <p className="text-[12.5px] leading-relaxed break-words" style={{ color: "var(--text-primary)" }}>
                    {intent.description}
                  </p>
                </div>
              ))}
            </div>
          </div>
        )}

        {(retracts.length > 0 || abandons.length > 0 || abandonReason) && (
          <div className="space-y-1 text-[12px]" style={{ color: "var(--text-secondary)" }}>
            {retracts.map((r, i) => (
              <div key={`ret-${i}`}>
                撤回事实 <code className="font-mono">{r.id}</code>
                {r.reason ? `：${r.reason}` : ""}
              </div>
            ))}
            {abandons.map((a, i) => (
              <div key={`abn-${i}`}>
                放弃方向 <code className="font-mono">{a.id}</code>
                {a.reason ? `：${a.reason}` : ""}
              </div>
            ))}
            {abandonReason && <div>放弃当前方向：{abandonReason}</div>}
          </div>
        )}

        {showRaw && (
          <pre
            className="font-mono text-[11px] leading-relaxed whitespace-pre-wrap break-all rounded-lg border px-2.5 py-2 max-h-56 overflow-y-auto thin-scroll"
            style={{
              background: "var(--bg-canvas)",
              borderColor: "var(--border-hairline)",
              color: "var(--text-muted)",
            }}
          >
            {(() => {
              try {
                return JSON.stringify(JSON.parse(rawJson), null, 2);
              } catch {
                return rawJson;
              }
            })()}
          </pre>
        )}
      </div>
    </div>
  );
}

const AssistantTextPart: TextMessagePartComponent = ({ text }) => {
  if (!text.trim()) return null;
  const blocks = splitBlackboardBlocks(text);
  if (!blocks.length) return null;

  return (
    <div className="space-y-2.5">
      {blocks.map((block, idx) =>
        block.type === "blackboard" ? (
          <BlackboardCard key={`bb-${idx}`} payload={block.payload} rawJson={block.rawJson} />
        ) : (
          <MarkdownRenderer key={`prose-${idx}`} content={block.text} />
        ),
      )}
    </div>
  );
};

const ReasoningPart: ReasoningMessagePartComponent = ({ text }) => {
  const [open, setOpen] = useState(false);
  if (!text) return null;
  return (
    <div className="timeline-step" data-open={open}>
      <span className="timeline-rail-top" aria-hidden="true" />
      <span className="timeline-rail-bottom" aria-hidden="true" />
      <span
        className="absolute left-[2px] top-[9px] w-[7px] h-[7px] rounded-full border-[1.5px]"
        style={{ background: "var(--bg-canvas)", borderColor: "var(--text-muted)" }}
        aria-hidden="true"
      />
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className="inline-flex items-center gap-1.5 text-[12px] py-1 px-2 -ml-2 rounded-md transition-colors hover:bg-black/5 focus:outline-none focus-visible:ring-1 focus-visible:ring-[var(--border-strong)] cursor-pointer"
        style={{ color: "var(--text-muted)" }}
      >
        <Sparkles className="w-3.5 h-3.5" />
        <span>思考过程</span>
        <motion.span
          animate={{ rotate: open ? 180 : 0 }}
          transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
          className="inline-flex items-center"
        >
          <ChevronDown className="w-3.5 h-3.5" />
        </motion.span>
      </button>
      <AnimatePresence initial={false}>
        {open && (
          <motion.div
            key="reasoning-panel"
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: "auto", opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={{ duration: 0.22, ease: [0.22, 1, 0.36, 1] }}
            className="overflow-hidden"
          >
            <div className="pt-1 pb-1.5">
              <div
                className="text-[12.5px] leading-relaxed whitespace-pre-wrap break-words"
                style={{ color: "var(--text-muted)" }}
              >
                {text}
              </div>
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
};

interface ParsedCommandOutput {
  exitCode: number;
  stdout: string;
  stderr: string;
}

/** Parses `exec_command` structured output (`exit_code: N\nstdout:\n...\nstderr:\n...`). */
function parseCommandOutput(raw: string): ParsedCommandOutput | null {
  const match = raw.match(/^exit_code:\s*(-?\d+)\r?\nstdout:\r?\n([\s\S]*?)(?:\r?\n)?stderr:\r?\n?([\s\S]*)$/);
  if (!match) return null;
  return {
    exitCode: Number.parseInt(match[1], 10),
    stdout: match[2].replace(/\s+$/, ""),
    stderr: match[3].replace(/\s+$/, ""),
  };
}

interface FormattedArgs {
  label: string;
  program?: string;
  cwd?: string;
  content: string;
}

/** Formats tool arguments: renders `exec_command` as readable shell/script instead of escaped JSON. */
function formatToolArgs(toolName: string, rawArgs?: string): FormattedArgs | null {
  if (!rawArgs) return null;
  try {
    const parsed = JSON.parse(rawArgs) as Record<string, unknown>;
    if (toolName === "exec_command" && parsed && typeof parsed === "object") {
      const program =
        (typeof parsed.program === "string" && parsed.program) ||
        (typeof parsed.command === "string" && parsed.command) ||
        (typeof parsed.cmd === "string" && parsed.cmd) ||
        "";
      const cwd = typeof parsed.cwd === "string" && parsed.cwd ? parsed.cwd : undefined;
      const argList = Array.isArray(parsed.args)
        ? parsed.args.filter((x): x is string => typeof x === "string")
        : [];
      if (program || argList.length > 0) {
        const lines: string[] = [];
        const inlineParts: string[] = [];
        if (program) inlineParts.push(program);
        let scriptBlock = "";
        for (let i = 0; i < argList.length; i++) {
          const item = argList[i];
          if (item.includes("\n") || item.length > 100) {
            scriptBlock = item;
            inlineParts.push("<<'EOF'");
          } else {
            inlineParts.push(/\s/.test(item) ? JSON.stringify(item) : item);
          }
        }
        lines.push(`$ ${inlineParts.join(" ")}`);
        if (scriptBlock) {
          lines.push(scriptBlock);
          lines.push("EOF");
        }
        return { label: "命令 (Command)", program: program || undefined, cwd, content: lines.join("\n") };
      }
    }
    return { label: "参数 (Arguments)", content: JSON.stringify(parsed, null, 2) };
  } catch {
    return { label: "参数 (Arguments)", content: rawArgs };
  }
}

function CopyMiniButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  const handleCopy = () => {
    void navigator.clipboard?.writeText(text);
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1400);
  };
  return (
    <button
      type="button"
      onClick={handleCopy}
      title="复制内容"
      className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-[10.5px] transition-colors hover:bg-black/5"
      style={{ color: copied ? "var(--status-run)" : "var(--text-muted)" }}
    >
      {copied ? <Check className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
      <span>{copied ? "已复制" : "复制"}</span>
    </button>
  );
}

const ToolCallPart: ToolCallMessagePartComponent = ({ toolName, args, result }) => {
  const [open, setOpen] = useState(false);
  const meta = (args ?? {}) as {
    summary?: string;
    effect?: string;
    status?: "running" | "done" | "error";
    rawArgs?: string;
    artifactPath?: string;
  };
  const outputText =
    result === undefined ? "" : typeof result === "string" ? result : JSON.stringify(result, null, 2);

  const formattedArgs = formatToolArgs(toolName, meta.rawArgs);
  const parsedOut = outputText ? parseCommandOutput(outputText) : null;
  const status = meta.status ?? (outputText ? "done" : "running");
  const isError = status === "error" || Boolean(parsedOut && parsedOut.exitCode !== 0);
  const hasDetails = Boolean(formattedArgs || outputText || meta.artifactPath || status !== "running");
  const summaryText = formattedArgs?.program || (meta.summary && meta.summary !== toolName ? meta.summary : "");

  const dotColor =
    status === "running" ? "var(--accent-warm)" : isError ? "#dc2626" : "var(--status-run)";

  const effectStyle =
    meta.effect === "ReadOnly"
      ? { background: "rgba(37, 99, 235, 0.08)", color: "#2563eb" }
      : meta.effect === "ExecutesProcess" || meta.effect === "Mutating"
        ? { background: "rgba(217, 119, 6, 0.1)", color: "#b45309" }
        : { background: "var(--bg-subtle)", color: "var(--text-muted)" };

  return (
    <div className="timeline-step" data-open={open && hasDetails}>
      <span className="timeline-rail-top" aria-hidden="true" />
      <span className="timeline-rail-bottom" aria-hidden="true" />
      <span
        className={`absolute left-[2px] top-[10px] w-[7px] h-[7px] rounded-full ${status === "running" ? "dot-pulse" : ""}`}
        style={{ background: dotColor }}
        aria-hidden="true"
      />
      <button
        type="button"
        aria-expanded={hasDetails ? open : undefined}
        onClick={() => hasDetails && setOpen((v) => !v)}
        className={`inline-flex items-center gap-1.5 max-w-full py-1 px-2 -ml-2 rounded-md text-[12px] text-left transition-colors focus:outline-none focus-visible:ring-1 focus-visible:ring-[var(--border-strong)] ${hasDetails ? "hover:bg-black/5 cursor-pointer" : "cursor-default"}`}
        style={{ color: "var(--text-secondary)" }}
      >
        {status === "running" ? (
          <Loader2
            className="w-3.5 h-3.5 shrink-0 animate-spin"
            style={{ color: "var(--accent-warm)" }}
          />
        ) : (
          <Terminal className="w-3.5 h-3.5 shrink-0 opacity-65" />
        )}
        <span className="font-mono font-medium shrink-0" style={{ color: "var(--text-primary)" }}>
          {toolName}
        </span>
        {summaryText && (
          <span className="font-mono text-[11.5px] truncate" style={{ color: "var(--text-muted)" }}>
            {summaryText}
          </span>
        )}
        {parsedOut && parsedOut.exitCode !== 0 && (
          <span
            className="font-mono text-[10px] px-1.5 py-0.5 rounded font-medium shrink-0"
            style={{ background: "rgba(220, 38, 38, 0.1)", color: "#dc2626" }}
          >
            exit {parsedOut.exitCode}
          </span>
        )}
        {hasDetails && (
          <motion.span
            animate={{ rotate: open ? 180 : 0 }}
            transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
            className="inline-flex items-center shrink-0"
            style={{ color: "var(--text-muted)" }}
          >
            <ChevronDown className="w-3.5 h-3.5" />
          </motion.span>
        )}
      </button>

      <AnimatePresence initial={false}>
        {open && hasDetails && (
          <motion.div
            key="tool-panel"
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: "auto", opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={{ duration: 0.22, ease: [0.22, 1, 0.36, 1] }}
            className="overflow-hidden"
          >
            <div className="pt-1 pb-2">
              <div
                className="rounded-xl border px-3 py-2.5 space-y-2.5 text-[11.5px]"
                style={{
                  borderColor: "var(--border-hairline)",
                  background: "var(--bg-surface)",
                  color: "var(--text-secondary)",
                }}
              >
                {(meta.effect || parsedOut) && (
                  <div className="flex items-center gap-1.5 flex-wrap">
                    {meta.effect && (
                      <span className="text-[10px] px-1.5 py-0.5 rounded font-medium" style={effectStyle}>
                        {meta.effect}
                      </span>
                    )}
                    {parsedOut && (
                      <span
                        className="font-mono text-[10px] px-1.5 py-0.5 rounded font-medium"
                        style={
                          parsedOut.exitCode === 0
                            ? { background: "rgba(22, 163, 74, 0.1)", color: "#15803d" }
                            : { background: "rgba(220, 38, 38, 0.1)", color: "#dc2626" }
                        }
                      >
                        exit_code: {parsedOut.exitCode}
                      </span>
                    )}
                  </div>
                )}

                {formattedArgs && (
                  <div className="space-y-1">
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex items-center gap-2 min-w-0">
                        <span className="text-[10.5px] font-medium" style={{ color: "var(--text-muted)" }}>
                          {formattedArgs.label}
                        </span>
                        {formattedArgs.cwd && (
                          <span
                            className="font-mono text-[10px] px-1.5 py-0.5 rounded truncate"
                            style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                          >
                            cwd: {formattedArgs.cwd}
                          </span>
                        )}
                      </div>
                      <CopyMiniButton text={formattedArgs.content} />
                    </div>
                    <pre
                      className="font-mono text-[11.5px] leading-relaxed whitespace-pre-wrap break-words rounded-lg border px-2.5 py-2 max-h-48 overflow-y-auto thin-scroll"
                      style={{
                        background: "var(--bg-canvas)",
                        borderColor: "var(--border-hairline)",
                        color: "var(--text-primary)",
                      }}
                    >
                      {formattedArgs.content}
                    </pre>
                  </div>
                )}

                <div className="space-y-1.5">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[10.5px] font-medium" style={{ color: "var(--text-muted)" }}>
                      输出 (Output)
                    </span>
                    {(parsedOut ? parsedOut.stdout || parsedOut.stderr : outputText) && (
                      <CopyMiniButton
                        text={
                          parsedOut
                            ? [parsedOut.stdout, parsedOut.stderr].filter(Boolean).join("\n")
                            : outputText
                        }
                      />
                    )}
                  </div>

                  {parsedOut ? (
                    !parsedOut.stdout && !parsedOut.stderr ? (
                      <div
                        className="rounded-lg border px-2.5 py-2 text-[11px] italic"
                        style={{
                          background: "var(--bg-canvas)",
                          borderColor: "var(--border-hairline)",
                          color: "var(--text-muted)",
                        }}
                      >
                        命令执行完成，无标准输出
                      </div>
                    ) : (
                      <div className="space-y-2">
                        {parsedOut.stdout && (
                          <div className="space-y-1">
                            {parsedOut.stderr && (
                              <div className="font-mono text-[10px]" style={{ color: "var(--text-muted)" }}>
                                stdout
                              </div>
                            )}
                            <pre
                              className="font-mono text-[11.5px] leading-relaxed whitespace-pre-wrap break-words rounded-lg border px-2.5 py-2 max-h-64 overflow-y-auto thin-scroll"
                              style={{
                                background: "var(--bg-canvas)",
                                borderColor: "var(--border-hairline)",
                                color: "var(--text-primary)",
                              }}
                            >
                              {parsedOut.stdout}
                            </pre>
                          </div>
                        )}
                        {parsedOut.stderr && (
                          <div className="space-y-1">
                            <div className="font-mono text-[10px] font-medium" style={{ color: "#dc2626" }}>
                              stderr
                            </div>
                            <pre
                              className="font-mono text-[11.5px] leading-relaxed whitespace-pre-wrap break-words rounded-lg border px-2.5 py-2 max-h-48 overflow-y-auto thin-scroll"
                              style={{
                                background: "rgba(220, 38, 38, 0.05)",
                                borderColor: "rgba(220, 38, 38, 0.22)",
                                color: "#b91c1c",
                              }}
                            >
                              {parsedOut.stderr}
                            </pre>
                          </div>
                        )}
                      </div>
                    )
                  ) : outputText ? (
                    <pre
                      className="font-mono text-[11.5px] leading-relaxed whitespace-pre-wrap break-words rounded-lg border px-2.5 py-2 max-h-64 overflow-y-auto thin-scroll"
                      style={{
                        background: "var(--bg-canvas)",
                        borderColor: "var(--border-hairline)",
                        color: "var(--text-primary)",
                      }}
                    >
                      {outputText}
                    </pre>
                  ) : (
                    <div
                      className="rounded-lg border px-2.5 py-2 text-[11px] italic"
                      style={{
                        background: "var(--bg-canvas)",
                        borderColor: "var(--border-hairline)",
                        color: "var(--text-muted)",
                      }}
                    >
                      {status === "running" ? "执行中，等待输出…" : "(无标准输出)"}
                    </div>
                  )}
                </div>

                {meta.artifactPath && (
                  <div
                    className="flex items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-[11px]"
                    style={{
                      background: "var(--bg-canvas)",
                      borderColor: "var(--border-hairline)",
                      color: "var(--text-muted)",
                    }}
                  >
                    <FileText className="w-3.5 h-3.5 shrink-0" />
                    <span className="shrink-0">完整输出已落盘：</span>
                    <code className="font-mono break-all" style={{ color: "var(--text-secondary)" }}>
                      {meta.artifactPath}
                    </code>
                  </div>
                )}
              </div>
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
};

function UserMessage() {
  const msgId = useAuiState((s) => s.message.id);
  const attachments = useAuiState((s) => {
    const custom = s.message.metadata?.custom as
      | { attachments?: UploadedFileItem[] }
      | undefined;
    return custom?.attachments;
  });
  return (
    <MessagePrimitive.Root data-turn-id={msgId} className="flex flex-col items-end scroll-mt-6">
      <div
        className="max-w-[min(85%,680px)] rounded-2xl px-4 py-2.5 text-[14px] leading-relaxed whitespace-pre-wrap break-words"
        style={{ background: "var(--bg-subtle)", color: "var(--text-primary)" }}
      >
        <MessagePrimitive.Parts />
        <MessageAttachmentList attachments={attachments} />
      </div>
    </MessagePrimitive.Root>
  );
}

function AssistantMessage() {
  const msgMeta = useAuiState((s) => {
    return s.message.metadata?.custom as
      | {
          model?: string;
          createdAtMs?: number;
          reasoningDuration?: string;
          tools?: unknown[];
        }
      | undefined;
  });
  const activeModel = useWorkbenchStore((s) => s.runtimeConfig?.activeModel);
  return (
    <MessagePrimitive.Root className="flex items-start gap-3">
      <ModelAvatarHoverCard
        model={msgMeta?.model || activeModel}
        createdAtMs={msgMeta?.createdAtMs}
        toolCount={msgMeta?.tools?.length ?? 0}
        reasoningDuration={msgMeta?.reasoningDuration}
        className="mt-0.5"
      />
      <div className="flex-1 min-w-0 text-[14.5px]">
        <MessagePrimitive.Parts
          components={{
            Text: AssistantTextPart,
            Reasoning: ReasoningPart,
            tools: { Fallback: ToolCallPart },
          }}
        />
      </div>
    </MessagePrimitive.Root>
  );
}

interface ThreadViewProps {
  compact?: boolean;
  readOnly?: boolean;
  hideFlagsBar?: boolean;
  hideComposer?: boolean;
  hideUrlBar?: boolean;
  viewportRef?: RefObject<HTMLDivElement | null>;
}

export function ThreadView({
  compact = false,
  readOnly = false,
  hideFlagsBar = false,
  hideComposer = false,
  hideUrlBar = false,
  viewportRef,
}: ThreadViewProps = {}) {
  const effectiveHideFlagsBar = hideFlagsBar || readOnly;
  const effectiveHideComposer = hideComposer || readOnly;
  const effectiveHideUrlBar = hideUrlBar || readOnly;
  const { sessions, activeSessionId, steerIntent, setSteerIntent, stopSession } = useWorkbenchStore();
  const messagesColRef = useRef<HTMLDivElement | null>(null);
  const [viewportEl, setViewportEl] = useState<HTMLDivElement | null>(null);
  const handleViewportRef = useCallback(
    (node: HTMLDivElement | null) => {
      setViewportEl(node);
      if (viewportRef) {
        (viewportRef as MutableRefObject<HTMLDivElement | null>).current = node;
      }
    },
    [viewportRef],
  );
  const sess = sessions.find((s) => s.id === activeSessionId) ?? sessions[0];
  const isRunning = sess?.status === "running";
  const isChatMode = sess?.mode === "chat";

  const solvePlaceholders: Record<SteerIntent, string> = isRunning
    ? {
        hint: "运行中：输入线索实时注入 SessionInbox，不打断当前步骤…",
        dispatch: "输入明确指令，立即派发一条新的执行步骤…",
        progress: "可选：补充想追问的重点，回车立即汇总当前进度…",
      }
    : sess?.status === "paused"
      ? {
          hint: "任务已暂停：输入补充线索，或点击右上角恢复继续执行…",
          dispatch: "任务已暂停：输入新指令继续执行下一步…",
          progress: "回车汇总当前已沉淀的黑板事实与进度…",
        }
      : sess?.status === "stopped"
        ? {
            hint: "任务已强制终止：可输入新线索重新发起，或新建会话…",
            dispatch: "任务已终止：输入新指令开始下一轮执行…",
            progress: "查看终止前已收集的黑板事实与进度…",
          }
      : sess?.status === "error"
        ? {
            hint: "上次执行出错：输入补充说明或调整模型后重试…",
            dispatch: "输入新指令重新派发执行…",
            progress: "查看当前已收集的信息与进度…",
          }
        : {
            hint: "任务已完成：输入追问或新的线索继续深入…",
            dispatch: "任务已完成：输入新指令发起下一轮步骤…",
            progress: "回车汇总本次任务的最终结论与产出…",
          };

  const chatPlaceholder = isRunning
    ? "回复生成中：输入补充内容可继续对话…"
    : sess?.status === "error"
      ? "上次回复出错：输入内容重试，或切换模型后再发…"
      : sess?.status === "stopped"
        ? "已停止生成：输入消息继续对话…"
        : "输入消息，按 Enter 发送…";

  const composerPlaceholder = isChatMode ? chatPlaceholder : solvePlaceholders[steerIntent];

  return (
    <ThreadPrimitive.Root className="flex-1 min-h-0 flex flex-col">
      {!effectiveHideUrlBar && !isChatMode && sess?.url && (
        <div
          className="px-4 py-2 border-b flex items-center justify-center shrink-0"
          style={{ borderColor: "var(--border-hairline)" }}
        >
          <div className={`w-full flex items-center justify-between gap-3 text-[12px] ${compact ? "" : "chat-width-col"}`}>
            <div className="flex items-center gap-2 min-w-0">
              <Link2 className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--text-muted)" }} />
              <span className="font-mono truncate" style={{ color: "var(--text-secondary)" }}>
                {sess.url}
              </span>
            </div>
            <span className="shrink-0 font-mono" style={{ color: "var(--text-muted)" }}>
              Step {sess.step} · {sess.progress}%
            </span>
          </div>
        </div>
      )}

      {!effectiveHideFlagsBar && !isChatMode && sess && (() => {
        const plugin = getDomainPluginByMode(sess.mode);
        const Banner = plugin?.ThreadBanner;
        return plugin && Banner ? (
          <PluginErrorBoundary
            pluginId={plugin.id}
            pluginLabel={plugin.modeLabel}
            variant="slot"
          >
            <Banner session={sess} compact={compact} />
          </PluginErrorBoundary>
        ) : null;
      })()}

      <div className="relative flex-1 min-h-0 flex flex-col">
        {!compact && <ConversationMinimap messages={sess?.messages ?? []} viewportEl={viewportEl} />}
        <ThreadPrimitive.Viewport
          ref={handleViewportRef}
          className={`flex-1 overflow-y-auto thin-scroll ${compact ? "px-3.5 py-4" : "px-6 py-6"}`}
        >
          <div
            ref={messagesColRef}
            className={compact ? "w-full space-y-4 pb-3" : "relative chat-width-col pb-4"}
          >
            {!compact && <ChatWidthResizeHandles containerRef={messagesColRef} />}
            <div className={compact ? "space-y-4" : "chat-width-content space-y-6"}>
              <ThreadPrimitive.Messages
                components={{
                  UserMessage,
                  AssistantMessage,
                }}
              />
            </div>
          </div>
        </ThreadPrimitive.Viewport>
      </div>

      {!effectiveHideComposer && (
      <div className={compact ? "px-3 pb-3 pt-1.5 shrink-0" : "px-6 pb-4 pt-2 shrink-0"}>
        <div className={compact ? "w-full" : "chat-width-col"}>
          <ComposerPrimitive.Root className="composer-shell rounded-2xl p-2.5">
            <ComposerAttachmentsStrip className="px-2 pb-1.5" />
            <ComposerPrimitive.Input
              rows={2}
              placeholder={composerPlaceholder}
              className="w-full bg-transparent outline-none resize-none text-[14px] leading-relaxed px-2 py-1"
            />
            <div className="flex items-center justify-between gap-2 pt-1.5 px-1 flex-wrap">
              {isChatMode ? (
                <div className="flex items-center gap-2">
                  <ModelSelector compact />
                </div>
              ) : (
                <Tabs.Root
                  value={steerIntent}
                  onValueChange={(v) => setSteerIntent(v as SteerIntent)}
                >
                  <Tabs.List
                    className="relative inline-flex p-0.5 rounded-lg text-[11.5px] font-medium"
                    style={{ background: "var(--bg-subtle)" }}
                  >
                    {(
                      [
                        { id: "hint" as const, label: "线索 Hint" },
                        { id: "dispatch" as const, label: "派发步骤" },
                        { id: "progress" as const, label: "询问进度" },
                      ] as const
                    ).map((item) => {
                      const selected = steerIntent === item.id;
                      return (
                        <Tabs.Tab
                          key={item.id}
                          value={item.id}
                          className="relative z-10 px-2.5 py-1 rounded-md transition-colors outline-none"
                          style={{ color: selected ? "var(--text-primary)" : "var(--text-muted)" }}
                        >
                          {selected && (
                            <motion.span
                              layoutId="composer-intent-pill"
                              transition={{ type: "spring", stiffness: 460, damping: 34 }}
                              className="absolute inset-0 rounded-md -z-10 shadow-sm"
                              style={{ background: "var(--bg-surface)" }}
                            />
                          )}
                          {item.label}
                        </Tabs.Tab>
                      );
                    })}
                  </Tabs.List>
                </Tabs.Root>
              )}

              <div className="flex items-center gap-2">
                {!isChatMode && <ModelSelector compact />}
                <ContextMeter session={sess} side="top" />
                {isRunning && (
                  <button
                    type="button"
                    onClick={() => void stopSession()}
                    title={isChatMode ? "停止当前回复" : "强制终止当前任务"}
                    aria-label={isChatMode ? "停止回复" : "强制终止"}
                    className="h-8 px-2.5 rounded-full flex items-center gap-1.5 text-[11.5px] font-medium transition-opacity hover:opacity-90"
                    style={{ background: "#dc2626", color: "#ffffff" }}
                  >
                    <Square className="w-3 h-3 fill-current" />
                    <span>{isChatMode ? "停止" : "终止"}</span>
                  </button>
                )}
                <ComposerPrimitive.AddAttachment
                  className="bui-icon-btn w-8 h-8 rounded-full flex items-center justify-center transition-colors"
                  style={{ color: "var(--text-secondary)" }}
                  aria-label="上传附件"
                  title="上传附件到当前工作区（uploads/）"
                >
                  <Paperclip className="w-4 h-4" />
                </ComposerPrimitive.AddAttachment>
                <ComposerPrimitive.Send
                  className="w-8 h-8 rounded-full flex items-center justify-center transition-opacity hover:opacity-85 disabled:opacity-40"
                  style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
                  aria-label="发送"
                >
                  <ArrowUp className="w-4 h-4" />
                </ComposerPrimitive.Send>
              </div>
            </div>
          </ComposerPrimitive.Root>
        </div>
      </div>
      )}
    </ThreadPrimitive.Root>
  );
}
