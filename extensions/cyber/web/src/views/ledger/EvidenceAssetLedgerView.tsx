import { useMemo, useState } from "react";
import {
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Copy,
  Crosshair,
  Database,
  Download,
  FileCheck2,
  FileCode2,
  Flag,
  Globe,
  KeyRound,
  Search,
  Server,
  ShieldAlert,
  ShieldCheck,
  Terminal,
  XCircle,
} from "lucide-react";
import {
  ToolPayloadViewer,
  type FactItem,
  type ToolCallItem,
  type WorkbenchSession,
} from "@ai-harness/workbench-core";
import { getCandidateFlags } from "../../types";
import { FlagReviewBar } from "../../warroom/flag-review";

interface EvidenceAssetLedgerViewProps {
  session: WorkbenchSession;
  onInspectInDag: (nodeId: string) => void;
}

type LedgerTab = "facts" | "assets" | "tools" | "flags";
type FactFilter = "all" | "active" | "evidenced" | "unevidenced" | "retired";

interface ExtractedAsset {
  id: string;
  category: "endpoint" | "path" | "credential" | "host";
  value: string;
  source: string;
  dagNodeId?: string;
}

function extractAssets(session: WorkbenchSession): ExtractedAsset[] {
  const seen = new Set<string>();
  const assets: ExtractedAsset[] = [];

  const push = (
    category: ExtractedAsset["category"],
    raw: string,
    source: string,
    dagNodeId?: string,
  ) => {
    const cleaned = raw.trim().replace(/[),.;'"`\]}>]+$/, "");
    if (cleaned.length < 3 || cleaned.length > 220) return;
    const dedupKey = `${category}:${cleaned}`;
    if (seen.has(dedupKey)) return;
    seen.add(dedupKey);
    assets.push({
      id: `asset-${assets.length + 1}`,
      category,
      value: cleaned,
      source,
      dagNodeId,
    });
  };

  const scanText = (text: string, source: string, dagNodeId?: string) => {
    if (!text) return;

    // 1. Full URLs
    const urlMatches = text.match(/https?:\/\/[^\s"'<>`)\]]+/gi) ?? [];
    for (const u of urlMatches) push("endpoint", u, source, dagNodeId);

    // 2. Relative API / Web routes
    const routeMatches =
      text.match(/(?:^|[\s"'`(])(\/(?:api|admin|login|auth|upload|download|flag|debug|graphql|v[0-9])\/?[a-zA-Z0-9._\-/{}?=&%]*)/gi) ?? [];
    for (const r of routeMatches) {
      const m = r.trim().replace(/^["'`(]+/, "");
      push("endpoint", m, source, dagNodeId);
    }

    // 3. Interesting file paths
    const fileMatches =
      text.match(/(?:\/(?:etc|var|opt|app|home|root|tmp|proc|usr)\/[a-zA-Z0-9._\-/]+|\b[a-zA-Z0-9_\-]+\.(?:php|py|js|ts|json|env|conf|yaml|yml|sql|db|sqlite|key|pem|txt|sh)\b)/g) ?? [];
    for (const fp of fileMatches) {
      if (fp.startsWith("http")) continue;
      push("path", fp, source, dagNodeId);
    }

    // 4. Credentials / tokens / cookies
    const credPatterns = [
      /(?:Bearer\s+[A-Za-z0-9._\-]{12,})/g,
      /(?:(?:token|api[_-]?key|secret|password|passwd|session|cookie|jwt)\s*[:=]\s*["']?[A-Za-z0-9._\-/+]{6,}["']?)/gi,
    ];
    for (const pat of credPatterns) {
      const matches = text.match(pat) ?? [];
      for (const c of matches) push("credential", c, source, dagNodeId);
    }

    // 5. IPv4 + optional port
    const ipMatches = text.match(/\b(?:\d{1,3}\.){3}\d{1,3}(?::\d{1,5})?\b/g) ?? [];
    for (const ip of ipMatches) push("host", ip, source, dagNodeId);
  };

  if (session.url) {
    scanText(session.url, "目标入口", "origin");
  }
  for (const f of session.board.facts) {
    scanText(f.val, `Fact ${f.key}`, `fact:${f.key}`);
    for (const ev of f.evidence ?? []) {
      scanText(ev, `Fact ${f.key} 证据`, `fact:${f.key}`);
    }
  }
  for (const m of session.messages) {
    for (const t of m.tools ?? []) {
      if (t.argsJson) scanText(t.argsJson, `Tool ${t.name}`, `tool:${t.id}`);
      if (t.output) scanText(t.output.slice(0, 4000), `Tool ${t.name}`, `tool:${t.id}`);
    }
  }

  return assets;
}

function buildMarkdownWriteup(
  session: WorkbenchSession,
  assets: ExtractedAsset[],
): string {
  const lines: string[] = [];
  const flags = getCandidateFlags(session);
  const activeFacts = session.board.facts.filter((f) => f.status !== "retired");
  const allTools = session.messages.flatMap((m) => m.tools ?? []);

  lines.push(`# ${session.title || "CTF / 渗透测试复盘报告"}`);
  lines.push("");
  if (session.url) lines.push(`- **目标地址**: ${session.url}`);
  lines.push(`- **任务状态**: ${session.status} (Rev ${session.board.revision ?? session.step}, ${session.progress}%)`);
  lines.push(`- **导出时间**: ${new Date().toLocaleString("zh-CN", { hour12: false })}`);
  lines.push("");

  if (flags.length > 0) {
    lines.push("## 1. Flag 汇总");
    lines.push("");
    for (const fl of flags) {
      const badge =
        fl.status === "verified" ? "✅ 已确认" : fl.status === "rejected" ? "❌ 已打回" : "⏳ 待核验";
      lines.push(`- \`${fl.value}\` — ${badge} (来源: \`${fl.source}\`${fl.note ? `, 备注: ${fl.note}` : ""})`);
    }
    lines.push("");
  }

  if (session.board.completion?.description) {
    lines.push("## 2. 最终结论");
    lines.push("");
    lines.push(session.board.completion.description);
    lines.push("");
  }

  lines.push("## 3. 证据链与已验证事实");
  lines.push("");
  if (activeFacts.length === 0) {
    lines.push("_暂无已验证事实。_");
  } else {
    for (const f of activeFacts) {
      lines.push(`### ${f.key} (${f.source})`);
      lines.push(f.val);
      if (f.evidence && f.evidence.length > 0) {
        lines.push("");
        lines.push("**证据片段：**");
        for (const ev of f.evidence) {
          lines.push("```text");
          lines.push(ev.trim());
          lines.push("```");
        }
      }
      lines.push("");
    }
  }

  if (assets.length > 0) {
    lines.push("## 4. 关键资产清单");
    lines.push("");
    for (const a of assets.slice(0, 60)) {
      lines.push(`- [${a.category}] \`${a.value}\` _(来源: ${a.source})_`);
    }
    lines.push("");
  }

  if (allTools.length > 0) {
    lines.push("## 5. 工具执行记录");
    lines.push("");
    for (const t of allTools) {
      lines.push(`- **${t.name}** (${t.status}): ${t.summary || "(无摘要)"}`);
    }
    lines.push("");
  }

  return lines.join("\n");
}

function formatTime(ms?: number): string {
  if (!ms || ms <= 0) return "--";
  return new Date(ms).toLocaleTimeString("zh-CN", {
    hour12: false,
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export function EvidenceAssetLedgerView({
  session,
  onInspectInDag,
}: EvidenceAssetLedgerViewProps) {
  const [tab, setTab] = useState<LedgerTab>("facts");
  const [factFilter, setFactFilter] = useState<FactFilter>("all");
  const [assetCategory, setAssetCategory] = useState<"all" | ExtractedAsset["category"]>("all");
  const [query, setQuery] = useState("");
  const [expandedFacts, setExpandedFacts] = useState<Record<string, boolean>>({});
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>({});
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const flags = getCandidateFlags(session);
  const facts = session.board.facts ?? [];
  const tools = useMemo<ToolCallItem[]>(
    () => session.messages.flatMap((m) => m.tools ?? []),
    [session.messages],
  );
  const assets = useMemo(() => extractAssets(session), [session]);

  const activeFacts = facts.filter((f) => f.status !== "retired");
  const retiredFacts = facts.filter((f) => f.status === "retired");
  const evidencedFactsCount = activeFacts.filter((f) => (f.evidence?.length ?? 0) > 0).length;
  const totalEvidenceSnippets = facts.reduce((acc, f) => acc + (f.evidence?.length ?? 0), 0);
  const evidenceCoveragePct =
    activeFacts.length > 0 ? Math.round((evidencedFactsCount / activeFacts.length) * 100) : 0;

  const q = query.trim().toLowerCase();

  const filteredFacts = useMemo(() => {
    return facts.filter((f) => {
      if (factFilter === "active" && f.status === "retired") return false;
      if (factFilter === "retired" && f.status !== "retired") return false;
      if (factFilter === "evidenced" && ((f.evidence?.length ?? 0) === 0 || f.status === "retired")) return false;
      if (factFilter === "unevidenced" && ((f.evidence?.length ?? 0) > 0 || f.status === "retired")) return false;
      if (!q) return true;
      return (
        f.key.toLowerCase().includes(q) ||
        f.val.toLowerCase().includes(q) ||
        f.source.toLowerCase().includes(q) ||
        (f.evidence ?? []).some((e) => e.toLowerCase().includes(q))
      );
    });
  }, [facts, factFilter, q]);

  const filteredAssets = useMemo(() => {
    return assets.filter((a) => {
      if (assetCategory !== "all" && a.category !== assetCategory) return false;
      if (!q) return true;
      return (
        a.value.toLowerCase().includes(q) ||
        a.source.toLowerCase().includes(q) ||
        a.category.toLowerCase().includes(q)
      );
    });
  }, [assets, assetCategory, q]);

  const filteredTools = useMemo(() => {
    return tools.filter((t) => {
      if (!q) return true;
      return (
        t.name.toLowerCase().includes(q) ||
        (t.summary || "").toLowerCase().includes(q) ||
        (t.argsJson || "").toLowerCase().includes(q) ||
        (t.output || "").toLowerCase().includes(q)
      );
    });
  }, [tools, q]);

  const copyText = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      window.setTimeout(() => setCopiedKey(null), 1500);
    } catch {
      // Clipboard may be unavailable
    }
  };

  const handleDownloadWriteup = () => {
    const md = buildMarkdownWriteup(session, assets);
    const blob = new Blob([md], { type: "text/markdown;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    const safeName = (session.title || session.id)
      .replace(/[^a-zA-Z0-9_\-\u4e00-\u9fa5]+/g, "_")
      .slice(0, 48);
    a.href = url;
    a.download = `writeup-${safeName || "session"}.md`;
    a.click();
    URL.revokeObjectURL(url);
  };

  const toggleFact = (fact: FactItem) => {
    setExpandedFacts((prev) => ({ ...prev, [fact.key]: !prev[fact.key] }));
  };

  const toggleTool = (toolId: string) => {
    setExpandedTools((prev) => ({ ...prev, [toolId]: !prev[toolId] }));
  };

  return (
    <div
      className="flex-1 min-h-0 flex flex-col overflow-hidden"
      style={{ background: "var(--bg-canvas)" }}
    >
      {/* Top KPI Summary + Writeup Export */}
      <div
        className="px-4 py-3 border-b flex items-center justify-between gap-3 flex-wrap shrink-0"
        style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)" }}
      >
        <div className="flex items-center gap-2.5 flex-wrap">
          <div
            className="px-3 py-1.5 rounded-xl border flex items-center gap-2"
            style={{ background: "var(--bg-subtle)", borderColor: "var(--border-hairline)" }}
          >
            <Flag className="w-3.5 h-3.5 text-amber-600" />
            <div className="text-[11.5px]">
              <span className="font-mono font-semibold">{flags.length}</span>
              <span className="ml-1" style={{ color: "var(--text-muted)" }}>
                Flag ({flags.filter((f) => f.status === "verified").length} 确认)
              </span>
            </div>
          </div>

          <div
            className="px-3 py-1.5 rounded-xl border flex items-center gap-2"
            style={{ background: "var(--bg-subtle)", borderColor: "var(--border-hairline)" }}
          >
            <FileCheck2 className="w-3.5 h-3.5 text-emerald-600" />
            <div className="text-[11.5px]">
              <span className="font-mono font-semibold">{activeFacts.length}</span>
              <span className="ml-1" style={{ color: "var(--text-muted)" }}>
                有效事实 · 证据覆盖 {evidenceCoveragePct}% ({totalEvidenceSnippets} 条)
              </span>
            </div>
          </div>

          <div
            className="px-3 py-1.5 rounded-xl border flex items-center gap-2"
            style={{ background: "var(--bg-subtle)", borderColor: "var(--border-hairline)" }}
          >
            <Database className="w-3.5 h-3.5 text-blue-600" />
            <div className="text-[11.5px]">
              <span className="font-mono font-semibold">{assets.length}</span>
              <span className="ml-1" style={{ color: "var(--text-muted)" }}>
                提取资产
              </span>
            </div>
          </div>

          {retiredFacts.length > 0 && (
            <div
              className="px-2.5 py-1.5 rounded-xl border text-[11.5px]"
              style={{ background: "var(--bg-subtle)", borderColor: "var(--border-hairline)", color: "var(--text-muted)" }}
            >
              已废弃 <span className="font-mono font-semibold">{retiredFacts.length}</span>
            </div>
          )}
        </div>

        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={() => void copyText("writeup-copy", buildMarkdownWriteup(session, assets))}
            className="h-8 px-3 rounded-lg border text-[11.5px] font-medium flex items-center gap-1.5 transition-colors hover:opacity-85"
            style={{
              background: "var(--bg-subtle)",
              borderColor: "var(--border-hairline)",
              color: "var(--text-primary)",
            }}
          >
            {copiedKey === "writeup-copy" ? (
              <Check className="w-3.5 h-3.5 text-emerald-600" />
            ) : (
              <Copy className="w-3.5 h-3.5" />
            )}
            <span>{copiedKey === "writeup-copy" ? "已复制 Writeup" : "复制 Writeup"}</span>
          </button>

          <button
            type="button"
            onClick={handleDownloadWriteup}
            className="h-8 px-3 rounded-lg text-[11.5px] font-medium flex items-center gap-1.5 transition-opacity hover:opacity-90"
            style={{
              background: "var(--accent-solid)",
              color: "var(--accent-solid-text)",
            }}
          >
            <Download className="w-3.5 h-3.5" />
            <span>导出 .md</span>
          </button>
        </div>
      </div>

      {/* Tabs & Search Bar */}
      <div
        className="px-4 py-2 border-b flex items-center justify-between gap-3 flex-wrap shrink-0"
        style={{ background: "var(--bg-canvas)", borderColor: "var(--border-hairline)" }}
      >
        <div
          className="inline-flex p-0.5 rounded-lg border text-[11.5px] font-medium"
          style={{ background: "var(--bg-subtle)", borderColor: "var(--border-hairline)" }}
        >
          {(
            [
              { id: "facts", label: `证据链事实 (${facts.length})` },
              { id: "assets", label: `提取资产 (${assets.length})` },
              { id: "tools", label: `复现命令 (${tools.length})` },
              { id: "flags", label: `候选 Flag (${flags.length})` },
            ] as const
          ).map((item) => (
            <button
              key={item.id}
              type="button"
              onClick={() => setTab(item.id)}
              className="px-2.5 py-1 rounded-md transition-colors"
              style={
                tab === item.id
                  ? {
                      background: "var(--bg-surface)",
                      color: "var(--text-primary)",
                      boxShadow: "0 1px 2px rgba(0,0,0,0.06)",
                    }
                  : { color: "var(--text-muted)" }
              }
            >
              {item.label}
            </button>
          ))}
        </div>

        <div
          className="flex items-center gap-2 px-2.5 h-8 rounded-lg border w-full sm:w-64"
          style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)" }}
        >
          <Search className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--text-muted)" }} />
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="搜索 Fact、证据、路径、命令…"
            className="flex-1 min-w-0 bg-transparent outline-none text-[12px]"
          />
        </div>
      </div>

      {/* Main Scrollable Ledger Body */}
      <div className="flex-1 min-h-0 overflow-y-auto thin-scroll p-4 pb-24 space-y-3">
        {/* TAB 1: FACTS & EVIDENCE */}
        {tab === "facts" && (
          <>
            <div className="flex items-center gap-1.5 flex-wrap text-[11.5px]">
              {(
                [
                  { id: "all", label: `全部 (${facts.length})` },
                  { id: "active", label: `有效 (${activeFacts.length})` },
                  { id: "evidenced", label: `有证据 (${evidencedFactsCount})` },
                  {
                    id: "unevidenced",
                    label: `缺证据 (${activeFacts.length - evidencedFactsCount})`,
                  },
                  { id: "retired", label: `已废弃 (${retiredFacts.length})` },
                ] as const
              ).map((f) => (
                <button
                  key={f.id}
                  type="button"
                  onClick={() => setFactFilter(f.id)}
                  className="px-2.5 py-1 rounded-full border transition-colors"
                  style={
                    factFilter === f.id
                      ? {
                          background: "var(--accent-solid)",
                          color: "var(--accent-solid-text)",
                          borderColor: "transparent",
                        }
                      : {
                          background: "var(--bg-surface)",
                          color: "var(--text-secondary)",
                          borderColor: "var(--border-hairline)",
                        }
                  }
                >
                  {f.label}
                </button>
              ))}
            </div>

            {filteredFacts.length === 0 ? (
              <div
                className="rounded-2xl border p-8 text-center text-[13px]"
                style={{
                  background: "var(--bg-surface)",
                  borderColor: "var(--border-hairline)",
                  color: "var(--text-muted)",
                }}
              >
                没有匹配的事实记录。
              </div>
            ) : (
              <div className="space-y-2">
                {filteredFacts.map((fact) => {
                  const evCount = fact.evidence?.length ?? 0;
                  const isRetired = fact.status === "retired";
                  const isExpanded = Boolean(expandedFacts[fact.key]);
                  return (
                    <div
                      key={fact.key}
                      className="rounded-xl border overflow-hidden"
                      style={{
                        background: "var(--bg-surface)",
                        borderColor: isRetired
                          ? "var(--border-hairline)"
                          : evCount > 0
                            ? "rgba(16, 185, 129, 0.3)"
                            : "rgba(217, 119, 6, 0.28)",
                        opacity: isRetired ? 0.72 : 1,
                      }}
                    >
                      <div className="px-3.5 py-2.5 flex items-start gap-2.5">
                        <button
                          type="button"
                          onClick={() => toggleFact(fact)}
                          className="mt-0.5 p-0.5 rounded hover:opacity-80 shrink-0"
                          style={{ color: "var(--text-muted)" }}
                          title={isExpanded ? "收起证据" : "展开证据与溯源"}
                        >
                          {isExpanded ? (
                            <ChevronDown className="w-4 h-4" />
                          ) : (
                            <ChevronRight className="w-4 h-4" />
                          )}
                        </button>

                        <div className="flex-1 min-w-0 space-y-1.5">
                          <div className="flex items-center gap-2 flex-wrap">
                            <span
                              className="font-mono text-[12px] font-semibold px-1.5 py-0.5 rounded"
                              style={{
                                background: isRetired
                                  ? "var(--bg-subtle)"
                                  : "rgba(16, 185, 129, 0.14)",
                                color: isRetired ? "var(--text-muted)" : "#047857",
                              }}
                            >
                              {fact.key}
                            </span>

                            {evCount > 0 ? (
                              <span
                                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[10.5px] font-medium"
                                style={{
                                  background: "rgba(16, 185, 129, 0.12)",
                                  color: "#047857",
                                }}
                              >
                                <ShieldCheck className="w-3 h-3" />
                                {evCount} 条证据
                              </span>
                            ) : (
                              <span
                                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[10.5px] font-medium"
                                style={{
                                  background: "rgba(217, 119, 6, 0.12)",
                                  color: "#b45309",
                                }}
                              >
                                <ShieldAlert className="w-3 h-3" />
                                无证据片段
                              </span>
                            )}

                            {isRetired && (
                              <span
                                className="px-1.5 py-0.5 rounded text-[10.5px]"
                                style={{
                                  background: "rgba(220, 38, 38, 0.1)",
                                  color: "#dc2626",
                                }}
                              >
                                已废弃{fact.supersededBy ? ` → ${fact.supersededBy}` : ""}
                              </span>
                            )}

                            <span
                              className="font-mono text-[10.5px]"
                              style={{ color: "var(--text-muted)" }}
                            >
                              来源: {fact.source}
                            </span>

                            {fact.fromIntent && (
                              <span
                                className="font-mono text-[10.5px] px-1.5 py-0.5 rounded"
                                style={{
                                  background: "var(--bg-subtle)",
                                  color: "var(--text-secondary)",
                                }}
                              >
                                Intent {fact.fromIntent}
                              </span>
                            )}

                            <span
                              className="ml-auto font-mono text-[10.5px]"
                              style={{ color: "var(--text-muted)" }}
                            >
                              {formatTime(fact.createdAtMs)}
                            </span>
                          </div>

                          <div
                            className={`text-[12.5px] leading-relaxed whitespace-pre-wrap break-words ${
                              isRetired ? "line-through" : ""
                            }`}
                            style={{ color: "var(--text-primary)" }}
                          >
                            {fact.val}
                          </div>

                          {fact.retiredReason && (
                            <div className="text-[11px]" style={{ color: "#dc2626" }}>
                              废弃原因：{fact.retiredReason}
                            </div>
                          )}
                        </div>

                        <div className="flex items-center gap-1 shrink-0">
                          <button
                            type="button"
                            onClick={() => void copyText(`fact-${fact.key}`, fact.val)}
                            className="bui-icon-btn w-7 h-7 flex items-center justify-center"
                            title="复制事实内容"
                          >
                            {copiedKey === `fact-${fact.key}` ? (
                              <Check className="w-3.5 h-3.5 text-emerald-600" />
                            ) : (
                              <Copy className="w-3.5 h-3.5" />
                            )}
                          </button>
                          <button
                            type="button"
                            onClick={() => onInspectInDag(`fact:${fact.key}`)}
                            className="bui-icon-btn w-7 h-7 flex items-center justify-center"
                            title="在黑板图谱中定位"
                          >
                            <Crosshair className="w-3.5 h-3.5" />
                          </button>
                        </div>
                      </div>

                      {isExpanded && (
                        <div
                          className="px-4 py-3 border-t space-y-2"
                          style={{
                            background: "var(--bg-subtle)",
                            borderColor: "var(--border-hairline)",
                          }}
                        >
                          {(fact.fromFacts?.length ?? 0) > 0 && (
                            <div className="text-[11px]" style={{ color: "var(--text-secondary)" }}>
                              前置推导事实：<code className="font-mono">{fact.fromFacts!.join(", ")}</code>
                            </div>
                          )}

                          {evCount === 0 ? (
                            <div className="text-[11.5px]" style={{ color: "var(--text-muted)" }}>
                              该事实未附带原始证据片段（可能来自初始上下文或纯推理汇总）。
                            </div>
                          ) : (
                            <div className="space-y-2">
                              {fact.evidence!.map((ev, idx) => (
                                <div
                                  key={idx}
                                  className="rounded-lg border overflow-hidden"
                                  style={{
                                    background: "var(--bg-surface)",
                                    borderColor: "var(--border-hairline)",
                                  }}
                                >
                                  <div
                                    className="px-2.5 py-1 border-b flex items-center justify-between text-[10.5px] font-mono"
                                    style={{
                                      borderColor: "var(--border-hairline)",
                                      color: "var(--text-muted)",
                                    }}
                                  >
                                    <span>证据片段 #{idx + 1}</span>
                                    <button
                                      type="button"
                                      onClick={() => void copyText(`ev-${fact.key}-${idx}`, ev)}
                                      className="inline-flex items-center gap-1 hover:opacity-80"
                                    >
                                      {copiedKey === `ev-${fact.key}-${idx}` ? (
                                        <Check className="w-3 h-3 text-emerald-600" />
                                      ) : (
                                        <Copy className="w-3 h-3" />
                                      )}
                                      <span>{copiedKey === `ev-${fact.key}-${idx}` ? "已复制" : "复制"}</span>
                                    </button>
                                  </div>
                                  <pre className="p-2.5 text-[11px] font-mono overflow-x-auto max-h-52 whitespace-pre-wrap break-all">
                                    {ev}
                                  </pre>
                                </div>
                              ))}
                            </div>
                          )}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </>
        )}

        {/* TAB 2: EXTRACTED ASSETS */}
        {tab === "assets" && (
          <>
            <div className="flex items-center gap-1.5 flex-wrap text-[11.5px]">
              {(
                [
                  { id: "all", label: `全部 (${assets.length})` },
                  {
                    id: "endpoint",
                    label: `URL / 接口 (${assets.filter((a) => a.category === "endpoint").length})`,
                  },
                  {
                    id: "path",
                    label: `文件 / 源码 (${assets.filter((a) => a.category === "path").length})`,
                  },
                  {
                    id: "credential",
                    label: `凭证 / Token (${assets.filter((a) => a.category === "credential").length})`,
                  },
                  {
                    id: "host",
                    label: `IP / 主机 (${assets.filter((a) => a.category === "host").length})`,
                  },
                ] as const
              ).map((cat) => (
                <button
                  key={cat.id}
                  type="button"
                  onClick={() => setAssetCategory(cat.id)}
                  className="px-2.5 py-1 rounded-full border transition-colors"
                  style={
                    assetCategory === cat.id
                      ? {
                          background: "var(--accent-solid)",
                          color: "var(--accent-solid-text)",
                          borderColor: "transparent",
                        }
                      : {
                          background: "var(--bg-surface)",
                          color: "var(--text-secondary)",
                          borderColor: "var(--border-hairline)",
                        }
                  }
                >
                  {cat.label}
                </button>
              ))}
            </div>

            {filteredAssets.length === 0 ? (
              <div
                className="rounded-2xl border p-8 text-center text-[13px]"
                style={{
                  background: "var(--bg-surface)",
                  borderColor: "var(--border-hairline)",
                  color: "var(--text-muted)",
                }}
              >
                暂未从黑板事实与工具输出中提取到匹配资产。
              </div>
            ) : (
              <div
                className="rounded-xl border overflow-hidden"
                style={{
                  background: "var(--bg-surface)",
                  borderColor: "var(--border-hairline)",
                }}
              >
                <div className="divide-y" style={{ borderColor: "var(--border-hairline)" }}>
                  {filteredAssets.map((asset) => {
                    const icon =
                      asset.category === "endpoint" ? (
                        <Globe className="w-3.5 h-3.5 text-blue-600 shrink-0" />
                      ) : asset.category === "path" ? (
                        <FileCode2 className="w-3.5 h-3.5 text-violet-600 shrink-0" />
                      ) : asset.category === "credential" ? (
                        <KeyRound className="w-3.5 h-3.5 text-amber-600 shrink-0" />
                      ) : (
                        <Server className="w-3.5 h-3.5 text-emerald-600 shrink-0" />
                      );
                    const catLabel =
                      asset.category === "endpoint"
                        ? "接口"
                        : asset.category === "path"
                          ? "文件"
                          : asset.category === "credential"
                            ? "凭证"
                            : "主机";
                    return (
                      <div
                        key={asset.id}
                        className="px-3.5 py-2 flex items-center gap-2.5 text-[12px]"
                      >
                        {icon}
                        <span
                          className="px-1.5 py-0.5 rounded text-[10px] font-medium shrink-0"
                          style={{
                            background: "var(--bg-subtle)",
                            color: "var(--text-secondary)",
                          }}
                        >
                          {catLabel}
                        </span>
                        <code className="font-mono text-[11.5px] flex-1 min-w-0 truncate select-all">
                          {asset.value}
                        </code>
                        <span
                          className="font-mono text-[10.5px] shrink-0 hidden sm:inline"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {asset.source}
                        </span>
                        <button
                          type="button"
                          onClick={() => void copyText(asset.id, asset.value)}
                          className="bui-icon-btn w-7 h-7 flex items-center justify-center shrink-0"
                          title="复制资产"
                        >
                          {copiedKey === asset.id ? (
                            <Check className="w-3.5 h-3.5 text-emerald-600" />
                          ) : (
                            <Copy className="w-3.5 h-3.5" />
                          )}
                        </button>
                        {asset.dagNodeId && (
                          <button
                            type="button"
                            onClick={() => onInspectInDag(asset.dagNodeId!)}
                            className="bui-icon-btn w-7 h-7 flex items-center justify-center shrink-0"
                            title="在黑板图谱中定位来源"
                          >
                            <Crosshair className="w-3.5 h-3.5" />
                          </button>
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            )}
          </>
        )}

        {/* TAB 3: TOOL COMMANDS */}
        {tab === "tools" && (
          <>
            {filteredTools.length === 0 ? (
              <div
                className="rounded-2xl border p-8 text-center text-[13px]"
                style={{
                  background: "var(--bg-surface)",
                  borderColor: "var(--border-hairline)",
                  color: "var(--text-muted)",
                }}
              >
                暂无工具调用记录。
              </div>
            ) : (
              <div className="space-y-2">
                {filteredTools.map((tool, idx) => {
                  const isExpanded = Boolean(expandedTools[tool.id]);
                  const isFlagTool = tool.name === "report_flag";
                  return (
                    <div
                      key={tool.id}
                      className="rounded-xl border overflow-hidden"
                      style={{
                        background: "var(--bg-surface)",
                        borderColor: isFlagTool
                          ? "rgba(217, 119, 6, 0.4)"
                          : tool.status === "error"
                            ? "rgba(220, 38, 38, 0.35)"
                            : "var(--border-hairline)",
                      }}
                    >
                      <div className="px-3.5 py-2.5 flex items-center gap-2.5">
                        <button
                          type="button"
                          onClick={() => toggleTool(tool.id)}
                          className="p-0.5 rounded hover:opacity-80 shrink-0"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {isExpanded ? (
                            <ChevronDown className="w-4 h-4" />
                          ) : (
                            <ChevronRight className="w-4 h-4" />
                          )}
                        </button>
                        <span
                          className="font-mono text-[10.5px] shrink-0"
                          style={{ color: "var(--text-muted)" }}
                        >
                          #{idx + 1}
                        </span>
                        {isFlagTool ? (
                          <Flag className="w-3.5 h-3.5 text-amber-600 shrink-0" />
                        ) : (
                          <Terminal className="w-3.5 h-3.5 text-violet-600 shrink-0" />
                        )}
                        <span className="font-mono text-[12px] font-semibold shrink-0">
                          {tool.name}
                        </span>
                        {tool.status === "done" ? (
                          <CheckCircle2 className="w-3.5 h-3.5 text-emerald-600 shrink-0" />
                        ) : tool.status === "error" ? (
                          <XCircle className="w-3.5 h-3.5 text-red-600 shrink-0" />
                        ) : (
                          <span className="w-2 h-2 rounded-full bg-blue-500 dot-pulse shrink-0" />
                        )}
                        <span
                          className="text-[12px] flex-1 min-w-0 truncate"
                          style={{ color: "var(--text-secondary)" }}
                          title={tool.summary}
                        >
                          {tool.summary || "(无参数摘要)"}
                        </span>
                        {tool.argsJson && (
                          <button
                            type="button"
                            onClick={() => void copyText(`tool-args-${tool.id}`, tool.argsJson!)}
                            className="bui-icon-btn w-7 h-7 flex items-center justify-center shrink-0"
                            title="复制调用参数 JSON"
                          >
                            {copiedKey === `tool-args-${tool.id}` ? (
                              <Check className="w-3.5 h-3.5 text-emerald-600" />
                            ) : (
                              <Copy className="w-3.5 h-3.5" />
                            )}
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={() => onInspectInDag(`tool:${tool.id}`)}
                          className="bui-icon-btn w-7 h-7 flex items-center justify-center shrink-0"
                          title="在黑板图谱中定位"
                        >
                          <Crosshair className="w-3.5 h-3.5" />
                        </button>
                      </div>

                      {isExpanded && (
                        <div
                          className="px-4 py-3 border-t"
                          style={{
                            background: "var(--bg-subtle)",
                            borderColor: "var(--border-hairline)",
                          }}
                        >
                          <ToolPayloadViewer
                            toolName={tool.name}
                            argsJson={tool.argsJson}
                            output={tool.output}
                            artifactPath={tool.artifactPath}
                            argsLabel="参数 (Args)"
                            outputLabel="返回输出 (Output)"
                          />
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </>
        )}

        {/* TAB 4: CANDIDATE FLAGS */}
        {tab === "flags" && (
          <>
            {flags.length === 0 ? (
              <div
                className="rounded-2xl border p-8 text-center text-[13px]"
                style={{
                  background: "var(--bg-surface)",
                  borderColor: "var(--border-hairline)",
                  color: "var(--text-muted)",
                }}
              >
                尚未检测到候选 Flag。Worker 调用 <code className="font-mono">report_flag</code> 或产出标准格式 Flag 后会自动出现在此处。
              </div>
            ) : (
              <div
                className="rounded-2xl border overflow-hidden"
                style={{ borderColor: "var(--border-hairline)" }}
              >
                <FlagReviewBar flags={flags} />
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
}
