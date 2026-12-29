import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Field } from "@base-ui/react/field";
import { Input } from "@base-ui/react/input";
import { motion } from "motion/react";
import { Plus, RefreshCw } from "lucide-react";
import { useInitChatWidth } from "../../components/ChatWidthResizeHandles";
import { ChatHeader } from "./ChatHeader";
import { EMPTY_SESSION_USAGE } from "./chatReducer";
import { Composer } from "./Composer";
import { resolveContextUsageForModel } from "./ContextMeter";
import { MessageList } from "./MessageList";
import { findPreset } from "./presets";
import { useWorkspace } from "./WorkspaceContext";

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
    providers,
    presets,
    selectedProviderId,
    selectedModelId,
    selectedPresetId,
    loadState,
    sending,
    stopping,
    compacting,
    workspaceRootDraft,
    systemPromptOverrideDraft,
    setSettingsOpen,
    setWorkspaceRootDraft,
    setSystemPromptOverrideDraft,
    getDraft,
    setDraft,
    getPendingImages,
    attachImageFiles,
    removePendingImage,
    selectModel,
    selectPreset,
    loadSessionDetail,
    sendMessage,
    regenerateMessage,
    dismissStoppedRun,
    stopSession,
    compactSession,
  } = useWorkspace();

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
  const selectedPreset = findPreset(presets, selectedPresetId);
  const selectedPresetPrompt = selectedPreset?.system_prompt?.trim() ?? "";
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
  const activeStreams = sessionId
    ? Object.values(state.streams).filter(
        (stream) => stream.session_id === sessionId,
      )
    : [];
  const isRunning = activeRecord?.summary.turn_status === "running";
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
            className="chat-width-col mb-4 px-4 text-center"
          >
            <h1 className="editorial-title text-[34px] text-[var(--text-primary)]">
              {t("welcomeGreeting")}
            </h1>
          </motion.div>
          <motion.div
            initial={prefersReducedMotion() ? false : { opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{
              duration: 0.24,
              delay: 0.04,
              ease: [0.22, 1, 0.36, 1],
            }}
            className="chat-width-col mb-3 px-4"
          >
            <div
              className="space-y-2 rounded-xl border px-3.5 py-2.5"
              style={{
                borderColor: "var(--border-hairline)",
                background: "var(--bg-surface)",
              }}
            >
              <div
                className="text-[10.5px] font-medium uppercase tracking-wider"
                style={{ color: "var(--text-muted)" }}
              >
                {t("sessionSetupTitle")}
              </div>
              <Field.Root
                className="space-y-1 text-[11px] font-medium"
                style={{ color: "var(--text-muted)" }}
              >
                <Field.Label>{t("workspaceRootLabel")}</Field.Label>
                <Input
                  value={workspaceRootDraft}
                  onChange={(e) => setWorkspaceRootDraft(e.target.value)}
                  placeholder={t("workspaceRootPlaceholder")}
                  spellCheck={false}
                  autoComplete="off"
                  className="h-8 w-full rounded-lg border px-2.5 font-mono text-[12px] outline-none placeholder:text-[var(--text-muted)]"
                  style={{
                    borderColor: "var(--border-strong)",
                    background: "var(--bg-canvas)",
                    color: "var(--text-primary)",
                  }}
                />
                <Field.Description className="block text-[10.5px] font-normal leading-relaxed">
                  {t("workspaceRootHint")}
                </Field.Description>
              </Field.Root>
              <Field.Root
                className="space-y-1 text-[11px] font-medium"
                style={{ color: "var(--text-muted)" }}
              >
                <Field.Label>{t("systemPromptOverrideLabel")}</Field.Label>
                <textarea
                  rows={2}
                  value={systemPromptOverrideDraft}
                  onChange={(e) =>
                    setSystemPromptOverrideDraft(e.target.value)
                  }
                  placeholder={
                    selectedPresetPrompt ||
                    t("systemPromptOverridePlaceholder")
                  }
                  className="thin-scroll max-h-32 min-h-[52px] w-full resize-y rounded-lg border px-2.5 py-1.5 text-[12px] leading-relaxed outline-none placeholder:text-[var(--text-muted)]"
                  style={{
                    borderColor: "var(--border-strong)",
                    background: "var(--bg-canvas)",
                    color: "var(--text-primary)",
                  }}
                />
                <Field.Description className="block text-[10.5px] font-normal leading-relaxed">
                  {t("systemPromptOverrideHint")}
                </Field.Description>
              </Field.Root>
            </div>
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
          {activeRecord && (
            <ChatHeader
              session={activeRecord.summary}
              preset={findPreset(presets, activeRecord.summary.preset_id)}
            />
          )}
          <MessageList
            messages={activeRecord?.messages ?? []}
            streams={activeStreams}
            hasSession={true}
            loading={isLoadingDetail}
            sessionUsage={activeUsage.total}
            providerLabel={
              sessionProviderLabel ?? activeRecord?.summary.provider_id
            }
            modelLabel={activeRecord?.summary.model}
            regenerateDisabled={Boolean(
              isRunning ||
                sending ||
                compacting ||
                activeRecord?.summary.status === "archived",
            )}
            stoppedRun={
              sessionId ? (state.stoppedRuns[sessionId] ?? null) : null
            }
            onRegenerate={async (prompt) => {
              if (!sessionId) return;
              await regenerateMessage(sessionId, prompt);
            }}
            onDismissStoppedRun={() => {
              if (sessionId) dismissStoppedRun(sessionId);
            }}
          />
        </>
      )}

      {/* Single persistent Composer for silky GPU FLIP Welcome <-> Chat glide */}
      <div ref={composerWrapRef} className="w-full shrink-0">
        <Composer
          providers={providers}
          presets={presets}
          selectedProviderId={selectedProviderId}
          selectedModelId={selectedModelId}
          selectedPresetId={selectedPresetId}
          draft={getDraft(sessionId)}
          disabled={
            (!isWelcome && activeRecord?.summary.status === "archived") ||
            isLoadError
          }
          sending={sending}
          compacting={compacting}
          isRunning={!isWelcome && isRunning}
          stopping={stopping}
          showContextMeter={!isWelcome}
          showPresetSelector={isWelcome}
          contextUsedTokens={contextUsedTokens}
          contextWindow={contextWindow}
          lastCallUsage={matchedLastCall}
          sessionTotalUsage={activeUsage.total}
          pendingImages={getPendingImages(sessionId)}
          onDraftChange={(value) => setDraft(sessionId, value)}
          onAttachImages={(files) => attachImageFiles(sessionId, files)}
          onRemoveImage={(imageId) =>
            removePendingImage(sessionId, imageId)
          }
          onSelectModel={selectModel}
          onSelectPreset={selectPreset}
          onOpenSettings={() => setSettingsOpen(true)}
          onSend={(content, images) =>
            sendMessage(sessionId, content, images, onNavigateToSession)
          }
          onCompact={
            sessionId
              ? async () => {
                  await compactSession(sessionId);
                }
              : null
          }
          onStop={() => {
            if (sessionId) void stopSession(sessionId);
          }}
        />
      </div>

      {isWelcome && (
        <div className="min-h-[24px] flex-[1.15]" aria-hidden="true" />
      )}
    </section>
  );
}
