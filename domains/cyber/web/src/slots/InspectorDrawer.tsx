import { useState } from "react";
import { Tabs } from "@base-ui/react/tabs";
import { motion } from "motion/react";
import { CheckCircle2, Circle, Loader, X } from "lucide-react";
import { useWorkbenchStore } from "@ai-harness/workbench-core";
import { clearLaneWait } from "../api";

export function InspectorDrawer() {
  const { sessions, activeSessionId, inspectorOpen, setInspectorOpen } = useWorkbenchStore();
  const [tab, setTab] = useState("board");

  if (!inspectorOpen) return null;
  const sess = sessions.find((s) => s.id === activeSessionId) ?? sessions[0];
  if (!sess) return null;

  return (
    <motion.aside
      initial={{ opacity: 0, x: 18 }}
      animate={{ opacity: 1, x: 0 }}
      transition={{ type: "spring", stiffness: 420, damping: 34 }}
      className="w-[348px] shrink-0 h-full border-l flex flex-col"
      style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)" }}
    >
      <Tabs.Root value={tab} onValueChange={(v) => setTab(String(v))} className="flex flex-col h-full">
        <div
          className="h-14 px-3.5 border-b flex items-center justify-between gap-2 shrink-0"
          style={{ borderColor: "var(--border-hairline)" }}
        >
          <Tabs.List
            className="relative inline-flex p-0.5 rounded-lg text-[12px] font-medium"
            style={{ background: "var(--bg-subtle)" }}
          >
            {(
              [
                { id: "board", label: "黑板" },
                { id: "plan", label: "计划" },
                { id: "jobs", label: "任务" },
                { id: "audit", label: "审计" },
              ] as const
            ).map((item) => {
              const selected = tab === item.id;
              return (
                <Tabs.Tab
                  key={item.id}
                  value={item.id}
                  className="relative z-10 px-2.5 py-1 rounded-md transition-colors outline-none"
                  style={{ color: selected ? "var(--text-primary)" : "var(--text-muted)" }}
                >
                  {selected && (
                    <motion.span
                      layoutId="inspector-tab-pill"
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
          <button
            type="button"
            onClick={() => setInspectorOpen(false)}
            className="bui-icon-btn w-7 h-7 flex items-center justify-center"
            aria-label="关闭黑板面板"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto thin-scroll p-4 text-[13px]">
          <Tabs.Panel value="board" className="space-y-5 outline-none">
            <div className="space-y-2.5">
              <div className="flex items-center justify-between">
                <span className="text-[11.5px] font-medium" style={{ color: "var(--text-muted)" }}>
                  已确认事实 (Facts)
                </span>
                <span className="text-[11px] font-mono" style={{ color: "var(--text-muted)" }}>
                  {sess.board.facts.length}
                </span>
              </div>
              <div
                className="divide-y rounded-xl border"
                style={{ borderColor: "var(--border-hairline)" }}
              >
                {sess.board.facts.map((f, idx) => (
                  <div
                    key={`${f.key}-${idx}`}
                    className="px-3 py-2.5 flex items-start justify-between gap-3"
                    style={{ borderColor: "var(--border-hairline)" }}
                  >
                    <div className="min-w-0">
                      <div
                        className="font-mono text-[11.5px] truncate"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {f.key}
                      </div>
                      <div className="text-[12.5px] font-medium mt-0.5 break-words">{f.val}</div>
                    </div>
                    <span
                      className="text-[10.5px] font-mono shrink-0 px-1.5 py-0.5 rounded"
                      style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
                    >
                      {f.source}
                    </span>
                  </div>
                ))}
              </div>
            </div>

            <div className="space-y-2.5">
              <div className="text-[11.5px] font-medium" style={{ color: "var(--text-muted)" }}>
                执行轨道 (Lanes)
              </div>
              <div className="space-y-2">
                {sess.board.lanes.map((l) => {
                  const isWait = l.status === "waiting";
                  return (
                    <div
                      key={l.id}
                      className="p-3 rounded-xl border space-y-2"
                      style={{
                        borderColor: "var(--border-hairline)",
                        background: "var(--bg-canvas)",
                      }}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="flex items-center gap-2 text-[12.5px] font-medium">
                          <span
                            className="w-1.5 h-1.5 rounded-full"
                            style={{
                              background: isWait ? "var(--status-wait)" : "var(--status-run)",
                            }}
                          />
                          {l.name}
                        </span>
                        <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                          {isWait ? "等待任务" : "已就绪"}
                        </span>
                      </div>
                      {l.waitingOn && (
                        <div
                          className="flex items-center justify-between gap-2 pt-1.5 border-t"
                          style={{ borderColor: "var(--border-hairline)" }}
                        >
                          <span
                            className="font-mono text-[11px] truncate"
                            style={{ color: "var(--text-muted)" }}
                          >
                            wait: {l.waitingOn}
                          </span>
                          <button
                            type="button"
                            onClick={() => void clearLaneWait(l.id)}
                            className="text-[11px] font-medium px-2 py-0.5 rounded-md border hover:opacity-80"
                            style={{ borderColor: "var(--border-strong)" }}
                          >
                            解除等待
                          </button>
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            </div>

            {sess.board.intents.length > 0 && (
              <div className="space-y-2">
                <div className="text-[11.5px] font-medium" style={{ color: "var(--text-muted)" }}>
                  下一步意图 (Intents)
                </div>
                <ul className="space-y-1.5 text-[12.5px]" style={{ color: "var(--text-secondary)" }}>
                  {sess.board.intents.map((i, idx) => (
                    <li key={idx} className="flex items-start gap-2">
                      <span style={{ color: "var(--text-muted)" }}>·</span>
                      <span>{i}</span>
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </Tabs.Panel>

          <Tabs.Panel value="plan" className="space-y-4 outline-none">
            <div className="space-y-2.5">
              <div className="flex items-center justify-between text-[12px]">
                <span style={{ color: "var(--text-muted)" }}>GoalTracker 进度</span>
                <span className="font-mono font-medium">{sess.progress}%</span>
              </div>
              <div
                className="w-full h-1.5 rounded-full overflow-hidden"
                style={{ background: "var(--bg-subtle)" }}
              >
                <div
                  className="h-full rounded-full transition-all duration-300"
                  style={{ width: `${sess.progress}%`, background: "var(--accent-solid)" }}
                />
              </div>
            </div>
            <div className="space-y-2">
              {sess.plan.map((p, idx) => (
                <div
                  key={idx}
                  className="flex items-start gap-2.5 p-2.5 rounded-xl border"
                  style={{
                    borderColor: "var(--border-hairline)",
                    background: "var(--bg-canvas)",
                  }}
                >
                  {p.status === "done" ? (
                    <CheckCircle2
                      className="w-4 h-4 shrink-0 mt-0.5"
                      style={{ color: "var(--status-run)" }}
                    />
                  ) : p.status === "in_progress" ? (
                    <Loader
                      className="w-4 h-4 shrink-0 mt-0.5"
                      style={{ color: "var(--accent-warm)" }}
                    />
                  ) : (
                    <Circle
                      className="w-4 h-4 shrink-0 mt-0.5"
                      style={{ color: "var(--text-muted)" }}
                    />
                  )}
                  <span
                    className="text-[12.5px] leading-snug"
                    style={{
                      color: p.status === "pending" ? "var(--text-muted)" : "var(--text-primary)",
                    }}
                  >
                    {p.title}
                  </span>
                </div>
              ))}
            </div>
          </Tabs.Panel>

          <Tabs.Panel value="jobs" className="space-y-5 outline-none">
            <div className="space-y-2.5">
              <div className="text-[11.5px] font-medium" style={{ color: "var(--text-muted)" }}>
                后台任务 (Jobs)
              </div>
              {sess.jobs.length > 0 ? (
                sess.jobs.map((j) => (
                  <div
                    key={j.id}
                    className="p-3 rounded-xl border flex items-center justify-between gap-2"
                    style={{
                      borderColor: "var(--border-hairline)",
                      background: "var(--bg-canvas)",
                    }}
                  >
                    <div className="min-w-0">
                      <div className="font-mono text-[12px] truncate">{j.name}</div>
                      <div
                        className="text-[11px] mt-0.5 font-mono"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {j.id} · {j.elapsed}
                      </div>
                    </div>
                    <span
                      className="text-[11px] px-2 py-0.5 rounded-full"
                      style={{
                        background: "var(--bg-subtle)",
                        color: j.status === "running" ? "var(--status-wait)" : "var(--status-run)",
                      }}
                    >
                      {j.status === "running" ? "运行中" : "已完成"}
                    </span>
                  </div>
                ))
              ) : (
                <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
                  当前无运行中的后台任务
                </div>
              )}
            </div>

            <div className="space-y-2.5">
              <div className="text-[11.5px] font-medium" style={{ color: "var(--text-muted)" }}>
                人工纠偏队列 (SessionInbox)
              </div>
              {sess.inbox.length > 0 ? (
                sess.inbox.map((item) => (
                  <div
                    key={item.id}
                    className="p-3 rounded-xl border space-y-1"
                    style={{
                      borderColor: "var(--border-hairline)",
                      background: "var(--bg-canvas)",
                    }}
                  >
                    <div
                      className="flex items-center justify-between text-[11px]"
                      style={{ color: "var(--text-muted)" }}
                    >
                      <span>{item.intent === "hint" ? "线索 Hint" : "派发步骤"}</span>
                      <span>{item.consumed ? "已消费" : "待消费"}</span>
                    </div>
                    <div className="text-[12.5px]">{item.text}</div>
                  </div>
                ))
              ) : (
                <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
                  在底部输入框发送消息即可实时注入
                </div>
              )}
            </div>
          </Tabs.Panel>

          <Tabs.Panel value="audit" className="space-y-2 outline-none">
            <div className="text-[11.5px] font-medium" style={{ color: "var(--text-muted)" }}>
              HarnessEvent 审计流
            </div>
            <div className="space-y-2 font-mono text-[11.5px]">
              {sess.audit.map((a, idx) => (
                <div
                  key={idx}
                  className="p-2.5 rounded-xl border space-y-0.5"
                  style={{
                    borderColor: "var(--border-hairline)",
                    background: "var(--bg-canvas)",
                  }}
                >
                  <div className="flex items-center justify-between">
                    <span className="font-medium">{a.event}</span>
                    <span style={{ color: "var(--text-muted)" }}>{a.time}</span>
                  </div>
                  <div className="break-all" style={{ color: "var(--text-secondary)" }}>
                    {a.detail}
                  </div>
                </div>
              ))}
            </div>
          </Tabs.Panel>
        </div>
      </Tabs.Root>
    </motion.aside>
  );
}
