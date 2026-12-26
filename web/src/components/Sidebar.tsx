import { useState, type CSSProperties } from "react";
import { Dialog } from "@base-ui/react/dialog";
import { Popover } from "@base-ui/react/popover";
import { Tabs } from "@base-ui/react/tabs";
import { useNavigate, useRouterState } from "@tanstack/react-router";
import { AnimatePresence, motion } from "motion/react";
import {
  History,
  Moon,
  PanelLeftClose,
  Plus,
  SlidersHorizontal,
  Sun,
  Trash2,
  Workflow,
} from "lucide-react";
import { getActiveDomainPlugins, getDomainPluginByMode } from "../sdk/registry";
import { useWorkbenchStore } from "../store/workbenchStore";
import { PluginErrorBoundary } from "./PluginErrorBoundary";

export type ViewportTier = "desktop" | "split" | "mobile";

interface SidebarProps {
  tier: ViewportTier;
  onOpenConnection: () => void;
}

function getStatusDot(status: string): { color: string; label: string; pulse: boolean } {
  switch (status) {
    case "running":
      return { color: "var(--status-run)", label: "运行中", pulse: true };
    case "paused":
      return { color: "var(--status-wait)", label: "已暂停", pulse: false };
    case "error":
      return { color: "#dc2626", label: "执行异常", pulse: false };
    case "stopped":
      return { color: "var(--status-wait)", label: "已终止", pulse: false };
    default:
      return { color: "var(--text-muted)", label: "已完成", pulse: false };
  }
}

export function Sidebar({ tier, onOpenConnection }: SidebarProps) {
  const navigate = useNavigate();
  const pathname = useRouterState({ select: (s) => s.location.pathname });

  const {
    sessions,
    sidebarOpen,
    workspaceFilter,
    theme,
    connected,
    runtimeConfig,
    setSidebarOpen,
    setWorkspaceFilter,
    deleteSession,
    toggleTheme,
  } = useWorkbenchStore();

  const [pendingDelete, setPendingDelete] = useState<{ id: string; title: string } | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);

  const activePlugins = getActiveDomainPlugins(runtimeConfig?.modes);
  const hasDomainModes = activePlugins.length > 0;
  const filterTabs = [
    { id: "all", label: "全部" },
    { id: "chat", label: "直接对话" },
    ...activePlugins.map((p) => ({ id: p.mode, label: p.modeLabel })),
  ];

  const filtered = sessions.filter((s) =>
    workspaceFilter === "all" ? true : s.mode === workspaceFilter,
  );
  const activeList = filtered.filter((s) => s.status === "running" || s.status === "paused");
  const doneList = filtered.filter(
    (s) => s.status === "done" || s.status === "stopped" || s.status === "error",
  );

  const isMobile = tier === "mobile";
  const isSplit = tier === "split";
  const isCollapsedRail = !isMobile && !sidebarOpen;
  const showScrim = (isSplit || isMobile) && sidebarOpen;

  const closeOverlayIfNeeded = () => {
    if (isSplit || isMobile) {
      setSidebarOpen(false);
    }
  };

  const openSessionRoute = (id: string, mode: string) => {
    const plugin = getDomainPluginByMode(mode);
    if (plugin) {
      void navigate({ to: `${plugin.routePrefix}/${id}` as never });
    } else {
      void navigate({ to: "/chat/$sessionId", params: { sessionId: id } });
    }
    setHistoryOpen(false);
    closeOverlayIfNeeded();
  };

  const handleNewChat = () => {
    void navigate({ to: "/" });
    closeOverlayIfNeeded();
  };

  const handleOpenPresets = () => {
    void navigate({ to: "/presets" });
    closeOverlayIfNeeded();
  };

  const handleOpenSettings = () => {
    onOpenConnection();
    closeOverlayIfNeeded();
  };

  const confirmDelete = async () => {
    if (!pendingDelete) return;
    setDeleting(true);
    const deletedId = pendingDelete.id;
    const res = await deleteSession(deletedId);
    setDeleting(false);
    setPendingDelete(null);
    if (res.ok && pathname.includes(deletedId)) {
      if (res.nextSession) {
        openSessionRoute(res.nextSession.id, res.nextSession.mode);
      } else {
        void navigate({ to: "/" });
      }
    }
  };

  const renderGroup = (label: string, list: typeof filtered) => {
    if (!list.length) return null;
    return (
      <div>
        <div className="px-2.5 pb-1 text-[11px] font-medium" style={{ color: "var(--text-muted)" }}>
          {label}
        </div>
        <div className="space-y-0.5">
          <AnimatePresence initial={false}>
            {list.map((s) => {
              const plugin = getDomainPluginByMode(s.mode);
              const targetPath = plugin ? `${plugin.routePrefix}/${s.id}` : `/chat/${s.id}`;
              const active = pathname === targetPath;
              const SidebarBadge = plugin?.SidebarBadge;
              const dot = getStatusDot(s.status);
              return (
                <motion.div
                  key={s.id}
                  layout
                  initial={{ opacity: 0, x: -6 }}
                  animate={{ opacity: 1, x: 0 }}
                  exit={{ opacity: 0, x: -10, height: 0 }}
                  transition={{ duration: 0.14 }}
                  data-active={active}
                  className="bui-nav-item group flex items-start gap-1 pr-1"
                >
                  <button
                    type="button"
                    onClick={() => openSessionRoute(s.id, s.mode)}
                    className="flex-1 min-w-0 text-left px-2.5 py-2 flex items-start gap-2.5"
                  >
                    <span
                      title={dot.label}
                      className={`w-1.5 h-1.5 rounded-full mt-1.5 shrink-0 ${dot.pulse ? "dot-pulse" : ""}`}
                      style={{ background: dot.color }}
                    />
                    <div className="min-w-0 flex-1">
                      <div
                        className="text-[13px] truncate flex items-center gap-1.5"
                        style={{ color: "var(--text-primary)" }}
                      >
                        <span className="truncate">{s.title}</span>
                        {plugin && SidebarBadge && (
                          <PluginErrorBoundary
                            pluginId={plugin.id}
                            pluginLabel={plugin.modeLabel}
                            variant="slot"
                          >
                            <SidebarBadge session={s} />
                          </PluginErrorBoundary>
                        )}
                      </div>
                      <div
                        className="text-[11px] mt-0.5 flex items-center gap-1.5"
                        style={{ color: "var(--text-muted)" }}
                      >
                        <span>{plugin?.modeLabel ?? "直接对话"}</span>
                        <span>·</span>
                        <span>{s.updatedAt}</span>
                      </div>
                    </div>
                  </button>
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      setPendingDelete({ id: s.id, title: s.title });
                    }}
                    aria-label={`删除会话 ${s.title}`}
                    className="bui-icon-btn w-6 h-6 mt-1.5 shrink-0 flex items-center justify-center opacity-0 group-hover:opacity-100 focus:opacity-100 transition-opacity"
                    style={{ color: "var(--text-muted)" }}
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                  </button>
                </motion.div>
              );
            })}
          </AnimatePresence>
        </div>
      </div>
    );
  };

  // Layout styles per responsive tier:
  // - desktop: inline rail smoothly animates width 252px <-> 60px
  // - split: 60px flow spacer stays constant; aside floats as 252px drawer on expand
  // - mobile: 0px flow spacer; aside slides over via GPU translate3d
  const asideStyle: CSSProperties = isMobile
    ? {
        position: "fixed",
        left: 0,
        top: 0,
        bottom: 0,
        width: 272,
        zIndex: 40,
        background: "var(--bg-rail)",
        boxShadow: sidebarOpen ? "var(--shadow-drawer)" : "none",
        transform: sidebarOpen ? "translate3d(0, 0, 0)" : "translate3d(-100%, 0, 0)",
        transition: "transform 220ms cubic-bezier(0.22, 1, 0.36, 1)",
        willChange: "transform",
      }
    : isSplit
      ? {
          position: "fixed",
          left: 0,
          top: 0,
          bottom: 0,
          width: sidebarOpen ? 252 : 60,
          zIndex: 40,
          background: "var(--bg-rail)",
          boxShadow: sidebarOpen ? "var(--shadow-drawer)" : "none",
          transition: "width 220ms cubic-bezier(0.22, 1, 0.36, 1)",
        }
      : {
          position: "relative",
          width: sidebarOpen ? 252 : 60,
          flexShrink: 0,
          background: "var(--bg-rail)",
          transition: "width 220ms cubic-bezier(0.22, 1, 0.36, 1)",
        };

  return (
    <>
      {isSplit && <div className="w-[60px] shrink-0 h-full" aria-hidden="true" />}

      {(isSplit || isMobile) && (
        <div
          className="sidebar-scrim"
          data-open={showScrim}
          onClick={() => setSidebarOpen(false)}
          aria-hidden="true"
        />
      )}

      <aside
        style={asideStyle}
        className="h-full flex flex-col select-none overflow-visible"
      >
        {/* Top spine row: Fixed-coordinate toggle button + Brand */}
        <div className="h-14 px-3 flex items-center gap-2 shrink-0">
          <div className="rail-tip-anchor shrink-0">
            <button
              type="button"
              onClick={() => setSidebarOpen(!sidebarOpen)}
              className="bui-icon-btn w-9 h-9 flex items-center justify-center shrink-0"
              aria-label={sidebarOpen ? "收起侧栏" : "展开侧栏"}
            >
              <PanelLeftClose
                className="w-[17px] h-[17px] transition-transform duration-200"
                style={{ transform: sidebarOpen ? "scaleX(1)" : "scaleX(-1)" }}
              />
            </button>
            {isCollapsedRail && <span className="rail-tip">展开侧栏 · ⌘B</span>}
          </div>

          {!isCollapsedRail && (
            <button
              type="button"
              onClick={handleNewChat}
              className="flex items-center gap-2 px-1.5 py-1 rounded-lg hover:bg-[var(--bg-hover)] transition-colors min-w-0"
            >
              <span
                className="w-5 h-5 rounded-[6px] flex items-center justify-center text-[11px] font-semibold shrink-0"
                style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
              >
                R
              </span>
              <span className="text-[14px] font-semibold tracking-tight truncate">
                RustAgent
              </span>
            </button>
          )}
        </div>

        {/* Primary spine actions */}
        <div className="px-3 pb-2 space-y-1 shrink-0">
          {/* New Chat */}
          <div className="rail-tip-anchor">
            <button
              type="button"
              onClick={handleNewChat}
              data-active={pathname === "/"}
              className="bui-nav-item w-full h-9 flex items-center text-[13px] font-medium"
              style={{ color: "var(--text-primary)" }}
            >
              <span className="w-9 h-9 flex items-center justify-center shrink-0">
                <Plus className="w-4 h-4" />
              </span>
              {!isCollapsedRail && (
                <span className="flex-1 flex items-center justify-between pr-2.5 min-w-0">
                  <span className="truncate">{hasDomainModes ? "新建任务 / 对话" : "新建对话"}</span>
                  <span className="text-[11px] font-mono" style={{ color: "var(--text-muted)" }}>
                    ⌘K
                  </span>
                </span>
              )}
            </button>
            {isCollapsedRail && (
              <span className="rail-tip">{hasDomainModes ? "新建任务 · ⌘K" : "新建对话 · ⌘K"}</span>
            )}
          </div>

          {/* Cyber-only DAG Topology Editor */}
          {hasDomainModes && (
            <div className="rail-tip-anchor">
              <button
                type="button"
                onClick={handleOpenPresets}
                data-active={pathname === "/presets"}
                className="bui-nav-item w-full h-9 flex items-center text-[12.5px]"
                style={{ color: "var(--text-secondary)" }}
              >
                <span className="w-9 h-9 flex items-center justify-center shrink-0">
                  <Workflow className="w-4 h-4" />
                </span>
                {!isCollapsedRail && (
                  <span className="flex-1 flex items-center justify-between pr-2.5 min-w-0">
                    <span className="truncate">预设与拓扑编排</span>
                    <span className="text-[10px] font-mono" style={{ color: "var(--text-muted)" }}>
                      DAG
                    </span>
                  </span>
                )}
              </button>
              {isCollapsedRail && <span className="rail-tip">预设与拓扑编排 DAG</span>}
            </div>
          )}

          {/* Extension extra pages (e.g. Benchmark Monitor) */}
          {activePlugins.flatMap((plugin) =>
            (plugin.extraPages ?? []).map((page) => {
              const PageIcon = page.Icon;
              return (
                <div key={`${plugin.id}:${page.path}`} className="rail-tip-anchor">
                  <button
                    type="button"
                    onClick={() => {
                      void navigate({ to: page.path as never });
                      closeOverlayIfNeeded();
                    }}
                    data-active={pathname === page.path}
                    className="bui-nav-item w-full h-9 flex items-center text-[12.5px]"
                    style={{ color: "var(--text-secondary)" }}
                  >
                    <span className="w-9 h-9 flex items-center justify-center shrink-0">
                      <PageIcon className="w-4 h-4" />
                    </span>
                    {!isCollapsedRail && (
                      <span className="flex-1 flex items-center justify-between pr-2.5 min-w-0">
                        <span className="truncate">{page.label}</span>
                        {page.badge && (
                          <span
                            className="text-[10px] font-mono"
                            style={{ color: "var(--status-run)" }}
                          >
                            {page.badge}
                          </span>
                        )}
                      </span>
                    )}
                  </button>
                  {isCollapsedRail && <span className="rail-tip">{page.label}</span>}
                </div>
              );
            }),
          )}

          {/* Collapsed-only History Popover */}
          {isCollapsedRail && (
            <Popover.Root open={historyOpen} onOpenChange={setHistoryOpen}>
              <div className="rail-tip-anchor">
                <Popover.Trigger
                  className="bui-nav-item w-9 h-9 flex items-center justify-center"
                  style={{ color: "var(--text-secondary)" }}
                  aria-label="最近会话"
                >
                  <History className="w-4 h-4" />
                </Popover.Trigger>
                {!historyOpen && <span className="rail-tip">最近会话</span>}
              </div>
              <Popover.Portal>
                <Popover.Positioner side="right" align="start" sideOffset={10} className="z-50">
                  <Popover.Popup className="outline-none">
                    <div className="popover-surface w-[264px] max-h-[380px] rounded-xl p-2 flex flex-col">
                      <div
                        className="px-2 py-1.5 text-[11px] font-medium border-b mb-1 flex items-center justify-between"
                        style={{ color: "var(--text-muted)", borderColor: "var(--border-hairline)" }}
                      >
                        <span>最近会话</span>
                        <span className="font-mono">{sessions.length}</span>
                      </div>
                      <div className="overflow-y-auto thin-scroll space-y-0.5">
                        {sessions.slice(0, 12).map((s) => {
                          const plugin = getDomainPluginByMode(s.mode);
                          const targetPath = plugin
                            ? `${plugin.routePrefix}/${s.id}`
                            : `/chat/${s.id}`;
                          const active = pathname === targetPath;
                          const dot = getStatusDot(s.status);
                          return (
                            <button
                              key={s.id}
                              type="button"
                              onClick={() => openSessionRoute(s.id, s.mode)}
                              data-active={active}
                              className="bui-nav-item w-full text-left px-2.5 py-2 flex items-start gap-2.5"
                            >
                              <span
                                title={dot.label}
                                className={`w-1.5 h-1.5 rounded-full mt-1.5 shrink-0 ${dot.pulse ? "dot-pulse" : ""}`}
                                style={{ background: dot.color }}
                              />
                              <div className="min-w-0 flex-1">
                                <div
                                  className="text-[12.5px] truncate"
                                  style={{ color: "var(--text-primary)" }}
                                >
                                  {s.title}
                                </div>
                                <div
                                  className="text-[10.5px] mt-0.5"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  {plugin?.modeLabel ?? "直接对话"} · {s.updatedAt}
                                </div>
                              </div>
                            </button>
                          );
                        })}
                        {sessions.length === 0 && (
                          <div
                            className="py-6 text-center text-[12px]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            {connected ? "暂无历史会话" : "等待连接后端"}
                          </div>
                        )}
                      </div>
                    </div>
                  </Popover.Popup>
                </Popover.Positioner>
              </Popover.Portal>
            </Popover.Root>
          )}
        </div>

        {/* Expanded filter tabs */}
        {!isCollapsedRail && filterTabs.length > 2 && (
          <div className="px-3 pb-2 shrink-0">
            <Tabs.Root
              value={workspaceFilter}
              onValueChange={(val) => setWorkspaceFilter(String(val))}
            >
              <Tabs.List
                className="relative grid p-0.5 rounded-lg text-[12px] font-medium"
                style={{
                  background: "var(--bg-hover)",
                  gridTemplateColumns: `repeat(${filterTabs.length}, minmax(0, 1fr))`,
                }}
              >
                {filterTabs.map((tab) => {
                  const selected = workspaceFilter === tab.id;
                  return (
                    <Tabs.Tab
                      key={tab.id}
                      value={tab.id}
                      className="relative z-10 py-1 rounded-md transition-colors outline-none"
                      style={{ color: selected ? "var(--text-primary)" : "var(--text-muted)" }}
                    >
                      {selected && (
                        <motion.span
                          layoutId="sidebar-filter-pill"
                          transition={{ type: "spring", stiffness: 460, damping: 34 }}
                          className="absolute inset-0 rounded-md -z-10 shadow-sm"
                          style={{ background: "var(--bg-surface)" }}
                        />
                      )}
                      {tab.label}
                    </Tabs.Tab>
                  );
                })}
              </Tabs.List>
            </Tabs.Root>
          </div>
        )}

        {/* Expanded session list / collapsed spacer */}
        <div className="flex-1 overflow-y-auto thin-scroll px-2.5 py-1 space-y-4">
          {!isCollapsedRail && (
            <>
              {renderGroup("进行中", activeList)}
              {renderGroup("历史", doneList)}
              {!filtered.length && (
                <div
                  className="px-3 py-8 text-center text-[12px]"
                  style={{ color: "var(--text-muted)" }}
                >
                  {connected ? "暂无会话，点击上方新建" : "等待连接后端"}
                </div>
              )}
            </>
          )}
        </div>

        {/* Bottom spine actions: Settings + Theme */}
        <div
          className="px-3 py-2.5 border-t shrink-0 space-y-1"
          style={{ borderColor: "var(--border-hairline)" }}
        >
          <div className="rail-tip-anchor">
            <button
              type="button"
              onClick={handleOpenSettings}
              className="bui-nav-item w-full h-9 flex items-center text-[12.5px]"
              style={{ color: "var(--text-secondary)" }}
            >
              <span className="w-9 h-9 flex items-center justify-center shrink-0 relative">
                <SlidersHorizontal className="w-4 h-4" />
                <span
                  className="w-2 h-2 rounded-full absolute top-1.5 right-1.5 ring-2"
                  style={{
                    background: connected ? "var(--status-run)" : "#dc2626",
                    ["--tw-ring-color" as string]: "var(--bg-rail)",
                  }}
                />
              </span>
              {!isCollapsedRail && (
                <span className="truncate pr-2">
                  {connected ? "运行期设置 · 已连接" : "运行期设置 · 未连接"}
                </span>
              )}
            </button>
            {isCollapsedRail && (
              <span className="rail-tip">
                {connected ? "运行期设置 · 已连接" : "运行期设置 · 未连接"}
              </span>
            )}
          </div>

          <div className="rail-tip-anchor">
            <button
              type="button"
              onClick={toggleTheme}
              className="bui-nav-item w-full h-9 flex items-center text-[12.5px]"
              style={{ color: "var(--text-secondary)" }}
              aria-label="切换主题"
            >
              <span className="w-9 h-9 flex items-center justify-center shrink-0">
                {theme === "light" ? <Moon className="w-4 h-4" /> : <Sun className="w-4 h-4" />}
              </span>
              {!isCollapsedRail && (
                <span className="truncate pr-2">
                  {theme === "light" ? "深色模式" : "浅色模式"}
                </span>
              )}
            </button>
            {isCollapsedRail && (
              <span className="rail-tip">{theme === "light" ? "深色模式" : "浅色模式"}</span>
            )}
          </div>
        </div>

        <Dialog.Root
          open={Boolean(pendingDelete)}
          onOpenChange={(open) => {
            if (!open) setPendingDelete(null);
          }}
        >
          <Dialog.Portal>
            <Dialog.Backdrop className="bui-dialog-backdrop z-50" />
            <Dialog.Popup className="bui-dialog-popup popover-surface z-50 w-[90vw] max-w-[380px] rounded-2xl p-5 space-y-3.5 outline-none">
              <Dialog.Title className="text-[15px] font-semibold">删除本地会话</Dialog.Title>
              <Dialog.Description
                className="text-[13px] leading-relaxed"
                style={{ color: "var(--text-secondary)" }}
              >
                确定删除「{pendingDelete?.title}」？该操作会中止正在执行的任务，并永久删除本地{" "}
                <code className="font-mono text-[12px]">session.json</code> 与{" "}
                <code className="font-mono text-[12px]">board.json</code>。
              </Dialog.Description>
              <div className="flex justify-end gap-2 pt-1">
                <Dialog.Close
                  className="h-8 px-3.5 rounded-lg border text-[12.5px]"
                  style={{ borderColor: "var(--border-strong)" }}
                >
                  取消
                </Dialog.Close>
                <button
                  type="button"
                  disabled={deleting}
                  onClick={() => void confirmDelete()}
                  className="h-8 px-3.5 rounded-lg text-[12.5px] font-medium text-white bg-red-600 hover:bg-red-700 disabled:opacity-50"
                >
                  {deleting ? "删除中…" : "确认删除"}
                </button>
              </div>
            </Dialog.Popup>
          </Dialog.Portal>
        </Dialog.Root>
      </aside>
    </>
  );
}
