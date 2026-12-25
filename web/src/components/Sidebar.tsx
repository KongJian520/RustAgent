import { useState } from "react";
import { Dialog } from "@base-ui/react/dialog";
import { Tabs } from "@base-ui/react/tabs";
import { useNavigate, useRouterState } from "@tanstack/react-router";
import { AnimatePresence, motion } from "motion/react";
import {
  Flag,
  Moon,
  PanelLeftClose,
  Plus,
  SlidersHorizontal,
  Sun,
  Trash2,
  Workflow,
} from "lucide-react";
import { useWorkbenchStore } from "../store/workbenchStore";

interface SidebarProps {
  onOpenConnection: () => void;
}

export function Sidebar({ onOpenConnection }: SidebarProps) {
  const navigate = useNavigate();
  const pathname = useRouterState({ select: (s) => s.location.pathname });

  const {
    sessions,
    sidebarOpen,
    workspaceFilter,
    theme,
    connected,
    setSidebarOpen,
    setWorkspaceFilter,
    deleteSession,
    toggleTheme,
  } = useWorkbenchStore();

  const [pendingDelete, setPendingDelete] = useState<{ id: string; title: string } | null>(null);
  const [deleting, setDeleting] = useState(false);

  if (!sidebarOpen) return null;

  const filtered = sessions.filter((s) =>
    workspaceFilter === "all" ? true : s.mode === workspaceFilter,
  );
  const activeList = filtered.filter((s) => s.status === "running" || s.status === "paused");
  const doneList = filtered.filter((s) => s.status === "done" || s.status === "stopped" || s.status === "error");

  const openSessionRoute = (id: string, mode: "solve" | "chat") => {
    if (mode === "solve") {
      void navigate({ to: "/solve/$sessionId", params: { sessionId: id }, search: {} });
    } else {
      void navigate({ to: "/chat/$sessionId", params: { sessionId: id } });
    }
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
              const targetPath = s.mode === "solve" ? `/solve/${s.id}` : `/chat/${s.id}`;
              const active = pathname === targetPath;
              const pendingFlags = (s.candidateFlags ?? []).filter((f) => f.status === "pending").length;
              const dotColor =
                s.status === "running"
                  ? "var(--status-run)"
                  : s.status === "paused"
                    ? "var(--status-wait)"
                    : s.status === "error" || s.status === "stopped"
                      ? "#dc2626"
                      : "var(--text-muted)";
              return (
                <motion.div
                  key={s.id}
                  layout
                  initial={{ opacity: 0, x: -8 }}
                  animate={{ opacity: 1, x: 0 }}
                  exit={{ opacity: 0, x: -12, height: 0 }}
                  transition={{ duration: 0.16 }}
                  data-active={active}
                  className="bui-nav-item group flex items-start gap-1 pr-1.5"
                >
                  <button
                    type="button"
                    onClick={() => openSessionRoute(s.id, s.mode)}
                    className="flex-1 min-w-0 text-left px-2.5 py-2 flex items-start gap-2.5"
                  >
                    <span
                      className={`w-1.5 h-1.5 rounded-full mt-1.5 shrink-0 ${s.status === "running" ? "dot-pulse" : ""}`}
                      style={{ background: dotColor }}
                    />
                    <div className="min-w-0 flex-1">
                      <div className="text-[13px] truncate flex items-center gap-1.5" style={{ color: "var(--text-primary)" }}>
                        <span className="truncate">{s.title}</span>
                        {pendingFlags > 0 && (
                          <span
                            className="inline-flex items-center gap-0.5 px-1 py-0.2 rounded text-[9.5px] font-mono shrink-0"
                            style={{ background: "rgba(217, 119, 6, 0.16)", color: "#b45309" }}
                            title={`${pendingFlags} 个待核验 Flag`}
                          >
                            <Flag className="w-2.5 h-2.5" />
                            {pendingFlags}
                          </span>
                        )}
                      </div>
                      <div
                        className="text-[11px] mt-0.5 flex items-center gap-1.5"
                        style={{ color: "var(--text-muted)" }}
                      >
                        <span>{s.mode === "solve" ? "黑板作战" : "直接对话"}</span>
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

  return (
    <aside
      className="w-[256px] shrink-0 h-full flex flex-col border-r select-none"
      style={{ background: "var(--bg-sidebar)", borderColor: "var(--border-hairline)" }}
    >
      <div className="h-14 px-3.5 flex items-center justify-between shrink-0">
        <button
          type="button"
          onClick={() => void navigate({ to: "/" })}
          className="flex items-center gap-2.5 px-1.5 py-1 rounded-lg hover:bg-black/5 transition-colors"
        >
          <span
            className="w-6 h-6 rounded-md flex items-center justify-center text-xs font-semibold"
            style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
          >
            R
          </span>
          <span className="text-[14px] font-semibold tracking-tight">RustAgent</span>
        </button>
        <button
          type="button"
          onClick={() => setSidebarOpen(false)}
          className="bui-icon-btn w-8 h-8 flex items-center justify-center"
          aria-label="收起侧栏"
        >
          <PanelLeftClose className="w-4 h-4" />
        </button>
      </div>

      <div className="px-3 pb-2 space-y-1.5 shrink-0">
        <button
          type="button"
          onClick={() => void navigate({ to: "/" })}
          className="w-full h-9 px-3 rounded-lg border flex items-center justify-between text-[13px] font-medium transition-colors"
          style={{
            background: "var(--bg-surface)",
            borderColor: "var(--border-strong)",
            color: "var(--text-primary)",
          }}
        >
          <span className="flex items-center gap-2">
            <Plus className="w-4 h-4" />
            新建任务 / 对话
          </span>
          <span className="text-[11px] font-mono" style={{ color: "var(--text-muted)" }}>
            ⌘K
          </span>
        </button>

        <button
          type="button"
          onClick={() => void navigate({ to: "/presets" })}
          data-active={pathname === "/presets"}
          className="bui-nav-item w-full h-8 px-2.5 flex items-center justify-between text-[12.5px]"
          style={{ color: "var(--text-secondary)" }}
        >
          <span className="flex items-center gap-2">
            <Workflow className="w-3.5 h-3.5" />
            <span>预设与拓扑编排</span>
          </span>
          <span className="text-[10px] font-mono" style={{ color: "var(--text-muted)" }}>
            DAG
          </span>
        </button>
      </div>

      <div className="px-3 pb-2 shrink-0">
        <Tabs.Root
          value={workspaceFilter}
          onValueChange={(val) => setWorkspaceFilter(val as "all" | "solve" | "chat")}
        >
          <Tabs.List
            className="relative grid grid-cols-3 p-0.5 rounded-lg text-[12px] font-medium"
            style={{ background: "var(--bg-hover)" }}
          >
            {(
              [
                { id: "all" as const, label: "全部" },
                { id: "solve" as const, label: "黑板作战" },
                { id: "chat" as const, label: "直接对话" },
              ] as const
            ).map((tab) => {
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

      <div className="flex-1 overflow-y-auto thin-scroll px-2 py-1 space-y-4">
        {renderGroup("进行中", activeList)}
        {renderGroup("历史", doneList)}
        {!filtered.length && (
          <div className="px-3 py-8 text-center text-[12px]" style={{ color: "var(--text-muted)" }}>
            {connected ? "暂无会话，点击上方新建任务" : "等待连接后端"}
          </div>
        )}
      </div>

      <div
        className="p-3 border-t shrink-0 flex items-center justify-between gap-2"
        style={{ borderColor: "var(--border-hairline)" }}
      >
        <button
          type="button"
          onClick={onOpenConnection}
          className="bui-icon-btn flex items-center gap-2 px-2 py-1.5 text-[12px] min-w-0"
        >
          <span
            className="w-2 h-2 rounded-full shrink-0"
            style={{ background: connected ? "var(--status-run)" : "#dc2626" }}
          />
          <SlidersHorizontal className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--text-muted)" }} />
          <span className="truncate" style={{ color: "var(--text-secondary)" }}>
            {connected ? "运行期设置 · 已连接" : "运行期设置 · 未连接"}
          </span>
        </button>
        <button
          type="button"
          onClick={toggleTheme}
          className="bui-icon-btn w-8 h-8 flex items-center justify-center"
          aria-label="切换主题"
        >
          {theme === "light" ? <Moon className="w-4 h-4" /> : <Sun className="w-4 h-4" />}
        </button>
      </div>

      <Dialog.Root
        open={Boolean(pendingDelete)}
        onOpenChange={(open) => {
          if (!open) setPendingDelete(null);
        }}
      >
        <Dialog.Portal>
          <Dialog.Backdrop className="fixed inset-0 z-40 bg-black/35 backdrop-blur-[2px]" />
          <Dialog.Popup className="popover-surface fixed left-1/2 top-1/2 z-50 w-[90vw] max-w-[380px] -translate-x-1/2 -translate-y-1/2 rounded-2xl p-5 space-y-3.5">
            <Dialog.Title className="text-[15px] font-semibold">删除本地会话</Dialog.Title>
            <Dialog.Description className="text-[13px] leading-relaxed" style={{ color: "var(--text-secondary)" }}>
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
  );
}
