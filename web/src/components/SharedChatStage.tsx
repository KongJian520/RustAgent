import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Tabs } from "@base-ui/react/tabs";
import { useNavigate } from "@tanstack/react-router";
import { AnimatePresence, motion } from "motion/react";
import {
  ArrowUp,
  FileText,
  Image as ImageIcon,
  Link2,
  MessageSquare,
  Plus,
  Square,
  Wrench,
  X,
} from "lucide-react";
import { getActiveDomainPlugins, getDomainPluginByMode } from "../sdk/registry";
import { useWorkbenchStore } from "../store/workbenchStore";
import type { SessionMode } from "../types/protocol";
import { useInitChatWidth } from "./ChatWidthResizeHandles";
import { ContextMeter } from "./ContextMeter";
import { ModelSelector } from "./ModelSelector";
import { ThreadView } from "./ThreadView";

const SPRING_TAB = { type: "spring" as const, stiffness: 460, damping: 34 };
const WELCOME_DRAFT_KEY = "__welcome__";

interface DraftEntry {
  prompt: string;
  url: string;
  files: File[];
}

const EMPTY_DRAFT: DraftEntry = { prompt: "", url: "", files: [] };

function formatFileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

interface SharedChatStageProps {
  sessionId: string | null;
}

export function SharedChatStage({ sessionId }: SharedChatStageProps) {
  useInitChatWidth();
  const navigate = useNavigate();
  const {
    sessions,
    connected,
    runtimeConfig,
    selectSession,
    createSession,
    uploadSessionFiles,
    sendSteering,
    stopSession,
    interjectMode,
    setInterjectMode,
  } = useWorkbenchStore();

  const isWelcome = !sessionId;
  const draftKey = sessionId ?? WELCOME_DRAFT_KEY;

  // Sync active session in store when on /chat/$sessionId
  useEffect(() => {
    if (sessionId) {
      selectSession(sessionId);
    }
  }, [sessionId, selectSession]);

  const activeSession = sessionId ? sessions.find((s) => s.id === sessionId) : undefined;
  const isRunning = !isWelcome && activeSession?.status === "running";

  const activePlugins = getActiveDomainPlugins(runtimeConfig?.modes);
  const modeOptions = [
    ...activePlugins.map((p) => ({
      id: p.mode as SessionMode,
      label: p.welcomeTabLabel,
      Icon: p.Icon,
    })),
    { id: "chat" as SessionMode, label: "直接对话", Icon: MessageSquare },
  ];

  const [mode, setMode] = useState<SessionMode>(modeOptions[0]?.id ?? "chat");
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
    slots.length === 0 ? true : slots.some((s) => s.capability === requiredSlot && s.mounted);

  // Per-session isolated drafts & pending attachments
  const [draftsByKey, setDraftsByKey] = useState<Record<string, DraftEntry>>({});
  const currentDraft = draftsByKey[draftKey] ?? EMPTY_DRAFT;

  const updateDraft = (updater: (prev: DraftEntry) => DraftEntry) => {
    setDraftsByKey((prev) => ({
      ...prev,
      [draftKey]: updater(prev[draftKey] ?? EMPTY_DRAFT),
    }));
  };

  const clearDraft = (key: string) => {
    setDraftsByKey((prev) => {
      if (!prev[key]) return prev;
      const next = { ...prev };
      delete next[key];
      return next;
    });
  };

  const [dragOver, setDragOver] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [errMsg, setErrMsg] = useState<string | null>(null);

  const stageRef = useRef<HTMLDivElement | null>(null);
  const heroRef = useRef<HTMLDivElement | null>(null);
  const composerRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);

  // Per-session scroll restoration map
  const scrollTopBySessionRef = useRef<Record<string, number>>({});

  // Track last settled geometry for GPU FLIP & coordinate-locked hero exit
  const prevIsWelcomeRef = useRef<boolean>(isWelcome);
  const lastComposerTopRef = useRef<number | null>(null);
  const lastHeroOffsetTopRef = useRef<number | null>(null);

  const [exitingHero, setExitingHero] = useState<{
    offsetTop: number;
    lifted: boolean;
  } | null>(null);

  // Continuously keep settled composer & hero coordinates fresh (no layout thrash)
  useEffect(() => {
    const captureCoords = () => {
      if (composerRef.current) {
        lastComposerTopRef.current = composerRef.current.getBoundingClientRect().top;
      }
      if (isWelcome && heroRef.current && stageRef.current) {
        lastHeroOffsetTopRef.current =
          heroRef.current.getBoundingClientRect().top -
          stageRef.current.getBoundingClientRect().top;
      }
    };
    captureCoords();
    const ro = new ResizeObserver(captureCoords);
    if (stageRef.current) ro.observe(stageRef.current);
    return () => ro.disconnect();
  }, [isWelcome]);

  // GPU FLIP glide on Welcome <-> Chat transition (never on Session A -> Session B)
  // + Coordinate-locked Hero exit to prevent downward jump / ghosting
  useLayoutEffect(() => {
    const prevWelcome = prevIsWelcomeRef.current;
    prevIsWelcomeRef.current = isWelcome;

    if (prevWelcome === isWelcome) {
      // Same mode (e.g. Session A -> Session B): keep composer stationary
      if (composerRef.current) {
        lastComposerTopRef.current = composerRef.current.getBoundingClientRect().top;
      }
      return;
    }

    // 1. Coordinate-locked Hero exit when leaving Welcome -> Chat
    if (prevWelcome && !isWelcome && lastHeroOffsetTopRef.current !== null) {
      const startTop = lastHeroOffsetTopRef.current;
      setExitingHero({ offsetTop: startTop, lifted: false });
      const raf = requestAnimationFrame(() => {
        requestAnimationFrame(() => {
          setExitingHero((prev) => (prev ? { ...prev, lifted: true } : null));
        });
      });
      const timer = window.setTimeout(() => {
        setExitingHero(null);
      }, 170);
      // Cleanup if user jumps back immediately
      void raf;
      void timer;
    } else if (isWelcome) {
      setExitingHero(null);
    }

    // 2. GPU FLIP translate3d on the single persistent composer element
    const el = composerRef.current;
    const firstTop = lastComposerTopRef.current;
    if (el && firstTop !== null) {
      const lastTop = el.getBoundingClientRect().top;
      const dy = firstTop - lastTop;
      if (Math.abs(dy) > 1) {
        el.style.transition = "none";
        el.style.willChange = "transform";
        el.style.transform = `translate3d(0, ${dy}px, 0)`;
        void el.getBoundingClientRect();
        el.style.transition = "transform 320ms cubic-bezier(0.22, 1, 0.36, 1)";
        el.style.transform = "translate3d(0, 0, 0)";

        const cleanup = () => {
          el.style.transition = "";
          el.style.transform = "";
          el.style.willChange = "";
          lastComposerTopRef.current = el.getBoundingClientRect().top;
        };
        const onEnd = (ev: TransitionEvent) => {
          if (ev.propertyName === "transform") {
            el.removeEventListener("transitionend", onEnd);
            cleanup();
          }
        };
        el.addEventListener("transitionend", onEnd);
        const fallback = window.setTimeout(() => {
          el.removeEventListener("transitionend", onEnd);
          cleanup();
        }, 360);
        return () => {
          window.clearTimeout(fallback);
          el.removeEventListener("transitionend", onEnd);
        };
      }
      lastComposerTopRef.current = lastTop;
    }
  }, [isWelcome]);

  // Auto-resize textarea height gently up to 180px
  useLayoutEffect(() => {
    const ta = textareaRef.current;
    if (!ta) return;
    ta.style.height = "auto";
    const nextH = Math.min(Math.max(ta.scrollHeight, isWelcome ? 52 : 42), 180);
    ta.style.height = `${nextH}px`;
  }, [currentDraft.prompt, isWelcome, draftKey]);

  // Save & restore per-session scrollTop
  useEffect(() => {
    if (!sessionId) return;
    const vp = viewportRef.current;
    if (!vp) return;

    const saved = scrollTopBySessionRef.current[sessionId];
    requestAnimationFrame(() => {
      if (!viewportRef.current) return;
      if (typeof saved === "number") {
        viewportRef.current.scrollTop = saved;
      } else {
        viewportRef.current.scrollTop = viewportRef.current.scrollHeight;
      }
    });

    const onScroll = () => {
      scrollTopBySessionRef.current[sessionId] = vp.scrollTop;
    };
    vp.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      scrollTopBySessionRef.current[sessionId] = vp.scrollTop;
      vp.removeEventListener("scroll", onScroll);
    };
  }, [sessionId]);

  const appendFiles = (incoming: FileList | File[]) => {
    const list = Array.from(incoming);
    if (!list.length) return;
    updateDraft((prev) => {
      const nextFiles = [...prev.files];
      for (const f of list) {
        if (
          !nextFiles.some(
            (x) => x.name === f.name && x.size === f.size && x.lastModified === f.lastModified,
          )
        ) {
          nextFiles.push(f);
        }
      }
      return { ...prev, files: nextFiles };
    });
  };

  const removeFile = (index: number) => {
    updateDraft((prev) => ({
      ...prev,
      files: prev.files.filter((_, i) => i !== index),
    }));
  };

  const handleSubmit = async () => {
    if (!connected || submitting) return;
    const { prompt, url, files } = currentDraft;
    if (!prompt.trim() && !url.trim() && files.length === 0) return;

    // Capture exact geometry right before navigation/submit
    if (composerRef.current) {
      lastComposerTopRef.current = composerRef.current.getBoundingClientRect().top;
    }
    if (isWelcome && heroRef.current && stageRef.current) {
      lastHeroOffsetTopRef.current =
        heroRef.current.getBoundingClientRect().top -
        stageRef.current.getBoundingClientRect().top;
    }

    setErrMsg(null);

    if (isWelcome) {
      if (!modeReady) return;
      setSubmitting(true);
      const res = await createSession(mode, url, prompt, files);
      setSubmitting(false);
      if (res.ok && res.session) {
        clearDraft(WELCOME_DRAFT_KEY);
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
      return;
    }

    // Active chat session send
    if (!sessionId) return;
    setSubmitting(true);
    let uploaded: Awaited<ReturnType<typeof uploadSessionFiles>>["files"] = [];
    if (files.length > 0) {
      const up = await uploadSessionFiles(sessionId, files);
      if (!up.ok) {
        setSubmitting(false);
        setErrMsg(up.error ?? "附件上传失败");
        return;
      }
      uploaded = up.files;
    }
    clearDraft(sessionId);
    await sendSteering(prompt, "hint", uploaded);
    setSubmitting(false);
    // Scroll to bottom on new user message
    requestAnimationFrame(() => {
      if (viewportRef.current) {
        viewportRef.current.scrollTop = viewportRef.current.scrollHeight;
      }
    });
  };

  const toolCount = runtimeConfig?.loadedTools.length ?? 0;
  const blockedByWait = isRunning && interjectMode === "wait";
  const canSend =
    connected &&
    !submitting &&
    !blockedByWait &&
    (isWelcome ? modeReady : true) &&
    Boolean(
      currentDraft.prompt.trim() ||
        (isWelcome && currentDraft.url.trim()) ||
        currentDraft.files.length > 0,
    );

  const placeholder = isWelcome
    ? mode === "chat"
      ? "输入消息或粘贴图片开始对话…"
      : "输入任务目标、约束条件… (⌘↵ 启动)"
    : isRunning
      ? interjectMode === "wait"
        ? "回复生成中：等待当前回复完成（点击下方切换为「直接插嘴」）…"
        : "回复生成中：可直接插嘴输入补充内容，或点击右侧停止…"
      : activeSession?.status === "error"
        ? "上次回复出错：输入内容重试，或切换模型后再发…"
        : activeSession?.status === "stopped"
          ? "已停止生成：输入消息继续对话…"
          : "继续提问，Enter 发送，Shift+Enter 换行…";

  return (
    <section
      ref={stageRef}
      className="flex-1 min-h-0 flex flex-col relative overflow-hidden"
    >
      {/* Coordinate-locked exiting Hero overlay (zero downward jump, zero ghosting) */}
      {exitingHero && (
        <div
          aria-hidden="true"
          className="absolute left-0 right-0 px-4 pointer-events-none z-10 flex justify-center"
          style={{
            top: exitingHero.offsetTop,
            transform: exitingHero.lifted
              ? "translate3d(0, -14px, 0)"
              : "translate3d(0, 0, 0)",
            opacity: exitingHero.lifted ? 0 : 1,
            transition:
              "transform 140ms cubic-bezier(0.22, 1, 0.36, 1), opacity 140ms ease",
          }}
        >
          <div className="chat-width-col text-center">
            <h2 className="editorial-title text-[28px] sm:text-[34px] leading-tight">
              今晚想先处理什么？
            </h2>
          </div>
        </div>
      )}

      {/* Top Stage: Optical-center spacer + Hero on Welcome, OR ThreadView stream on Chat */}
      {isWelcome ? (
        <div className="flex-1 min-h-0 flex flex-col items-center justify-end px-6 pb-6">
          <div ref={heroRef} className="chat-width-col text-center space-y-3">
            <h2 className="editorial-title text-[28px] sm:text-[34px] leading-tight">
              今晚想先处理什么？
            </h2>

            {connected && !modeReady && (
              <div
                className="inline-block px-3.5 py-2 rounded-xl text-[12px] border text-left"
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
            )}
          </div>
        </div>
      ) : activeSession ? (
        <div key={sessionId} className="flex-1 min-h-0 flex flex-col thread-fade-in">
          <ThreadView hideComposer viewportRef={viewportRef} />
        </div>
      ) : (
        <div className="flex-1 flex flex-col items-center justify-center p-6 text-center space-y-3">
          <div className="text-[15px] font-medium" style={{ color: "var(--text-primary)" }}>
            {connected ? `未找到会话 (${sessionId})` : "正在连接后端并加载会话…"}
          </div>
          <p className="text-[12.5px] max-w-md" style={{ color: "var(--text-muted)" }}>
            该会话可能已被删除或尚未同步。你可以返回工作台首页新建对话。
          </p>
          <button
            type="button"
            onClick={() => void navigate({ to: "/" })}
            className="h-8 px-3.5 rounded-lg text-[12.5px] font-medium flex items-center gap-1.5"
            style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
          >
            <Plus className="w-3.5 h-3.5" />
            返回工作台首页
          </button>
        </div>
      )}

      {/* Persistent Variant 1 Pill-Free Shared Composer (GPU FLIP between center & bottom) */}
      {(isWelcome || activeSession) && (
        <div
          className={`w-full px-6 shrink-0 ${isWelcome ? "pb-2" : "pb-4 pt-1.5"}`}
        >
          <div
            ref={composerRef}
            className="v1-composer chat-width-col px-3.5 pt-3 pb-2.5 space-y-2"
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

            {/* Multi-mode selector (hidden in pure Core mode when modeOptions.length <= 1) */}
            {isWelcome && modeOptions.length > 1 && (
              <div className="flex items-center justify-between gap-2 pb-0.5">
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
                          className="relative z-10 px-2.5 py-1 rounded-md flex items-center gap-1.5 transition-colors outline-none"
                          style={{
                            color: selected ? "var(--text-primary)" : "var(--text-muted)",
                          }}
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
                {selectedPlugin && (
                  <span className="text-[11px] font-mono" style={{ color: "var(--text-muted)" }}>
                    ⌘↵ 启动
                  </span>
                )}
              </div>
            )}

            {/* Domain optional target URL input */}
            <AnimatePresence initial={false}>
              {isWelcome && selectedPlugin?.showUrlInput && (
                <motion.div
                  key="domain-url-bar"
                  initial={{ opacity: 0, height: 0 }}
                  animate={{ opacity: 1, height: "auto" }}
                  exit={{ opacity: 0, height: 0 }}
                  transition={{ duration: 0.16 }}
                  className="overflow-hidden"
                >
                  <div
                    className="flex items-center gap-2 px-3 h-9 rounded-xl border"
                    style={{
                      background: "var(--bg-canvas)",
                      borderColor: "var(--border-hairline)",
                    }}
                  >
                    <Link2 className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--text-muted)" }} />
                    <input
                      type="url"
                      value={currentDraft.url}
                      onChange={(e) =>
                        updateDraft((prev) => ({ ...prev, url: e.target.value }))
                      }
                      placeholder="目标地址或服务 URL（可选）"
                      className="w-full bg-transparent outline-none text-[12.5px] font-mono"
                    />
                  </div>
                </motion.div>
              )}
            </AnimatePresence>

            {/* Pending attachments strip */}
            {currentDraft.files.length > 0 && (
              <div className="flex flex-wrap gap-1.5 px-0.5">
                {currentDraft.files.map((file, idx) => {
                  const isImage = file.type.startsWith("image/");
                  return (
                    <span
                      key={`${file.name}-${file.size}-${idx}`}
                      className="inline-flex items-center gap-1.5 pl-2 pr-1 py-1 rounded-lg border text-[11.5px] max-w-[220px]"
                      style={{
                        background: "var(--bg-subtle)",
                        borderColor: "var(--border-hairline)",
                        color: "var(--text-primary)",
                      }}
                      title={`${file.name} (${formatFileSize(file.size)})`}
                    >
                      {isImage ? (
                        <ImageIcon
                          className="w-3.5 h-3.5 shrink-0"
                          style={{ color: "var(--text-muted)" }}
                        />
                      ) : (
                        <FileText
                          className="w-3.5 h-3.5 shrink-0"
                          style={{ color: "var(--text-muted)" }}
                        />
                      )}
                      <span className="truncate font-medium">{file.name}</span>
                      <span
                        className="font-mono text-[10px] shrink-0"
                        style={{ color: "var(--text-muted)" }}
                      >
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

            {/* Textarea */}
            <textarea
              ref={textareaRef}
              rows={isWelcome ? 2 : 1}
              value={currentDraft.prompt}
              onChange={(e) =>
                updateDraft((prev) => ({ ...prev, prompt: e.target.value }))
              }
              onPaste={(e) => {
                if (e.clipboardData?.files?.length) {
                  appendFiles(e.clipboardData.files);
                }
              }}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing) return;
                if (e.key === "Enter") {
                  const isChatSubmit = !isWelcome || mode === "chat";
                  if (isChatSubmit) {
                    if (!e.shiftKey) {
                      e.preventDefault();
                      if (canSend) void handleSubmit();
                    }
                  } else if (e.metaKey || e.ctrlKey) {
                    e.preventDefault();
                    if (canSend) void handleSubmit();
                  }
                }
              }}
              placeholder={placeholder}
              className="w-full bg-transparent outline-none resize-none text-[14.5px] leading-relaxed px-1.5"
            />

            {errMsg && (
              <div className="text-[12px] px-1.5" style={{ color: "#dc2626" }}>
                {errMsg}
              </div>
            )}

            {/* Variant 1 Pill-Free Bottom Toolbar */}
            <div className="flex items-center justify-between gap-2 pt-0.5">
              {/* Left: Pure ghost icon buttons (+ attachments, Wrench toolCount, ContextMeter) */}
              <div className="flex items-center gap-1 min-w-0">
                <button
                  type="button"
                  onClick={() => fileInputRef.current?.click()}
                  className="ghost-icon-btn h-8 px-2 inline-flex items-center gap-1 text-[12px]"
                  title="上传附件（支持拖拽或粘贴）"
                  aria-label="上传附件"
                >
                  <Plus className="w-[17px] h-[17px]" />
                  {currentDraft.files.length > 0 && (
                    <span className="font-mono text-[11px]">{currentDraft.files.length}</span>
                  )}
                </button>

                {connected && (
                  <span
                    className="inline-flex items-center gap-1 px-2 h-8 text-[11.5px] font-mono select-none"
                    style={{ color: "var(--text-muted)" }}
                    title={`当前已挂载 ${toolCount} 个工具`}
                  >
                    <Wrench className="w-3.5 h-3.5" />
                    <span>{toolCount}</span>
                  </span>
                )}

                {!isWelcome && activeSession && (
                  <ContextMeter session={activeSession} side="top" />
                )}

                {!isWelcome && (
                  <button
                    type="button"
                    onClick={() =>
                      setInterjectMode(interjectMode === "immediate" ? "wait" : "immediate")
                    }
                    className="ghost-icon-btn h-7 px-2 rounded-md text-[11px] font-medium"
                    style={{ color: "var(--text-muted)" }}
                    title={
                      interjectMode === "immediate"
                        ? "当前：运行中可直接插嘴发送（点击切换为等待完成）"
                        : "当前：等待回复完成后才能发送（点击切换为直接插嘴）"
                    }
                  >
                    {interjectMode === "immediate" ? "直接插嘴" : "等待完成"}
                  </button>
                )}
              </div>

              {/* Right: Borderless ghost ModelSelector + Circular Send/Stop button */}
              <div className="flex items-center gap-1.5 shrink-0">
                <ModelSelector compact variant="ghost" align="end" />

                {isRunning && (
                  <button
                    type="button"
                    onClick={() => void stopSession()}
                    title="停止当前回复"
                    aria-label="停止回复"
                    className="w-8 h-8 rounded-full flex items-center justify-center transition-transform active:scale-95"
                    style={{ background: "#dc2626", color: "#ffffff" }}
                  >
                    <Square className="w-3 h-3 fill-current" />
                  </button>
                )}
                {(!isRunning || interjectMode === "immediate") && (
                  <button
                    type="button"
                    disabled={!canSend}
                    onClick={() => void handleSubmit()}
                    title={
                      isRunning
                        ? "运行中直接插嘴发送 (Enter)"
                        : isWelcome && mode !== "chat"
                          ? "启动执行 (⌘↵)"
                          : "发送 (Enter)"
                    }
                    aria-label="发送"
                    className="w-8 h-8 rounded-full flex items-center justify-center transition-all active:scale-95 disabled:opacity-35"
                    style={{
                      background: "var(--accent-solid)",
                      color: "var(--accent-solid-text)",
                    }}
                  >
                    <ArrowUp className="w-4 h-4" />
                  </button>
                )}
              </div>
            </div>
          </div>
        </div>
      )}

      {/* Optical-center bottom spacer on Welcome (roughly 1.15x top flex gives pleasant optical center) */}
      {isWelcome && <div className="flex-[1.15] min-h-[24px]" aria-hidden="true" />}
    </section>
  );
}
