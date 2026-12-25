import { useEffect, useRef, useState } from "react";
import { Tabs } from "@base-ui/react/tabs";
import { useNavigate } from "@tanstack/react-router";
import { AnimatePresence, motion } from "motion/react";
import {
  ArrowUp,
  FileText,
  Image as ImageIcon,
  Link2,
  MessageSquare,
  Paperclip,
  Wrench,
  X,
} from "lucide-react";
import { getActiveDomainPlugins, getDomainPluginByMode } from "../sdk/registry";
import { useWorkbenchStore } from "../store/workbenchStore";
import type { SessionMode } from "../types/protocol";
import { ModelSelector } from "./ModelSelector";

const SPRING_TAB = { type: "spring" as const, stiffness: 460, damping: 34 };

function formatFileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function WelcomeView() {
  const navigate = useNavigate();
  const { createSession, connected, runtimeConfig } = useWorkbenchStore();
  const activePlugins = getActiveDomainPlugins(runtimeConfig?.modes);
  const modeOptions = [
    ...activePlugins.map((p) => ({
      id: p.mode as SessionMode,
      label: p.welcomeTabLabel,
      Icon: p.Icon,
    })),
    { id: "chat" as SessionMode, label: "直接对话 (ReAct)", Icon: MessageSquare },
  ];

  const [mode, setMode] = useState<SessionMode>(modeOptions[0]?.id ?? "chat");
  const [url, setUrl] = useState("");
  const [prompt, setPrompt] = useState("");
  const [files, setFiles] = useState<File[]>([]);
  const [dragOver, setDragOver] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [errMsg, setErrMsg] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  // If the backend does not expose the currently selected mode, fall back cleanly.
  useEffect(() => {
    if (!modeOptions.some((opt) => opt.id === mode)) {
      setMode(modeOptions[0]?.id ?? "chat");
    }
  }, [mode, runtimeConfig?.modes]);

  const selectedPlugin = getDomainPluginByMode(mode);
  const slots = runtimeConfig?.kernelSlots ?? [];
  const requiredSlot = selectedPlugin?.requiredSlot ?? "AgentRunner";
  const requiredPluginHint = selectedPlugin?.requiredPluginHint ?? "runner.react";
  const modeReady =
    slots.length === 0
      ? true
      : slots.some((s) => s.capability === requiredSlot && s.mounted);

  const appendFiles = (incoming: FileList | File[]) => {
    const list = Array.from(incoming);
    if (!list.length) return;
    setFiles((prev) => {
      const next = [...prev];
      for (const f of list) {
        if (
          !next.some(
            (x) => x.name === f.name && x.size === f.size && x.lastModified === f.lastModified,
          )
        ) {
          next.push(f);
        }
      }
      return next;
    });
  };

  const removeFile = (index: number) => {
    setFiles((prev) => prev.filter((_, i) => i !== index));
  };

  const handleStart = async () => {
    setSubmitting(true);
    setErrMsg(null);
    const res = await createSession(mode, url, prompt, files);
    setSubmitting(false);
    if (res.ok && res.session) {
      setUrl("");
      setPrompt("");
      setFiles([]);
      const targetPlugin = getDomainPluginByMode(res.session.mode);
      if (targetPlugin) {
        void navigate({
          to: `${targetPlugin.routePrefix}/${res.session.id}` as never,
          search: { chat: "closed" } as never,
        });
      } else {
        void navigate({
          to: "/chat/$sessionId",
          params: { sessionId: res.session.id },
        });
      }
    } else if (res.error) {
      setErrMsg(res.error);
    }
  };

  const toolCount = runtimeConfig?.loadedTools.length ?? 0;
  const hasDomainModes = activePlugins.length > 0;

  return (
    <section className="flex-1 overflow-y-auto thin-scroll flex flex-col items-center justify-center px-4 py-8">
      <motion.div
        initial={{ opacity: 0, y: 12 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.28, ease: "easeOut" }}
        className="w-full max-w-[680px] space-y-6"
      >
        <div className="text-center space-y-2">
          <h2 className="text-[26px] sm:text-[30px] font-medium tracking-tight">
            {hasDomainModes ? "发起领域任务或直接对话" : "发起直接对话"}
          </h2>
          <p className="text-[14px]" style={{ color: "var(--text-muted)" }}>
            {hasDomainModes
              ? "领域模式进入专属作战画布 + 悬浮对话；直接对话模式保持纯净全屏交互"
              : "通用微内核 ReAct 对话模式，支持工具调用、多模态附件与模型热切换"}
          </p>
        </div>

        <div
          className="composer-shell rounded-2xl p-3.5 space-y-3 transition-colors"
          style={
            dragOver
              ? { borderColor: "var(--accent-solid)", background: "var(--bg-subtle)" }
              : undefined
          }
          onDragOver={(e) => {
            e.preventDefault();
            if (!dragOver) setDragOver(true);
          }}
          onDragLeave={(e) => {
            if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
              setDragOver(false);
            }
          }}
          onDrop={(e) => {
            e.preventDefault();
            setDragOver(false);
            if (e.dataTransfer.files?.length) {
              appendFiles(e.dataTransfer.files);
            }
          }}
        >
          <input
            ref={fileInputRef}
            type="file"
            multiple
            className="hidden"
            onChange={(e) => {
              if (e.target.files?.length) {
                appendFiles(e.target.files);
              }
              e.target.value = "";
            }}
          />

          <div className="flex items-center justify-between gap-2 flex-wrap">
            <Tabs.Root value={mode} onValueChange={(v) => setMode(String(v))}>
              <Tabs.List
                className="relative inline-flex p-0.5 rounded-lg text-[12px] font-medium"
                style={{ background: "var(--bg-subtle)" }}
              >
                {modeOptions.map(({ id, label, Icon }) => {
                  const selected = mode === id;
                  return (
                    <Tabs.Tab
                      key={id}
                      value={id}
                      className="relative z-10 px-3 py-1 rounded-md flex items-center gap-1.5 transition-colors outline-none"
                      style={{ color: selected ? "var(--text-primary)" : "var(--text-muted)" }}
                    >
                      {selected && (
                        <motion.span
                          layoutId="welcome-mode-pill"
                          transition={SPRING_TAB}
                          className="absolute inset-0 rounded-md -z-10 shadow-sm"
                          style={{ background: "var(--bg-surface)" }}
                        />
                      )}
                      <Icon className="w-3.5 h-3.5" />
                      {label}
                    </Tabs.Tab>
                  );
                })}
              </Tabs.List>
            </Tabs.Root>
            <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
              支持拖拽/粘贴附件 · ⌘↵ 快速启动
            </span>
          </div>

          <AnimatePresence initial={false}>
            {connected && !modeReady && (
              <motion.div
                key="slot-warning"
                initial={{ opacity: 0, height: 0 }}
                animate={{ opacity: 1, height: "auto" }}
                exit={{ opacity: 0, height: 0 }}
                className="overflow-hidden"
              >
                <div
                  className="px-3 py-2 rounded-xl text-[12px] border"
                  style={{
                    borderColor: "var(--border-hairline)",
                    background: "var(--bg-subtle)",
                    color: "var(--text-secondary)",
                  }}
                >
                  当前内核未挂载{" "}
                  <code className="font-mono">
                    {requiredSlot} ({requiredPluginHint})
                  </code>{" "}
                  槽位，可在左下角「运行期设置 → 插件与工具」中热挂载。
                </div>
              </motion.div>
            )}
          </AnimatePresence>

          <AnimatePresence initial={false}>
            {selectedPlugin?.showUrlInput && (
              <motion.div
                key="domain-url-bar"
                initial={{ opacity: 0, height: 0 }}
                animate={{ opacity: 1, height: "auto" }}
                exit={{ opacity: 0, height: 0 }}
                transition={{ duration: 0.18 }}
                className="overflow-hidden"
              >
                <div
                  className="flex items-center gap-2 px-3 h-10 rounded-xl border"
                  style={{
                    background: "var(--bg-canvas)",
                    borderColor: "var(--border-hairline)",
                  }}
                >
                  <Link2 className="w-4 h-4 shrink-0" style={{ color: "var(--text-muted)" }} />
                  <input
                    type="url"
                    value={url}
                    onChange={(e) => setUrl(e.target.value)}
                    placeholder="目标地址或服务 URL（可选）"
                    className="w-full bg-transparent outline-none text-[13px] font-mono"
                  />
                </div>
              </motion.div>
            )}
          </AnimatePresence>

          {files.length > 0 && (
            <div className="flex flex-wrap gap-1.5 px-0.5">
              {files.map((file, idx) => {
                const isImage = file.type.startsWith("image/");
                return (
                  <span
                    key={`${file.name}-${file.size}-${idx}`}
                    className="inline-flex items-center gap-1.5 pl-2 pr-1 py-1 rounded-lg border text-[11.5px] max-w-[240px]"
                    style={{
                      background: "var(--bg-subtle)",
                      borderColor: "var(--border-hairline)",
                      color: "var(--text-primary)",
                    }}
                    title={`${file.name} (${formatFileSize(file.size)})`}
                  >
                    {isImage ? (
                      <ImageIcon className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--text-muted)" }} />
                    ) : (
                      <FileText className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--text-muted)" }} />
                    )}
                    <span className="truncate font-medium">{file.name}</span>
                    <span className="font-mono text-[10px] shrink-0" style={{ color: "var(--text-muted)" }}>
                      {formatFileSize(file.size)}
                    </span>
                    <button
                      type="button"
                      onClick={() => removeFile(idx)}
                      className="w-4 h-4 rounded flex items-center justify-center hover:bg-black/10 shrink-0"
                      aria-label={`移除 ${file.name}`}
                    >
                      <X className="w-3 h-3" />
                    </button>
                  </span>
                );
              })}
            </div>
          )}

          <textarea
            rows={3}
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            onPaste={(e) => {
              if (e.clipboardData?.files?.length) {
                appendFiles(e.clipboardData.files);
              }
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && modeReady) {
                e.preventDefault();
                void handleStart();
              }
            }}
            placeholder="输入任务目标、约束条件或直接提问…"
            className="w-full bg-transparent outline-none resize-none text-[14px] leading-relaxed px-1"
          />

          {errMsg && (
            <div className="text-[12px] px-1" style={{ color: "#dc2626" }}>
              {errMsg}
            </div>
          )}

          <div className="flex items-center justify-between gap-2 pt-1 flex-wrap">
            <div className="flex items-center gap-2 min-w-0">
              <ModelSelector />
              <button
                type="button"
                onClick={() => fileInputRef.current?.click()}
                className="h-8 px-2.5 rounded-lg border text-[12px] font-medium inline-flex items-center gap-1.5 transition-colors hover:opacity-85"
                style={{
                  background: "var(--bg-subtle)",
                  borderColor: "var(--border-hairline)",
                  color: "var(--text-primary)",
                }}
                title="上传附件（自动隔离到会话工作区）"
              >
                <Paperclip className="w-3.5 h-3.5" />
                <span>附件{files.length > 0 ? ` (${files.length})` : ""}</span>
              </button>
              {connected && (
                <span
                  className="inline-flex items-center gap-1 px-2 py-1 rounded-lg text-[11.5px] font-mono"
                  style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                >
                  <Wrench className="w-3 h-3" />
                  {toolCount} tools
                </span>
              )}
            </div>
            <motion.button
              type="button"
              whileTap={{ scale: 0.97 }}
              disabled={
                !connected ||
                !modeReady ||
                submitting ||
                (!prompt.trim() && !url.trim() && files.length === 0)
              }
              onClick={() => void handleStart()}
              className="h-9 px-4 rounded-xl text-[13px] font-medium flex items-center gap-1.5 transition-opacity hover:opacity-90 disabled:opacity-40"
              style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
            >
              <span>{submitting ? (files.length > 0 ? "上传并启动中…" : "启动中…") : "启动执行"}</span>
              <ArrowUp className="w-4 h-4" />
            </motion.button>
          </div>
        </div>

        {connected && slots.length > 0 && (
          <div className="flex flex-wrap items-center justify-center gap-2">
            {slots.map((slot, idx) => (
              <motion.span
                key={slot.capability}
                initial={{ opacity: 0, y: 6 }}
                animate={{ opacity: 1, y: 0 }}
                transition={{ delay: 0.04 * idx, duration: 0.22 }}
                className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-[11px] font-mono"
                style={{
                  borderColor: "var(--border-hairline)",
                  background: "var(--bg-surface)",
                  color: slot.mounted ? "var(--text-secondary)" : "var(--text-muted)",
                }}
              >
                <span
                  className="w-1.5 h-1.5 rounded-full"
                  style={{ background: slot.mounted ? "var(--status-run)" : "#dc2626" }}
                />
                <span>{slot.capability}</span>
                <span style={{ color: "var(--text-muted)" }}>· {slot.detail}</span>
              </motion.span>
            ))}
          </div>
        )}
      </motion.div>
    </section>
  );
}
