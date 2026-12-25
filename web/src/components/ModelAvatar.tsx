import { useEffect, useMemo, useRef, useState } from "react";
import { Popover } from "@base-ui/react/popover";
import { motion } from "motion/react";
import { ArrowRightLeft, Check, Clock, Copy, Image as ImageIcon, Loader2, Sparkles, Wrench } from "lucide-react";
import chatglmIcon from "@lobehub/icons-static-svg/icons/chatglm-color.svg";
import claudeIcon from "@lobehub/icons-static-svg/icons/claude-color.svg";
import deepseekIcon from "@lobehub/icons-static-svg/icons/deepseek-color.svg";
import doubaoIcon from "@lobehub/icons-static-svg/icons/doubao-color.svg";
import geminiIcon from "@lobehub/icons-static-svg/icons/gemini-color.svg";
import grokIcon from "@lobehub/icons-static-svg/icons/grok.svg";
import hunyuanIcon from "@lobehub/icons-static-svg/icons/hunyuan-color.svg";
import kimiIcon from "@lobehub/icons-static-svg/icons/kimi-color.svg";
import metaIcon from "@lobehub/icons-static-svg/icons/meta-color.svg";
import minimaxIcon from "@lobehub/icons-static-svg/icons/minimax-color.svg";
import mistralIcon from "@lobehub/icons-static-svg/icons/mistral-color.svg";
import openaiIcon from "@lobehub/icons-static-svg/icons/openai.svg";
import qwenIcon from "@lobehub/icons-static-svg/icons/qwen-color.svg";
import { useWorkbenchStore } from "../store/workbenchStore";

interface BrandMatch {
  label: string;
  src: string;
  mono?: boolean;
}

const BRAND_RULES: Array<{ test: RegExp; brand: BrandMatch }> = [
  { test: /(?:^|[^a-z])(qwen|qwq|qvq|tongyi)/i, brand: { label: "Qwen", src: qwenIcon } },
  { test: /deepseek/i, brand: { label: "DeepSeek", src: deepseekIcon } },
  { test: /(?:claude|anthropic)/i, brand: { label: "Claude", src: claudeIcon } },
  { test: /(?:gemini|gemma|palm)/i, brand: { label: "Gemini", src: geminiIcon } },
  { test: /(?:chatglm|zhipu|(?:^|[^a-z])glm(?:[^a-z]|$))/i, brand: { label: "GLM", src: chatglmIcon } },
  { test: /(?:kimi|moonshot)/i, brand: { label: "Kimi", src: kimiIcon } },
  { test: /(?:minimax|abab)/i, brand: { label: "MiniMax", src: minimaxIcon } },
  { test: /(?:hunyuan|(?:^|[^a-z])hy\d)/i, brand: { label: "Hunyuan", src: hunyuanIcon } },
  { test: /(?:doubao|bytedance|seed-)/i, brand: { label: "Doubao", src: doubaoIcon } },
  { test: /(?:grok|(?:^|[^a-z])xai(?:[^a-z]|$))/i, brand: { label: "Grok", src: grokIcon, mono: true } },
  { test: /(?:llama|(?:^|[^a-z])meta(?:[^a-z]|$))/i, brand: { label: "Meta", src: metaIcon } },
  { test: /(?:mistral|mixtral|codestral|ministral|pixtral)/i, brand: { label: "Mistral", src: mistralIcon } },
  {
    test: /(?:openai|chatgpt|(?:^|[^a-z])gpt(?:[^a-z]|$)|(?:^|[^a-z])o[134](?:-mini|-pro|-preview|$))/i,
    brand: { label: "OpenAI", src: openaiIcon, mono: true },
  },
];

function stripRoutingPrefix(model: string): string {
  return model
    .trim()
    .replace(/^(?:cn|us|eu|global|openai|anthropic|google|azure|bedrock|vertex)[:/]/i, "");
}

export function matchModelBrand(model?: string | null): BrandMatch | null {
  if (!model) return null;
  const cleaned = stripRoutingPrefix(model);
  for (const rule of BRAND_RULES) {
    if (rule.test.test(cleaned) || rule.test.test(model)) {
      return rule.brand;
    }
  }
  return null;
}

function formatCompactTokens(tokens?: number | null): string | null {
  if (!tokens || tokens <= 0) return null;
  const fmt = (n: number) => (Number.isInteger(n) ? String(n) : n.toFixed(1).replace(/\.0$/, ""));
  if (tokens >= 1_000_000 && tokens % 100_000 === 0) return `${fmt(tokens / 1_000_000)}M`;
  if (tokens >= 1_000 && tokens % 100 === 0) return `${fmt(tokens / 1_000)}K`;
  if (tokens >= 1_048_576 && tokens % 1_048_576 === 0) return `${tokens / 1_048_576}M`;
  if (tokens >= 1_024 && tokens % 1_024 === 0) return `${tokens / 1_024}K`;
  if (tokens >= 1_000_000) return `${fmt(tokens / 1_000_000)}M`;
  if (tokens >= 1_000) return `${fmt(tokens / 1_000)}K`;
  return String(tokens);
}

function formatTimeHM(ms?: number): string | null {
  if (!ms || !Number.isFinite(ms)) return null;
  const d = new Date(ms);
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${hh}:${mm}`;
}

interface ModelAvatarProps {
  model?: string | null;
  size?: "sm" | "md";
  className?: string;
}

export function ModelAvatar({ model, size = "md", className = "" }: ModelAvatarProps) {
  const brand = matchModelBrand(model);
  const title = model ? (brand ? `${brand.label} · ${model}` : model) : "RustAgent";

  if (size === "sm") {
    if (!brand) {
      return (
        <span
          className={`w-4 h-4 rounded flex items-center justify-center text-[9.5px] font-semibold shrink-0 ${className}`}
          style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
          title={title}
        >
          R
        </span>
      );
    }
    return (
      <span
        className={`w-4 h-4 rounded flex items-center justify-center shrink-0 ${className}`}
        title={title}
      >
        <img
          src={brand.src}
          alt={brand.label}
          className={`w-3.5 h-3.5 object-contain ${brand.mono ? "lobe-mono-icon" : ""}`}
          draggable={false}
        />
      </span>
    );
  }

  if (!brand) {
    return (
      <div
        className={`w-6 h-6 rounded-md flex items-center justify-center text-[11px] font-semibold shrink-0 ${className}`}
        style={{ background: "var(--bg-subtle)", color: "var(--text-primary)" }}
        title={title}
      >
        R
      </div>
    );
  }

  return (
    <div
      className={`w-6 h-6 rounded-md border flex items-center justify-center shrink-0 ${className}`}
      style={{
        background: "var(--bg-surface)",
        borderColor: "var(--border-hairline)",
      }}
      title={title}
    >
      <img
        src={brand.src}
        alt={brand.label}
        className={`w-4 h-4 object-contain ${brand.mono ? "lobe-mono-icon" : ""}`}
        draggable={false}
      />
    </div>
  );
}

interface ModelAvatarHoverCardProps {
  model?: string | null;
  createdAtMs?: number;
  toolCount?: number;
  reasoningDuration?: string;
  className?: string;
}

export function ModelAvatarHoverCard({
  model,
  createdAtMs,
  toolCount = 0,
  reasoningDuration,
  className = "",
}: ModelAvatarHoverCardProps) {
  const runtimeConfig = useWorkbenchStore((s) => s.runtimeConfig);
  const switchActiveModel = useWorkbenchStore((s) => s.switchActiveModel);

  const [open, setOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const [switching, setSwitching] = useState(false);

  const openTimerRef = useRef<number>(0);
  const closeTimerRef = useRef<number>(0);

  useEffect(() => {
    return () => {
      if (openTimerRef.current) window.clearTimeout(openTimerRef.current);
      if (closeTimerRef.current) window.clearTimeout(closeTimerRef.current);
    };
  }, []);

  const clearTimers = () => {
    if (openTimerRef.current) {
      window.clearTimeout(openTimerRef.current);
      openTimerRef.current = 0;
    }
    if (closeTimerRef.current) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = 0;
    }
  };

  const handleEnter = () => {
    if (closeTimerRef.current) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = 0;
    }
    if (!open && !openTimerRef.current) {
      openTimerRef.current = window.setTimeout(() => {
        openTimerRef.current = 0;
        setOpen(true);
      }, 180);
    }
  };

  const handleLeave = () => {
    if (openTimerRef.current) {
      window.clearTimeout(openTimerRef.current);
      openTimerRef.current = 0;
    }
    if (!closeTimerRef.current) {
      closeTimerRef.current = window.setTimeout(() => {
        closeTimerRef.current = 0;
        setOpen(false);
      }, 140);
    }
  };

  const resolvedModel = model || runtimeConfig?.activeModel || "";
  const brand = matchModelBrand(resolvedModel);

  const providerEntry = useMemo(() => {
    const list = runtimeConfig?.providers ?? [];
    if (!resolvedModel) return list.find((p) => p.name === runtimeConfig?.defaultProvider);
    return (
      list.find(
        (p) =>
          p.models.includes(resolvedModel) ||
          p.defaultModel === resolvedModel ||
          Boolean(p.modelLimits?.[resolvedModel]) ||
          Boolean(p.modelModalities?.[resolvedModel]),
      ) ?? list.find((p) => p.name === runtimeConfig?.defaultProvider)
    );
  }, [runtimeConfig, resolvedModel]);

  const limits = resolvedModel ? providerEntry?.modelLimits?.[resolvedModel] : undefined;
  const modalities = resolvedModel ? providerEntry?.modelModalities?.[resolvedModel] : undefined;
  const ctxLabel = formatCompactTokens(limits?.contextWindow);
  const outLabel = formatCompactTokens(limits?.maxOutputTokens);
  const supportsVision = Boolean(modalities?.includes("image"));
  const hasModalityInfo = Boolean(modalities && modalities.length > 0);
  const hasSpecs = Boolean(ctxLabel || outLabel || hasModalityInfo);

  const timeLabel = formatTimeHM(createdAtMs);
  const hasFooter = Boolean(timeLabel || toolCount > 0 || reasoningDuration);

  const isCurrentActive =
    Boolean(resolvedModel) &&
    resolvedModel === runtimeConfig?.activeModel &&
    (!providerEntry || providerEntry.name === runtimeConfig?.defaultProvider);

  const canSwitchToModel = Boolean(providerEntry && resolvedModel && !isCurrentActive);

  const handleCopyModel = () => {
    if (!resolvedModel) return;
    void navigator.clipboard?.writeText(resolvedModel);
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1400);
  };

  const handleSwitch = async () => {
    if (!providerEntry || !resolvedModel || switching) return;
    setSwitching(true);
    await switchActiveModel(providerEntry.name, resolvedModel);
    setSwitching(false);
  };

  return (
    <Popover.Root
      open={open}
      onOpenChange={(next) => {
        clearTimers();
        setOpen(next);
      }}
    >
      <Popover.Trigger
        render={
          <button
            type="button"
            onMouseEnter={handleEnter}
            onMouseLeave={handleLeave}
            className={`rounded-md transition-transform hover:scale-105 focus:outline-none focus-visible:ring-1 focus-visible:ring-[var(--border-strong)] cursor-pointer shrink-0 ${className}`}
            aria-label={resolvedModel ? `查看模型 ${resolvedModel} 详情` : "查看模型详情"}
          />
        }
      >
        <ModelAvatar model={resolvedModel} />
      </Popover.Trigger>

      <Popover.Portal>
        <Popover.Positioner side="bottom" align="start" sideOffset={8} className="z-50">
          <Popover.Popup
            className="outline-none"
            onMouseEnter={handleEnter}
            onMouseLeave={handleLeave}
          >
            <motion.div
              initial={{ opacity: 0, y: 4, scale: 0.97 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              transition={{ duration: 0.14, ease: [0.22, 1, 0.36, 1] }}
              className="popover-surface w-[264px] max-w-[86vw] rounded-xl p-3 space-y-2.5 text-[12px]"
            >
              {/* Header: Brand logo + Model ID + Copy */}
              <div className="flex items-start justify-between gap-2">
                <div className="flex items-center gap-2 min-w-0">
                  <ModelAvatar model={resolvedModel} />
                  <div className="min-w-0">
                    <div
                      className="text-[12.5px] font-semibold leading-tight truncate"
                      style={{ color: "var(--text-primary)" }}
                    >
                      {brand?.label ?? "RustAgent"}
                    </div>
                    <div
                      className="font-mono text-[11px] truncate mt-0.5"
                      style={{ color: "var(--text-muted)" }}
                      title={resolvedModel || "未指定模型"}
                    >
                      {resolvedModel || "未指定模型"}
                    </div>
                  </div>
                </div>
                {resolvedModel && (
                  <button
                    type="button"
                    onClick={handleCopyModel}
                    title="复制模型 ID"
                    className="bui-icon-btn w-6 h-6 flex items-center justify-center shrink-0"
                    style={{ color: copied ? "var(--status-run)" : "var(--text-muted)" }}
                  >
                    {copied ? <Check className="w-3.5 h-3.5" /> : <Copy className="w-3.5 h-3.5" />}
                  </button>
                )}
              </div>

              {/* Provider & quick switch */}
              {providerEntry && (
                <div className="flex items-center justify-between gap-2">
                  <span
                    className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-md font-mono text-[10.5px] truncate"
                    style={{ background: "var(--bg-subtle)", color: "var(--text-secondary)" }}
                  >
                    <span
                      className="w-1.5 h-1.5 rounded-full shrink-0"
                      style={{ background: isCurrentActive ? "var(--status-run)" : "var(--text-muted)" }}
                    />
                    <span className="truncate">{providerEntry.name}</span>
                  </span>

                  {canSwitchToModel ? (
                    <button
                      type="button"
                      disabled={switching}
                      onClick={() => void handleSwitch()}
                      className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[10.5px] font-medium transition-colors hover:opacity-85 disabled:opacity-50 shrink-0"
                      style={{
                        background: "var(--accent-solid)",
                        color: "var(--accent-solid-text)",
                      }}
                    >
                      {switching ? (
                        <Loader2 className="w-2.5 h-2.5 animate-spin" />
                      ) : (
                        <ArrowRightLeft className="w-2.5 h-2.5" />
                      )}
                      <span>切换</span>
                    </button>
                  ) : isCurrentActive ? (
                    <span className="text-[10.5px] shrink-0" style={{ color: "var(--status-run)" }}>
                      当前使用
                    </span>
                  ) : null}
                </div>
              )}

              {/* Specs: Context window / Max output / Modalities */}
              {hasSpecs && (
                <div
                  className="grid grid-cols-2 gap-1.5 pt-2 border-t"
                  style={{ borderColor: "var(--border-hairline)" }}
                >
                  {ctxLabel && (
                    <div
                      className="rounded-lg px-2 py-1.5"
                      style={{ background: "var(--bg-canvas)" }}
                    >
                      <div className="text-[10px]" style={{ color: "var(--text-muted)" }}>
                        上下文窗口
                      </div>
                      <div
                        className="font-mono text-[12px] font-medium mt-0.5"
                        style={{ color: "var(--text-primary)" }}
                      >
                        {ctxLabel}
                      </div>
                    </div>
                  )}
                  {outLabel && (
                    <div
                      className="rounded-lg px-2 py-1.5"
                      style={{ background: "var(--bg-canvas)" }}
                    >
                      <div className="text-[10px]" style={{ color: "var(--text-muted)" }}>
                        最大输出
                      </div>
                      <div
                        className="font-mono text-[12px] font-medium mt-0.5"
                        style={{ color: "var(--text-primary)" }}
                      >
                        {outLabel}
                      </div>
                    </div>
                  )}
                  {hasModalityInfo && (
                    <div
                      className="col-span-2 rounded-lg px-2 py-1.5 flex items-center justify-between gap-2"
                      style={{ background: "var(--bg-canvas)" }}
                    >
                      <span className="text-[10px]" style={{ color: "var(--text-muted)" }}>
                        输入模态
                      </span>
                      <span
                        className="inline-flex items-center gap-1 text-[11px] font-medium"
                        style={{
                          color: supportsVision ? "var(--status-run)" : "var(--text-secondary)",
                        }}
                      >
                        {supportsVision && <ImageIcon className="w-3 h-3" />}
                        <span>{supportsVision ? "文本 + 图像" : "仅文本"}</span>
                      </span>
                    </div>
                  )}
                </div>
              )}

              {/* Footer: Reply time, tool calls, reasoning duration */}
              {hasFooter && (
                <div
                  className="pt-2 border-t flex items-center flex-wrap gap-x-3 gap-y-1 text-[11px]"
                  style={{ borderColor: "var(--border-hairline)", color: "var(--text-muted)" }}
                >
                  {timeLabel && (
                    <span className="inline-flex items-center gap-1 font-mono">
                      <Clock className="w-3 h-3" />
                      <span>{timeLabel}</span>
                    </span>
                  )}
                  {toolCount > 0 && (
                    <span className="inline-flex items-center gap-1">
                      <Wrench className="w-3 h-3" />
                      <span>{toolCount} 次工具</span>
                    </span>
                  )}
                  {reasoningDuration && (
                    <span className="inline-flex items-center gap-1">
                      <Sparkles className="w-3 h-3" />
                      <span>思考 {reasoningDuration}</span>
                    </span>
                  )}
                </div>
              )}
            </motion.div>
          </Popover.Popup>
        </Popover.Positioner>
      </Popover.Portal>
    </Popover.Root>
  );
}
