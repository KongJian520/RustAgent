import { useMemo, useState } from "react";
import {
  Check,
  Code2,
  Copy,
  FileCode2,
  FileText,
  Globe,
  Terminal,
} from "lucide-react";

export interface ToolPayloadViewerProps {
  toolName: string;
  argsJson?: string;
  output?: string;
  artifactPath?: string;
  compact?: boolean;
  argsLabel?: string;
  outputLabel?: string;
  maxOutputChars?: number;
}

interface ParsedExecArgs {
  kind: "exec";
  program: string;
  headerCmd: string;
  script?: string;
  scriptLang?: string;
  cwd?: string;
  timeout?: string;
  extras: [string, unknown][];
}

interface ParsedHttpArgs {
  kind: "http";
  method: string;
  url: string;
  headers?: unknown;
  body?: unknown;
  extras: [string, unknown][];
}

interface ParsedFileArgs {
  kind: "file";
  path: string;
  range?: string;
  content?: string;
  extras: [string, unknown][];
}

interface ParsedGenericArgs {
  kind: "generic";
  entries: [string, unknown][];
}

type ParsedArgs = ParsedExecArgs | ParsedHttpArgs | ParsedFileArgs | ParsedGenericArgs;

interface ParsedExecOutput {
  isExec: true;
  exitCode: number | null;
  stdout: string;
  stderr: string;
}

interface ParsedPlainOutput {
  isExec: false;
  text: string;
  isJson: boolean;
}

type ParsedOutput = ParsedExecOutput | ParsedPlainOutput;

function detectScriptLang(program: string): string {
  const base = program.split("/").pop()?.toLowerCase() ?? "";
  if (base.startsWith("python")) return "python";
  if (base === "node" || base === "bun" || base === "deno") return "js";
  if (base === "sh" || base === "bash" || base === "zsh") return "bash";
  if (base === "ruby") return "ruby";
  if (base === "perl") return "perl";
  if (base === "php") return "php";
  return "code";
}

function tryParseJson(raw?: string): unknown | undefined {
  if (!raw) return undefined;
  const trimmed = raw.trim();
  if (!trimmed) return undefined;
  try {
    return JSON.parse(trimmed);
  } catch {
    return undefined;
  }
}

function tryPrettyJsonString(text: string): { formatted: string; isJson: boolean } {
  const trimmed = text.trim();
  if (
    (trimmed.startsWith("{") && trimmed.endsWith("}")) ||
    (trimmed.startsWith("[") && trimmed.endsWith("]"))
  ) {
    try {
      return { formatted: JSON.stringify(JSON.parse(trimmed), null, 2), isJson: true };
    } catch {
      return { formatted: text, isJson: false };
    }
  }
  return { formatted: text, isJson: false };
}

function parseArgsSemantics(toolName: string, argsJson?: string): ParsedArgs | null {
  const parsed = tryParseJson(argsJson);
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return null;
  }
  const obj = parsed as Record<string, unknown>;
  const lowerTool = toolName.toLowerCase();

  // 1. Exec / Shell commands
  const hasExecFields =
    typeof obj.program === "string" ||
    typeof obj.command === "string" ||
    typeof obj.cmd === "string" ||
    typeof obj.script === "string";

  if (
    hasExecFields &&
    (lowerTool.includes("exec") ||
      lowerTool.includes("shell") ||
      lowerTool.includes("cmd") ||
      lowerTool.includes("run") ||
      typeof obj.program === "string")
  ) {
    const program =
      (typeof obj.program === "string" && obj.program.trim()) ||
      (typeof obj.command === "string" && obj.command.trim()) ||
      (typeof obj.cmd === "string" && obj.cmd.trim()) ||
      toolName;
    const rawArgs = Array.isArray(obj.args)
      ? obj.args.map((a) => (typeof a === "string" ? a : JSON.stringify(a)))
      : [];

    let script: string | undefined;
    let scriptLang: string | undefined;
    let headerCmd = program;

    if (typeof obj.script === "string" && obj.script.trim()) {
      script = obj.script;
      scriptLang = detectScriptLang(program);
      headerCmd = rawArgs.length > 0 ? `${program} ${rawArgs.join(" ")}` : program;
    } else if (rawArgs.length > 0) {
      // Detect inline script flag like `-c`, `-e`, `-r` followed by multi-line or long code
      const flagIdx = rawArgs.findIndex(
        (a, i) =>
          (a === "-c" || a === "-e" || a === "-r" || a === "-lc") &&
          i + 1 < rawArgs.length &&
          (rawArgs[i + 1].includes("\n") || rawArgs[i + 1].length > 56),
      );
      if (flagIdx !== -1) {
        script = rawArgs[flagIdx + 1];
        scriptLang = detectScriptLang(program);
        const before = rawArgs.slice(0, flagIdx + 1);
        const after = rawArgs.slice(flagIdx + 2);
        const parts = [program, ...before, ...(after.length > 0 ? ["<script>", ...after] : [])];
        headerCmd = parts.join(" ");
      } else {
        const joined = [program, ...rawArgs].join(" ");
        if (joined.includes("\n")) {
          script = joined;
          scriptLang = detectScriptLang(program);
          headerCmd = program;
        } else {
          headerCmd = joined;
        }
      }
    } else if (
      (typeof obj.command === "string" && obj.command.includes("\n")) ||
      (typeof obj.cmd === "string" && obj.cmd.includes("\n"))
    ) {
      script = (obj.command as string) || (obj.cmd as string);
      scriptLang = "bash";
      headerCmd = toolName;
    }

    const cwd =
      typeof obj.cwd === "string" && obj.cwd.trim()
        ? obj.cwd.trim()
        : typeof obj.workdir === "string" && obj.workdir.trim()
          ? obj.workdir.trim()
          : undefined;
    const timeoutRaw = obj.timeout_secs ?? obj.timeoutSecs ?? obj.timeout;
    const timeout =
      typeof timeoutRaw === "number"
        ? `${timeoutRaw}s`
        : typeof timeoutRaw === "string" && timeoutRaw.trim()
          ? timeoutRaw.trim()
          : undefined;

    const consumed = new Set([
      "program",
      "args",
      "command",
      "cmd",
      "script",
      "cwd",
      "workdir",
      "timeout",
      "timeout_secs",
      "timeoutSecs",
    ]);
    const extras = Object.entries(obj).filter(
      ([k, v]) => !consumed.has(k) && v !== undefined && v !== null && v !== "",
    );

    return {
      kind: "exec",
      program,
      headerCmd,
      script,
      scriptLang,
      cwd,
      timeout,
      extras,
    };
  }

  // 2. HTTP requests
  if (typeof obj.url === "string" && obj.url.trim()) {
    const method =
      typeof obj.method === "string" && obj.method.trim()
        ? obj.method.trim().toUpperCase()
        : "GET";
    const consumed = new Set(["url", "method", "headers", "body", "json", "data"]);
    const body = obj.body ?? obj.json ?? obj.data;
    const extras = Object.entries(obj).filter(
      ([k, v]) => !consumed.has(k) && v !== undefined && v !== null && v !== "",
    );
    return {
      kind: "http",
      method,
      url: obj.url.trim(),
      headers: obj.headers,
      body,
      extras,
    };
  }

  // 3. File read / write
  const filePath =
    (typeof obj.path === "string" && obj.path.trim()) ||
    (typeof obj.file_path === "string" && obj.file_path.trim()) ||
    (typeof obj.filePath === "string" && obj.filePath.trim()) ||
    undefined;
  if (filePath) {
    const startLine = obj.start_line ?? obj.startLine ?? obj.offset;
    const endLine = obj.end_line ?? obj.endLine ?? obj.limit;
    let range: string | undefined;
    if (startLine !== undefined || endLine !== undefined) {
      range = `L${startLine ?? 1}–${endLine ?? "EOF"}`;
    }
    const content =
      typeof obj.content === "string"
        ? obj.content
        : typeof obj.new_content === "string"
          ? obj.new_content
          : typeof obj.text === "string"
            ? obj.text
            : undefined;
    const consumed = new Set([
      "path",
      "file_path",
      "filePath",
      "start_line",
      "startLine",
      "end_line",
      "endLine",
      "offset",
      "limit",
      "content",
      "new_content",
      "text",
    ]);
    const extras = Object.entries(obj).filter(
      ([k, v]) => !consumed.has(k) && v !== undefined && v !== null && v !== "",
    );
    return {
      kind: "file",
      path: filePath,
      range,
      content,
      extras,
    };
  }

  // 4. Generic key-value object
  return {
    kind: "generic",
    entries: Object.entries(obj),
  };
}

function parseToolOutput(raw: string): ParsedOutput {
  const normalized = raw.replace(/\r\n/g, "\n");
  // Match standard `exec_command` output:
  // exit_code: 0
  // stdout:
  // ...
  // stderr:
  // ...
  const execMatch = /^exit_code:\s*(-?\d+)\nstdout:\n?([\s\S]*?)(?:\n|^)stderr:\n?([\s\S]*)$/m.exec(
    normalized.trimStart(),
  );
  if (execMatch) {
    return {
      isExec: true,
      exitCode: Number(execMatch[1]),
      stdout: execMatch[2].replace(/\n+$/, ""),
      stderr: execMatch[3].replace(/\n+$/, ""),
    };
  }

  const exitOnly = /^exit_code:\s*(-?\d+)\s*$/m.exec(normalized.trim());
  if (exitOnly) {
    return {
      isExec: true,
      exitCode: Number(exitOnly[1]),
      stdout: "",
      stderr: "",
    };
  }

  const { formatted, isJson } = tryPrettyJsonString(normalized);
  return {
    isExec: false,
    text: formatted,
    isJson,
  };
}

function formatExtraValue(val: unknown): string {
  if (typeof val === "string") return val;
  try {
    return JSON.stringify(val, null, 2);
  } catch {
    return String(val);
  }
}

function CodeBlockWithLines({
  code,
  lang,
  compact,
}: {
  code: string;
  lang?: string;
  compact?: boolean;
}) {
  const lines = useMemo(() => code.split("\n"), [code]);

  return (
    <div
      className="rounded-lg border overflow-hidden"
      style={{
        background: "var(--bg-canvas)",
        borderColor: "var(--border-hairline)",
      }}
    >
      {lang && (
        <div
          className="px-2.5 py-1 border-b flex items-center justify-between text-[10px] font-mono"
          style={{
            background: "var(--bg-subtle)",
            borderColor: "var(--border-hairline)",
            color: "var(--text-muted)",
          }}
        >
          <span>{lang}</span>
          <span>{lines.length} 行</span>
        </div>
      )}
      <div
        className={`overflow-x-auto overflow-y-auto thin-scroll ${compact ? "max-h-48" : "max-h-64"}`}
      >
        <table className="w-full border-collapse font-mono text-[11px] leading-[1.55]">
          <tbody>
            {lines.map((line, i) => (
              <tr key={i} className="hover:bg-black/[0.025]">
                <td
                  className="select-none text-right pr-2.5 pl-2 py-0 align-top w-8 shrink-0"
                  style={{ color: "var(--text-muted)", opacity: 0.65 }}
                >
                  {i + 1}
                </td>
                <td
                  className="pr-3 py-0 whitespace-pre align-top"
                  style={{ color: "var(--text-primary)" }}
                >
                  {line || " "}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

function ScrollableTextBlock({
  text,
  tone = "neutral",
  label,
  compact,
}: {
  text: string;
  tone?: "neutral" | "error";
  label?: string;
  compact?: boolean;
}) {
  const lineCount = useMemo(() => text.split("\n").length, [text]);
  const isErr = tone === "error";

  return (
    <div
      className="rounded-lg border overflow-hidden"
      style={{
        background: isErr ? "rgba(239, 68, 68, 0.04)" : "var(--bg-canvas)",
        borderColor: isErr ? "rgba(239, 68, 68, 0.3)" : "var(--border-hairline)",
        borderLeftWidth: isErr ? "3px" : "1px",
        borderLeftColor: isErr ? "#ef4444" : "var(--border-hairline)",
      }}
    >
      {label && (
        <div
          className="px-2.5 py-1 border-b text-[9.5px] font-mono font-semibold uppercase tracking-wide flex items-center justify-between"
          style={{
            background: isErr ? "rgba(239, 68, 68, 0.07)" : "var(--bg-subtle)",
            borderColor: isErr ? "rgba(239, 68, 68, 0.2)" : "var(--border-hairline)",
            color: isErr ? "#dc2626" : "var(--text-muted)",
          }}
        >
          <span>{label}</span>
          <span>{lineCount} 行</span>
        </div>
      )}
      <pre
        className={`p-2.5 font-mono text-[11px] leading-relaxed whitespace-pre-wrap break-words overflow-x-auto overflow-y-auto thin-scroll ${
          compact ? "max-h-48" : "max-h-64"
        }`}
        style={{ color: isErr ? "#b91c1c" : "var(--text-primary)" }}
      >
        {text}
      </pre>
    </div>
  );
}

function ExtraFieldsList({ entries }: { entries: [string, unknown][] }) {
  if (entries.length === 0) return null;
  return (
    <div
      className="rounded-lg border divide-y overflow-hidden"
      style={{
        background: "var(--bg-canvas)",
        borderColor: "var(--border-hairline)",
      }}
    >
      {entries.map(([key, val]) => {
        const str = formatExtraValue(val);
        const multiline = str.includes("\n") || str.length > 68;
        return (
          <div
            key={key}
            className={`px-2.5 py-1.5 text-[11px] ${
              multiline ? "space-y-1" : "flex items-baseline justify-between gap-2"
            }`}
            style={{ borderColor: "var(--border-hairline)" }}
          >
            <span
              className="font-mono text-[10.5px] font-medium shrink-0"
              style={{ color: "var(--text-muted)" }}
            >
              {key}
            </span>
            {multiline ? (
              <pre
                className="font-mono text-[11px] whitespace-pre-wrap break-words leading-relaxed max-h-40 overflow-y-auto thin-scroll"
                style={{ color: "var(--text-primary)" }}
              >
                {str}
              </pre>
            ) : (
              <span
                className="font-mono text-[11px] break-all text-right"
                style={{ color: "var(--text-primary)" }}
              >
                {str}
              </span>
            )}
          </div>
        );
      })}
    </div>
  );
}

export function ToolPayloadViewer({
  toolName,
  argsJson,
  output,
  artifactPath,
  compact = false,
  argsLabel = "调用参数",
  outputLabel = "输出摘要",
  maxOutputChars = 6000,
}: ToolPayloadViewerProps) {
  const [showRawArgs, setShowRawArgs] = useState(false);
  const [copiedKey, setCopiedKey] = useState<"args" | "output" | null>(null);

  const parsedArgs = useMemo(() => parseArgsSemantics(toolName, argsJson), [toolName, argsJson]);
  const prettyRawArgs = useMemo(() => {
    if (!argsJson) return "";
    return tryPrettyJsonString(argsJson).formatted;
  }, [argsJson]);

  const truncatedOutput = useMemo(() => {
    if (!output) return "";
    return output.length > maxOutputChars ? `${output.slice(0, maxOutputChars)}\n…(已截断，共 ${output.length} 字符)` : output;
  }, [output, maxOutputChars]);

  const parsedOutput = useMemo(
    () => (truncatedOutput ? parseToolOutput(truncatedOutput) : null),
    [truncatedOutput],
  );

  const handleCopy = async (kind: "args" | "output", text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(kind);
      window.setTimeout(() => setCopiedKey(null), 1300);
    } catch {
      // Clipboard unavailable
    }
  };

  const argsCopyText = useMemo(() => {
    if (!argsJson) return "";
    if (!showRawArgs && parsedArgs?.kind === "exec" && parsedArgs.script) {
      return parsedArgs.script;
    }
    return prettyRawArgs || argsJson;
  }, [argsJson, prettyRawArgs, parsedArgs, showRawArgs]);

  const outputCopyText = useMemo(() => {
    if (!output) return "";
    if (parsedOutput?.isExec) {
      if (parsedOutput.stdout && !parsedOutput.stderr) return parsedOutput.stdout;
      if (parsedOutput.stderr && !parsedOutput.stdout) return parsedOutput.stderr;
    }
    return output;
  }, [output, parsedOutput]);

  const methodBadgeColor = (method: string) => {
    switch (method) {
      case "POST":
        return { bg: "rgba(245, 158, 11, 0.16)", color: "#b45309" };
      case "PUT":
      case "PATCH":
        return { bg: "rgba(139, 92, 246, 0.16)", color: "#6d28d9" };
      case "DELETE":
        return { bg: "rgba(239, 68, 68, 0.16)", color: "#dc2626" };
      default:
        return { bg: "rgba(59, 130, 246, 0.14)", color: "#2563eb" };
    }
  };

  return (
    <div className={compact ? "space-y-2" : "space-y-3"}>
      {/* ARGS SECTION */}
      {argsJson && (
        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-2">
            <span
              className="text-[11px] font-medium"
              style={{ color: "var(--text-muted)" }}
            >
              {argsLabel}
            </span>
            <div className="flex items-center gap-1">
              {parsedArgs && (
                <button
                  type="button"
                  onClick={() => setShowRawArgs((v) => !v)}
                  className="px-1.5 py-0.5 rounded text-[10px] font-mono inline-flex items-center gap-1 transition-colors hover:opacity-80"
                  style={{
                    background: showRawArgs ? "var(--bg-active)" : "var(--bg-subtle)",
                    color: showRawArgs ? "var(--text-primary)" : "var(--text-muted)",
                  }}
                  title={showRawArgs ? "切换为格式化视图" : "查看原始 JSON"}
                >
                  <Code2 className="w-3 h-3" />
                  <span>{showRawArgs ? "格式化" : "Raw"}</span>
                </button>
              )}
              <button
                type="button"
                onClick={() => void handleCopy("args", argsCopyText)}
                className="px-1.5 py-0.5 rounded text-[10px] inline-flex items-center gap-1 transition-colors hover:opacity-80"
                style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                title="复制参数"
              >
                {copiedKey === "args" ? (
                  <Check className="w-3 h-3 text-emerald-600" />
                ) : (
                  <Copy className="w-3 h-3" />
                )}
                <span>{copiedKey === "args" ? "已复制" : "复制"}</span>
              </button>
            </div>
          </div>

          {showRawArgs || !parsedArgs ? (
            <ScrollableTextBlock
              text={prettyRawArgs || argsJson}
              compact={compact}
            />
          ) : parsedArgs.kind === "exec" ? (
            <div className="space-y-1.5">
              {/* Command Bar */}
              <div
                className="rounded-lg border px-2.5 py-1.5 flex items-center gap-2 flex-wrap"
                style={{
                  background: "var(--bg-subtle)",
                  borderColor: "var(--border-hairline)",
                }}
              >
                <Terminal className="w-3.5 h-3.5 shrink-0 text-violet-600" />
                <code
                  className="font-mono text-[11.5px] font-medium break-all flex-1 min-w-0"
                  style={{ color: "var(--text-primary)" }}
                >
                  <span className="select-none opacity-55 mr-1">$</span>
                  {parsedArgs.headerCmd}
                </code>
                {(parsedArgs.cwd || parsedArgs.timeout) && (
                  <div className="flex items-center gap-1 text-[9.5px] font-mono shrink-0">
                    {parsedArgs.cwd && (
                      <span
                        className="px-1.5 py-0.5 rounded max-w-[140px] truncate"
                        style={{ background: "var(--bg-surface)", color: "var(--text-muted)" }}
                        title={parsedArgs.cwd}
                      >
                        cwd: {parsedArgs.cwd}
                      </span>
                    )}
                    {parsedArgs.timeout && (
                      <span
                        className="px-1.5 py-0.5 rounded"
                        style={{ background: "var(--bg-surface)", color: "var(--text-muted)" }}
                      >
                        {parsedArgs.timeout}
                      </span>
                    )}
                  </div>
                )}
              </div>

              {/* Inline Script Block */}
              {parsedArgs.script && (
                <CodeBlockWithLines
                  code={parsedArgs.script}
                  lang={parsedArgs.scriptLang}
                  compact={compact}
                />
              )}

              <ExtraFieldsList entries={parsedArgs.extras} />
            </div>
          ) : parsedArgs.kind === "http" ? (
            <div className="space-y-1.5">
              <div
                className="rounded-lg border px-2.5 py-1.5 flex items-center gap-2 min-w-0"
                style={{
                  background: "var(--bg-subtle)",
                  borderColor: "var(--border-hairline)",
                }}
              >
                <Globe className="w-3.5 h-3.5 shrink-0 text-blue-600" />
                <span
                  className="px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold shrink-0"
                  style={methodBadgeColor(parsedArgs.method)}
                >
                  {parsedArgs.method}
                </span>
                <code
                  className="font-mono text-[11px] break-all flex-1 min-w-0"
                  style={{ color: "var(--text-primary)" }}
                >
                  {parsedArgs.url}
                </code>
              </div>
              {parsedArgs.headers !== undefined && parsedArgs.headers !== null && (
                <ScrollableTextBlock
                  label="Headers"
                  text={formatExtraValue(parsedArgs.headers)}
                  compact={compact}
                />
              )}
              {parsedArgs.body !== undefined && parsedArgs.body !== null && parsedArgs.body !== "" && (
                <ScrollableTextBlock
                  label="Body"
                  text={
                    typeof parsedArgs.body === "string"
                      ? tryPrettyJsonString(parsedArgs.body).formatted
                      : formatExtraValue(parsedArgs.body)
                  }
                  compact={compact}
                />
              )}
              <ExtraFieldsList entries={parsedArgs.extras} />
            </div>
          ) : parsedArgs.kind === "file" ? (
            <div className="space-y-1.5">
              <div
                className="rounded-lg border px-2.5 py-1.5 flex items-center gap-2 min-w-0"
                style={{
                  background: "var(--bg-subtle)",
                  borderColor: "var(--border-hairline)",
                }}
              >
                <FileCode2 className="w-3.5 h-3.5 shrink-0 text-emerald-600" />
                <code
                  className="font-mono text-[11px] break-all flex-1 min-w-0"
                  style={{ color: "var(--text-primary)" }}
                >
                  {parsedArgs.path}
                </code>
                {parsedArgs.range && (
                  <span
                    className="px-1.5 py-0.5 rounded font-mono text-[10px] shrink-0"
                    style={{ background: "var(--bg-surface)", color: "var(--text-muted)" }}
                  >
                    {parsedArgs.range}
                  </span>
                )}
              </div>
              {parsedArgs.content && (
                <CodeBlockWithLines
                  code={parsedArgs.content}
                  compact={compact}
                />
              )}
              <ExtraFieldsList entries={parsedArgs.extras} />
            </div>
          ) : (
            <ExtraFieldsList entries={parsedArgs.entries} />
          )}
        </div>
      )}

      {/* OUTPUT SECTION */}
      {parsedOutput && (
        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-2 flex-wrap">
            <div className="flex items-center gap-1.5">
              <span
                className="text-[11px] font-medium"
                style={{ color: "var(--text-muted)" }}
              >
                {outputLabel}
              </span>
              {parsedOutput.isExec && parsedOutput.exitCode !== null && (
                <span
                  className="px-1.5 py-0.5 rounded-full font-mono text-[10px] font-semibold"
                  style={
                    parsedOutput.exitCode === 0
                      ? { background: "rgba(16, 185, 129, 0.14)", color: "#047857" }
                      : { background: "rgba(239, 68, 68, 0.14)", color: "#dc2626" }
                  }
                >
                  exit {parsedOutput.exitCode}
                </span>
              )}
              {!parsedOutput.isExec && parsedOutput.isJson && (
                <span
                  className="px-1.5 py-0.5 rounded font-mono text-[9.5px]"
                  style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                >
                  JSON
                </span>
              )}
            </div>

            <div className="flex items-center gap-1">
              {artifactPath && (
                <span
                  className="px-1.5 py-0.5 rounded font-mono text-[9.5px] inline-flex items-center gap-1 max-w-[140px] truncate"
                  style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                  title={`已落盘完整输出：${artifactPath}`}
                >
                  <FileText className="w-2.5 h-2.5 shrink-0" />
                  <span className="truncate">{artifactPath.split("/").pop()}</span>
                </span>
              )}
              <button
                type="button"
                onClick={() => void handleCopy("output", outputCopyText)}
                className="px-1.5 py-0.5 rounded text-[10px] inline-flex items-center gap-1 transition-colors hover:opacity-80"
                style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                title="复制输出"
              >
                {copiedKey === "output" ? (
                  <Check className="w-3 h-3 text-emerald-600" />
                ) : (
                  <Copy className="w-3 h-3" />
                )}
                <span>{copiedKey === "output" ? "已复制" : "复制"}</span>
              </button>
            </div>
          </div>

          {parsedOutput.isExec ? (
            parsedOutput.stdout || parsedOutput.stderr ? (
              <div className="space-y-1.5">
                {parsedOutput.stdout && (
                  <ScrollableTextBlock
                    label={parsedOutput.stderr ? "stdout" : undefined}
                    text={tryPrettyJsonString(parsedOutput.stdout).formatted}
                    compact={compact}
                  />
                )}
                {parsedOutput.stderr && (
                  <ScrollableTextBlock
                    label="stderr"
                    tone="error"
                    text={parsedOutput.stderr}
                    compact={compact}
                  />
                )}
              </div>
            ) : (
              <div
                className="rounded-lg border px-2.5 py-2 text-[11px] font-mono"
                style={{
                  background: "var(--bg-canvas)",
                  borderColor: "var(--border-hairline)",
                  color: "var(--text-muted)",
                }}
              >
                (无输出)
              </div>
            )
          ) : (
            <ScrollableTextBlock
              text={parsedOutput.text}
              compact={compact}
            />
          )}
        </div>
      )}
    </div>
  );
}
