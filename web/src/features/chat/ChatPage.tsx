import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { motion } from "motion/react";
import { Plus, RefreshCw } from "lucide-react";
import { listSkills } from "../../api/skills";
import type {
  ApprovalDecision,
  Message,
  PendingApproval,
  SkillInfo,
  TokenUsage,
} from "../../api/types";
import { useInitChatWidth } from "../../components/ChatWidthResizeHandles";
import { SectionErrorBoundary } from "../../components/ui/SectionErrorBoundary";
import { ApprovalBanner } from "./ApprovalBanner";
import { ChatHeader } from "./ChatHeader";

const BranchRoadmapDialog = lazy(() =>
  import("./BranchRoadmapDialog").then((m) => ({
    default: m.BranchRoadmapDialog,
  })),
);
import { EMPTY_SESSION_USAGE, type StreamState } from "./chatReducer";
import { Composer } from "./Composer";
import { resolveContextUsageForModel } from "./ContextMeter";
import { MessageList } from "./MessageList";
import { MessageQueueBar } from "./MessageQueueBar";
import { TodoBar } from "./TodoBar";
import {
  useActiveChat,
  useComposerDraft,
  useWorkspaceActions,
  useWorkspaceConfig,
} from "./WorkspaceContext";

const EMPTY_MESSAGES: Message[] = [];
const EMPTY_STREAMS: StreamState[] = [];

interface ChatComposerProps {
  sessionId: string | null;
  isWelcome: boolean;
  disabled: boolean;
  sending: boolean;
  compacting: boolean;
  isRunning: boolean;
  stopping: boolean;
  contextUsedTokens: number | null;
  contextWindow: number | null;
  lastCallUsage: TokenUsage | null;
  sessionTotalUsage: TokenUsage;
  onNavigateToSession: (sessionId: string) => void;
  onToggleTodos?: (() => void) | null;
}

/**
 * Isolates high-frequency draft/image subscriptions so typing in the composer
 * never triggers re-renders in ChatPage, ChatHeader, or MessageList.
 */
function ChatComposer({
  sessionId,
  isWelcome,
  disabled,
  sending,
  compacting,
  isRunning,
  stopping,
  contextUsedTokens,
  contextWindow,
  lastCallUsage,
  sessionTotalUsage,
  onNavigateToSession,
  onToggleTodos,
}: ChatComposerProps) {
  const {
    providers,
    presets,
    selectedProviderId,
    selectedModelId,
    selectedPresetId,
    reasoningEffort,
  } = useWorkspaceConfig();
  const {
    workspaceRootDraft,
    systemPromptOverrideDraft,
    getDraft,
    getPendingFiles,
  } = useComposerDraft();
  const {
    setSettingsOpen,
    setWorkspaceRootDraft,
    setSystemPromptOverrideDraft,
    setDraft,
    attachFiles,
    removePendingFile,
    retryPendingFile,
    selectModel,
    selectPreset,
    setReasoningEffort,
    sendMessage,
    stopSession,
    compactSession,
  } = useWorkspaceActions();

  const [skills, setSkills] = useState<SkillInfo[]>([]);

  useEffect(() => {
    const controller = new AbortController();
    void listSkills(sessionId, controller.signal)
      .then((res) => setSkills(res.skills))
      .catch(() => {
        // Non-critical autocomplete metadata; ignore transient load errors.
      });
    return () => controller.abort();
  }, [sessionId]);

  const handleDraftChange = useCallback(
    (value: string) => setDraft(sessionId, value),
    [sessionId, setDraft],
  );
  const handleAttachFiles = useCallback(
    (files: File[]) => attachFiles(sessionId, files),
    [sessionId, attachFiles],
  );
  const handleRemoveFile = useCallback(
    (attachmentId: string) => removePendingFile(sessionId, attachmentId),
    [sessionId, removePendingFile],
  );
  const handleRetryFile = useCallback(
    (attachmentId: string) => retryPendingFile(sessionId, attachmentId),
    [sessionId, retryPendingFile],
  );
  const handleOpenSettings = useCallback(
    () => setSettingsOpen(true),
    [setSettingsOpen],
  );
  const handleSend = useCallback(
    (content: string, files: Parameters<typeof sendMessage>[2]) =>
      sendMessage(sessionId, content, files, onNavigateToSession),
    [sessionId, sendMessage, onNavigateToSession],
  );
  const handleCompact = useMemo(
    () =>
      sessionId
        ? async () => {
            await compactSession(sessionId);
          }
        : null,
    [sessionId, compactSession],
  );
  const handleStop = useCallback(() => {
    if (sessionId) void stopSession(sessionId);
  }, [sessionId, stopSession]);

  return (
    <Composer
      providers={providers}
      presets={presets}
      skills={skills}
      selectedProviderId={selectedProviderId}
      selectedModelId={selectedModelId}
      selectedPresetId={selectedPresetId}
      reasoningEffort={reasoningEffort}
      workspaceRoot={workspaceRootDraft}
      systemPromptOverride={systemPromptOverrideDraft}
      draft={getDraft(sessionId)}
      disabled={disabled}
      sending={sending}
      compacting={compacting}
      isRunning={isRunning}
      stopping={stopping}
      showContextMeter={!isWelcome}
      showPresetSelector={isWelcome}
      contextUsedTokens={contextUsedTokens}
      contextWindow={contextWindow}
      lastCallUsage={lastCallUsage}
      sessionTotalUsage={sessionTotalUsage}
      pendingFiles={getPendingFiles(sessionId)}
      onDraftChange={handleDraftChange}
      onAttachFiles={handleAttachFiles}
      onRemoveFile={handleRemoveFile}
      onRetryFile={sessionId ? handleRetryFile : undefined}
      onSelectModel={selectModel}
      onSelectPreset={selectPreset}
      onReasoningEffortChange={setReasoningEffort}
      onWorkspaceRootChange={setWorkspaceRootDraft}
      onSystemPromptOverrideChange={setSystemPromptOverrideDraft}
      onOpenSettings={handleOpenSettings}
      onSend={handleSend}
      onCompact={handleCompact}
      onToggleTodos={onToggleTodos}
      onStop={handleStop}
    />
  );
}

interface ChatPageProps {
  sessionId: string | null;
  onNavigateToSession: (sessionId: string) => void;
  onNavigateHome: () => void;
}

function prefersReducedMotion(): boolean {
  return (
    typeof window !== "undefined" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

export function ChatPage({
  sessionId,
  onNavigateToSession,
  onNavigateHome,
}: ChatPageProps) {
  const { t } = useTranslation();
  const {
    state,
    loadState,
    sending,
    stopping,
    compacting,
    pendingApprovals,
    queuedMessages,
  } = useActiveChat();
  const { providers, selectedProviderId, selectedModelId } =
    useWorkspaceConfig();
  const {
    loadSessionDetail,
    regenerateMessage,
    editMessage,
    selectBranch,
    forkBranch,
    pruneBranch,
    dismissStoppedRun,
    withdrawQueued,
    clearTodos,
    resolveApproval,
    onToast,
  } = useWorkspaceActions();

  useInitChatWidth();

  const isWelcome = sessionId === null;

  // V1 GPU FLIP transition refs (Welcome <-> Chat)
  const stageRef = useRef<HTMLElement | null>(null);
  const heroRef = useRef<HTMLDivElement | null>(null);
  const composerWrapRef = useRef<HTMLDivElement | null>(null);
  const prevIsWelcomeRef = useRef<boolean>(isWelcome);
  const lastComposerTopRef = useRef<number | null>(null);
  const lastHeroOffsetTopRef = useRef<number | null>(null);
  const [exitingHero, setExitingHero] = useState<{
    offsetTop: number;
    lifted: boolean;
  } | null>(null);
  const [roadmapOpen, setRoadmapOpen] = useState(false);
  const [roadmapMounted, setRoadmapMounted] = useState(false);
  const [todosExpanded, setTodosExpanded] = useState(false);

  useEffect(() => {
    void sessionId;
    setTodosExpanded(false);
  }, [sessionId]);

  useEffect(() => {
    if (roadmapOpen) {
      setRoadmapMounted(true);
    }
  }, [roadmapOpen]);

  useEffect(() => {
    const captureCoords = () => {
      if (composerWrapRef.current) {
        lastComposerTopRef.current =
          composerWrapRef.current.getBoundingClientRect().top;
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

  useLayoutEffect(() => {
    const prevWelcome = prevIsWelcomeRef.current;
    prevIsWelcomeRef.current = isWelcome;

    if (prevWelcome === isWelcome || prefersReducedMotion()) {
      if (composerWrapRef.current) {
        lastComposerTopRef.current =
          composerWrapRef.current.getBoundingClientRect().top;
      }
      return;
    }

    let heroTimer: number | undefined;
    if (prevWelcome && !isWelcome && lastHeroOffsetTopRef.current !== null) {
      const startTop = lastHeroOffsetTopRef.current;
      setExitingHero({ offsetTop: startTop, lifted: false });
      requestAnimationFrame(() => {
        requestAnimationFrame(() => {
          setExitingHero((prev) => (prev ? { ...prev, lifted: true } : null));
        });
      });
      heroTimer = window.setTimeout(() => {
        setExitingHero(null);
      }, 180);
    } else if (isWelcome) {
      setExitingHero(null);
    }

    const el = composerWrapRef.current;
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
          if (heroTimer !== undefined) window.clearTimeout(heroTimer);
          window.clearTimeout(fallback);
          el.removeEventListener("transitionend", onEnd);
        };
      }
      lastComposerTopRef.current = lastTop;
    }

    return () => {
      if (heroTimer !== undefined) window.clearTimeout(heroTimer);
    };
  }, [isWelcome]);

  const activeRecord = sessionId ? (state.sessions[sessionId] ?? null) : null;
  const activeUsage = activeRecord?.usage ?? EMPTY_SESSION_USAGE;
  const sessionProviderLabel = providers.find(
    (provider) => provider.id === activeRecord?.summary.provider_id,
  )?.name;
  const selectedModelMeta = providers
    .find((p) => p.id === selectedProviderId)
    ?.models.find((m) => m.id === selectedModelId);
  const matchedLastCall = resolveContextUsageForModel(
    activeUsage.last_context,
    selectedProviderId,
    selectedModelId,
  );
  const contextWindow = selectedModelMeta?.context_window ?? null;
  const contextUsedTokens = matchedLastCall?.total_tokens ?? null;
  const activeStreams = useMemo(() => {
    if (!sessionId) return EMPTY_STREAMS;
    const filtered = Object.values(state.streams).filter(
      (stream) => stream.session_id === sessionId,
    );
    return filtered.length > 0 ? filtered : EMPTY_STREAMS;
  }, [sessionId, state.streams]);

  const handleRegenerate = useCallback(
    async (turnId?: string) => {
      if (!sessionId) return;
      await regenerateMessage(sessionId, turnId);
    },
    [sessionId, regenerateMessage],
  );
  const handleEditMessage = useCallback(
    async (turnId: string, content: string) => {
      if (!sessionId) return;
      await editMessage(sessionId, turnId, content);
    },
    [sessionId, editMessage],
  );
  const handleSelectBranch = useCallback(
    async (turnId: string) => {
      if (!sessionId) return;
      await selectBranch(sessionId, turnId);
    },
    [sessionId, selectBranch],
  );
  const handleForkBranch = useCallback(
    async (parentTurnId: string) => {
      if (!sessionId) return;
      await forkBranch(sessionId, parentTurnId);
      onToast("info", t("roadmapForkedToast"));
    },
    [sessionId, forkBranch, onToast, t],
  );
  const handlePruneBranch = useCallback(
    async (turnId: string) => {
      if (!sessionId) return;
      await pruneBranch(sessionId, turnId);
    },
    [sessionId, pruneBranch],
  );

  const handleDismissStoppedRun = useCallback(() => {
    if (sessionId) dismissStoppedRun(sessionId);
  }, [sessionId, dismissStoppedRun]);

  const handleWithdrawQueued = useCallback(
    (turnId: string) => {
      if (sessionId) void withdrawQueued(sessionId, turnId);
    },
    [sessionId, withdrawQueued],
  );

  const handleClearTodos = useCallback(async () => {
    if (!sessionId) return;
    await clearTodos(sessionId);
    setTodosExpanded(false);
  }, [sessionId, clearTodos]);

  const activeTodoCount = activeRecord?.todos?.items.length ?? 0;
  const handleToggleTodos = useCallback(() => {
    if (activeTodoCount === 0) {
      onToast("info", t("todoBarEmptyToast"));
      return;
    }
    setTodosExpanded((prev) => !prev);
  }, [activeTodoCount, onToast, t]);

  const handleResolveApproval = useCallback(
    async (approvalId: string, decision: ApprovalDecision) => {
      if (!sessionId) return;
      await resolveApproval(sessionId, approvalId, decision);
    },
    [sessionId, resolveApproval],
  );
  const { pendingApprovalsByCallId, unmatchedApprovals } = useMemo(() => {
    const byCallId = new Map<string, PendingApproval>();
    if (pendingApprovals.length === 0) {
      return {
        pendingApprovalsByCallId: byCallId,
        unmatchedApprovals: pendingApprovals,
      };
    }
    const visibleCallIds = new Set<string>();
    const messages = activeRecord?.messages ?? EMPTY_MESSAGES;
    for (const message of messages) {
      for (const part of message.parts) {
        if (part.type === "tool_call") {
          visibleCallIds.add(part.call_id);
        }
      }
    }
    for (const stream of activeStreams) {
      for (const toolCall of stream.tool_calls ?? []) {
        visibleCallIds.add(toolCall.call_id);
      }
    }
    const unmatched: PendingApproval[] = [];
    for (const approval of pendingApprovals) {
      byCallId.set(approval.call_id, approval);
      if (!visibleCallIds.has(approval.call_id)) {
        unmatched.push(approval);
      }
    }
    return {
      pendingApprovalsByCallId: byCallId,
      unmatchedApprovals: unmatched,
    };
  }, [activeRecord?.messages, activeStreams, pendingApprovals]);

  const isRunning = activeRecord?.summary.turn_status === "running";
  const turnRunning = isRunning || activeStreams.length > 0;
  const isNotFound =
    !isWelcome &&
    ((loadState.status === "not_found" && loadState.sessionId === sessionId) ||
      (loadState.status === "ready" &&
        loadState.sessionId === sessionId &&
        activeRecord === null));
  const isLoadError =
    !isWelcome &&
    loadState.status === "error" &&
    loadState.sessionId === sessionId &&
    !activeRecord;
  const isLoadingDetail =
    !isWelcome &&
    loadState.status === "loading" &&
    loadState.sessionId === sessionId &&
    !activeRecord;

  if (isNotFound && sessionId) {
    return (
      <section className="flex flex-1 flex-col items-center justify-center space-y-3 p-6 text-center">
        <div
          className="text-[15px] font-medium"
          style={{ color: "var(--text-primary)" }}
        >
          {t("sessionNotFoundTitle", { id: sessionId })}
        </div>
        <p
          className="max-w-md text-[12.5px]"
          style={{ color: "var(--text-muted)" }}
        >
          {t("sessionNotFoundDesc")}
        </p>
        <Button
          type="button"
          onClick={onNavigateHome}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg px-3.5 text-[12.5px] font-medium"
          style={{
            background: "var(--accent-solid)",
            color: "var(--accent-solid-text)",
          }}
        >
          <Plus className="h-3.5 w-3.5" />
          <span>{t("backToHome")}</span>
        </Button>
      </section>
    );
  }

  return (
    <section
      ref={stageRef}
      className="relative flex min-h-0 flex-1 flex-col overflow-hidden"
    >
      {/* Coordinate-locked exiting welcome hero */}
      {exitingHero && (
        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-x-0 z-10 text-center"
          style={{
            top: exitingHero.offsetTop,
            opacity: exitingHero.lifted ? 0 : 1,
            transform: exitingHero.lifted
              ? "translate3d(0, -14px, 0)"
              : "translate3d(0, 0, 0)",
            transition:
              "opacity 160ms ease, transform 160ms cubic-bezier(0.22, 1, 0.36, 1)",
          }}
        >
          <h1 className="editorial-title chat-width-col text-[34px] text-[var(--text-primary)]">
            {t("welcomeGreeting")}
          </h1>
        </div>
      )}

      {isWelcome ? (
        <>
          <div className="min-h-[24px] flex-1" aria-hidden="true" />
          <motion.div
            ref={heroRef}
            initial={prefersReducedMotion() ? false : { opacity: 0, y: 10 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.24, ease: [0.22, 1, 0.36, 1] }}
            className="chat-width-col mb-5 px-4 text-center"
          >
            <h1 className="editorial-title text-[34px] text-[var(--text-primary)]">
              {t("welcomeGreeting")}
            </h1>
          </motion.div>
        </>
      ) : isLoadError && sessionId ? (
        <div className="flex flex-1 flex-col items-center justify-center space-y-3 p-6 text-center">
          <div
            className="text-[14px] font-medium"
            style={{ color: "var(--text-primary)" }}
          >
            {t("loadSessionFailed")}
          </div>
          <p
            className="max-w-md text-[12px]"
            style={{ color: "var(--text-muted)" }}
          >
            {loadState.message}
          </p>
          <Button
            type="button"
            onClick={() => void loadSessionDetail(sessionId)}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg border px-3.5 text-[12.5px] font-medium transition-colors hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-strong)" }}
          >
            <RefreshCw className="h-3.5 w-3.5" />
            <span>{t("retry")}</span>
          </Button>
        </div>
      ) : (
        <>
          {activeRecord ? (
            <SectionErrorBoundary resetKeys={[sessionId]} className="mx-4 mt-2">
              <ChatHeader
                session={activeRecord.summary}
                nodeCount={activeRecord.tree_nodes?.length ?? 0}
                branchCount={
                  activeRecord.branches && activeRecord.branches.length > 0
                    ? activeRecord.branches.reduce(
                        (acc, b) => acc + Math.max(0, b.sibling_turn_ids.length - 1),
                        1,
                      )
                    : 1
                }
                onOpenRoadmap={() => {
                  setRoadmapOpen(true);
                  if (sessionId) {
                    void loadSessionDetail(sessionId);
                  }
                }}
              />
            </SectionErrorBoundary>
          ) : (
            <header
              className="flex h-12 shrink-0 items-center border-b px-5"
              style={{ borderColor: "var(--border-hairline)" }}
            >
              <div
                aria-hidden="true"
                className="skeleton-delayed h-3.5 w-36 animate-pulse rounded-md bg-[var(--bg-hover)] motion-reduce:animate-none"
              />
            </header>
          )}
          <SectionErrorBoundary resetKeys={[sessionId]} className="m-4">
            <MessageList
              sessionId={sessionId}
              messages={activeRecord?.messages ?? EMPTY_MESSAGES}
              streams={activeStreams}
              hasSession={true}
              loading={isLoadingDetail}
              turnRunning={turnRunning}
              activeTurnId={activeRecord?.active_turn_id ?? null}
              providerLabel={
                sessionProviderLabel ?? activeRecord?.summary.provider_id
              }
              modelLabel={activeRecord?.summary.model}
              regenerateDisabled={Boolean(
                turnRunning ||
                  sending ||
                  compacting ||
                  activeRecord?.summary.status === "archived",
              )}
              stoppedRun={
                sessionId ? (state.stoppedRuns[sessionId] ?? null) : null
              }
              branches={activeRecord?.branches}
              pendingApprovalsByCallId={pendingApprovalsByCallId}
              onResolveApproval={handleResolveApproval}
              onEditMessage={handleEditMessage}
              onSelectBranch={handleSelectBranch}
              onRegenerate={handleRegenerate}
              onDismissStoppedRun={handleDismissStoppedRun}
            />
          </SectionErrorBoundary>
        </>
      )}

      {/* Single persistent Composer for silky GPU FLIP Welcome <-> Chat glide */}
      <div ref={composerWrapRef} className="relative w-full shrink-0">
        {!isWelcome && (
          <div className="pointer-events-none absolute inset-x-0 bottom-full z-20 px-5 pb-2">
            <div className="pointer-events-auto">
              <TodoBar
                todos={activeRecord?.todos}
                expanded={todosExpanded}
                onToggleExpanded={() => setTodosExpanded((prev) => !prev)}
                onClear={handleClearTodos}
              />
              <MessageQueueBar
                items={queuedMessages}
                onWithdraw={handleWithdrawQueued}
              />
              <ApprovalBanner
                approvals={unmatchedApprovals}
                onResolve={handleResolveApproval}
              />
            </div>
          </div>
        )}
        <SectionErrorBoundary resetKeys={[sessionId]} className="mx-5 mb-4">
          <ChatComposer
            sessionId={sessionId}
            isWelcome={isWelcome}
            disabled={
              (!isWelcome && activeRecord?.summary.status === "archived") ||
              isLoadError
            }
            sending={sending}
            compacting={compacting}
            isRunning={!isWelcome && isRunning}
            stopping={stopping}
            contextUsedTokens={contextUsedTokens}
            contextWindow={contextWindow}
            lastCallUsage={matchedLastCall}
            sessionTotalUsage={activeUsage.total}
            onNavigateToSession={onNavigateToSession}
            onToggleTodos={!isWelcome ? handleToggleTodos : null}
          />
        </SectionErrorBoundary>
      </div>

      {isWelcome && (
        <div className="min-h-[24px] flex-[1.15]" aria-hidden="true" />
      )}
      {!isWelcome && activeRecord && roadmapMounted && (
        <Suspense fallback={null}>
          <BranchRoadmapDialog
            open={roadmapOpen}
            onOpenChange={setRoadmapOpen}
            nodes={activeRecord.tree_nodes ?? []}
            disabled={Boolean(
              turnRunning ||
                sending ||
                compacting ||
                activeRecord.summary.status === "archived",
            )}
            onSelectBranch={handleSelectBranch}
            onForkBranch={handleForkBranch}
            onPruneBranch={handlePruneBranch}
          />
        </Suspense>
      )}
    </section>
  );
}
