import { useEffect, useMemo, useState } from "react";
import {
  Background,
  BackgroundVariant,
  Controls,
  Handle,
  MarkerType,
  Position,
  ReactFlow,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import {
  Box,
  Check,
  Cpu,
  GitFork,
  Plus,
  Save,
  ShieldCheck,
  Sparkles,
  Terminal,
  Trash2,
} from "lucide-react";
import { useWorkbenchStore } from "../store/workbenchStore";
import { toast } from "./GlobalToaster";
import type {
  DispatcherTunables,
  ExecutionBackendConfig,
  WorkerRoleConfig,
} from "../types/protocol";

const DEFAULT_ROSTER: WorkerRoleConfig[] = [
  {
    id: "worker-recon",
    name: "侦察枚举 (Recon)",
    role: "recon",
    provider: null,
    model: null,
    lane: "recon",
    concurrency: 1,
    promptAddon: "优先枚举端点、协议、版本与隐藏入口，并沉淀带原始证据的 Fact。",
    enabled: true,
  },
  {
    id: "worker-solver",
    name: "核心攻防 (Solver)",
    role: "solver",
    provider: null,
    model: null,
    lane: "exploit",
    concurrency: 2,
    promptAddon: "基于已确认的 Fact 构造可复现验证脚本与利用链，不重复走已作废假设。",
    enabled: true,
  },
  {
    id: "worker-verifier",
    name: "核验防误报 (Verifier)",
    role: "verifier",
    provider: null,
    model: null,
    lane: "verify",
    concurrency: 1,
    promptAddon: "独立复现候选 Flag 与结论证据链，过滤假阳性并检查是否存在多 Flag。",
    enabled: true,
  },
];

const DEFAULT_EXECUTION: ExecutionBackendConfig = {
  mode: "local",
  dockerImage: "ubuntu:24.04",
  dockerNetwork: "bridge",
  dockerReadOnlyRoot: false,
};

interface OrchestratorNodeData extends Record<string, unknown> {
  kind: "orchestrator";
  dispatcher: DispatcherTunables;
  defaultProvider: string;
}

interface WorkerNodeData extends Record<string, unknown> {
  kind: "worker";
  worker: WorkerRoleConfig;
  defaultProvider: string;
}

interface ExecutionNodeData extends Record<string, unknown> {
  kind: "execution";
  backend: ExecutionBackendConfig;
}

interface VerifierNodeData extends Record<string, unknown> {
  kind: "verifier";
  enabled: boolean;
}

type TopologyNodeData =
  | OrchestratorNodeData
  | WorkerNodeData
  | ExecutionNodeData
  | VerifierNodeData;

function OrchestratorTopologyNode({ data, selected }: NodeProps<Node<OrchestratorNodeData>>) {
  const d = data.dispatcher;
  return (
    <div
      className="w-[290px] rounded-xl border px-3.5 py-3 transition-shadow"
      style={{
        background: "var(--bg-surface)",
        borderColor: selected ? "#3b82f6" : "rgba(59, 130, 246, 0.45)",
        boxShadow: selected ? "0 0 0 2px rgba(59, 130, 246, 0.3)" : "var(--shadow-composer)",
      }}
    >
      <div className="flex items-center justify-between gap-2 mb-1.5">
        <div className="flex items-center gap-1.5 text-[11.5px] font-semibold text-blue-600">
          <GitFork className="w-3.5 h-3.5" />
          <span>主调度器 · ORCHESTRATOR</span>
        </div>
        <span
          className="font-mono text-[10px] px-1.5 py-0.5 rounded"
          style={{ background: "rgba(59, 130, 246, 0.12)", color: "#2563eb" }}
        >
          Fan-out {d.initialParallelExplores ?? 1}→{d.maxParallelExplores}
        </span>
      </div>
      <div className="text-[11.5px] space-y-1 font-mono" style={{ color: "var(--text-secondary)" }}>
        <div>Reason: {d.reasonProvider || `${data.defaultProvider} (默认)`}</div>
        <div>Explore: {d.exploreProvider || `${data.defaultProvider} (默认)`}</div>
        <div>Bootstrap: {d.bootstrapEnabled ? "开启" : "关闭"} · MaxIter {d.maxIterations}</div>
      </div>
      <Handle type="source" position={Position.Bottom} className="!w-2.5 !h-2.5 !bg-blue-500 !border-0" />
    </div>
  );
}

function WorkerTopologyNode({ data, selected }: NodeProps<Node<WorkerNodeData>>) {
  const w = data.worker;
  return (
    <div
      className={`w-[240px] rounded-xl border px-3 py-2.5 transition-all ${w.enabled ? "" : "opacity-50"}`}
      style={{
        background: "var(--bg-surface)",
        borderColor: selected
          ? "var(--accent-warm)"
          : w.enabled
            ? "var(--border-strong)"
            : "var(--border-hairline)",
        boxShadow: selected ? "0 0 0 2px rgba(201, 100, 66, 0.3)" : "var(--shadow-composer)",
      }}
    >
      <Handle type="target" position={Position.Top} className="!w-2 !h-2 !bg-blue-500 !border-0" />
      <div className="flex items-center justify-between gap-1.5 mb-1">
        <span
          className="font-mono text-[10px] uppercase px-1.5 py-0.5 rounded font-semibold"
          style={{ background: "var(--bg-subtle)", color: "var(--accent-warm)" }}
        >
          {w.role}
        </span>
        <span className="font-mono text-[10.5px]" style={{ color: "var(--text-muted)" }}>
          ×{w.concurrency} · {w.enabled ? "启用" : "停用"}
        </span>
      </div>
      <div className="flex items-center gap-1.5 text-[12.5px] font-semibold truncate" style={{ color: "var(--text-primary)" }}>
        <Cpu className="w-3.5 h-3.5 shrink-0" style={{ color: "var(--text-muted)" }} />
        <span className="truncate">{w.name}</span>
      </div>
      <div className="mt-1.5 text-[11px] font-mono truncate" style={{ color: "var(--text-muted)" }}>
        lane: {w.lane || "default"} · {w.provider || `${data.defaultProvider}`}
      </div>
      <Handle type="source" position={Position.Bottom} className="!w-2 !h-2 !bg-emerald-500 !border-0" />
    </div>
  );
}

function ExecutionTopologyNode({ data, selected }: NodeProps<Node<ExecutionNodeData>>) {
  const isDocker = data.backend.mode === "docker";
  return (
    <div
      className="w-[260px] rounded-xl border px-3.5 py-3 transition-shadow"
      style={{
        background: "var(--bg-surface)",
        borderColor: selected ? "#8b5cf6" : isDocker ? "rgba(139, 92, 246, 0.5)" : "var(--border-strong)",
        boxShadow: selected ? "0 0 0 2px rgba(139, 92, 246, 0.3)" : "var(--shadow-composer)",
      }}
    >
      <Handle type="target" position={Position.Top} className="!w-2 !h-2 !bg-violet-500 !border-0" />
      <div className="flex items-center justify-between gap-2 mb-1">
        <div className="flex items-center gap-1.5 text-[11.5px] font-semibold" style={{ color: isDocker ? "#7c3aed" : "var(--text-primary)" }}>
          {isDocker ? <Box className="w-3.5 h-3.5" /> : <Terminal className="w-3.5 h-3.5" />}
          <span>执行后端 · EXECUTION</span>
        </div>
        <span
          className="font-mono text-[10px] px-1.5 py-0.5 rounded uppercase"
          style={
            isDocker
              ? { background: "rgba(139, 92, 246, 0.14)", color: "#7c3aed" }
              : { background: "var(--bg-subtle)", color: "var(--text-secondary)" }
          }
        >
          {data.backend.mode}
        </span>
      </div>
      <div className="text-[11.5px] font-mono truncate" style={{ color: "var(--text-secondary)" }}>
        {isDocker
          ? `${data.backend.dockerImage} · net:${data.backend.dockerNetwork}`
          : "宿主机直跑 (Local Workspace)"}
      </div>
    </div>
  );
}

function VerifierTopologyNode({ data, selected }: NodeProps<Node<VerifierNodeData>>) {
  return (
    <div
      className={`w-[260px] rounded-xl border px-3.5 py-3 transition-all ${data.enabled ? "" : "opacity-55"}`}
      style={{
        background: "var(--bg-surface)",
        borderColor: selected ? "#10b981" : data.enabled ? "rgba(16, 185, 129, 0.5)" : "var(--border-hairline)",
        boxShadow: selected ? "0 0 0 2px rgba(16, 185, 129, 0.3)" : "var(--shadow-composer)",
      }}
    >
      <Handle type="target" position={Position.Top} className="!w-2 !h-2 !bg-emerald-500 !border-0" />
      <div className="flex items-center justify-between gap-2 mb-1">
        <div className="flex items-center gap-1.5 text-[11.5px] font-semibold text-emerald-600">
          <ShieldCheck className="w-3.5 h-3.5" />
          <span>核验门禁 · VERIFIER</span>
        </div>
        <span
          className="font-mono text-[10px] px-1.5 py-0.5 rounded"
          style={
            data.enabled
              ? { background: "rgba(16, 185, 129, 0.14)", color: "#047857" }
              : { background: "var(--bg-subtle)", color: "var(--text-muted)" }
          }
        >
          {data.enabled ? "已开启" : "已关闭"}
        </span>
      </div>
      <div className="text-[11.5px]" style={{ color: "var(--text-secondary)" }}>
        校验 Completion 证据链并拦截无证据提前完结
      </div>
    </div>
  );
}

const TOPOLOGY_NODE_TYPES = {
  orchestratorNode: OrchestratorTopologyNode,
  workerNode: WorkerTopologyNode,
  executionNode: ExecutionTopologyNode,
  verifierNode: VerifierTopologyNode,
};

export function PresetTopologyEditor() {
  const { runtimeConfig, patchRuntimeConfig, theme } = useWorkbenchStore();

  const [dispatcher, setDispatcher] = useState<DispatcherTunables>(() => ({
    bootstrapEnabled: true,
    maxIterations: 64,
    initialParallelExplores: 1,
    maxParallelExplores: 3,
    bootstrapTimeoutSecs: 180,
    reasonTimeoutSecs: 120,
    exploreTimeoutSecs: 420,
    bootstrapProvider: null,
    reasonProvider: null,
    exploreProvider: null,
    verifierEnabled: true,
    workerRoster: DEFAULT_ROSTER,
  }));
  const [backend, setBackend] = useState<ExecutionBackendConfig>(DEFAULT_EXECUTION);
  const [selectedId, setSelectedId] = useState<string>("orchestrator");
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (!runtimeConfig) return;
    setDispatcher({
      ...runtimeConfig.dispatcher,
      initialParallelExplores: runtimeConfig.dispatcher.initialParallelExplores ?? 1,
      verifierEnabled: runtimeConfig.dispatcher.verifierEnabled ?? true,
      workerRoster:
        runtimeConfig.dispatcher.workerRoster && runtimeConfig.dispatcher.workerRoster.length > 0
          ? runtimeConfig.dispatcher.workerRoster
          : DEFAULT_ROSTER,
    });
    if (runtimeConfig.executionBackend) {
      setBackend(runtimeConfig.executionBackend);
    }
  }, [runtimeConfig]);

  const providers = runtimeConfig?.providers ?? [];
  const defaultProvider = runtimeConfig?.defaultProvider || providers[0]?.name || "default";
  const roster = dispatcher.workerRoster ?? DEFAULT_ROSTER;

  const { nodes, edges } = useMemo(() => {
    const spacingX = 270;
    const totalWidth = Math.max(roster.length - 1, 0) * spacingX;
    const startX = 420 - totalWidth / 2;

    const rawNodes: Node<TopologyNodeData>[] = [
      {
        id: "orchestrator",
        type: "orchestratorNode",
        position: { x: 420 - 145, y: 24 },
        selected: selectedId === "orchestrator",
        data: { kind: "orchestrator", dispatcher, defaultProvider },
      },
    ];

    const rawEdges: Edge[] = [];

    roster.forEach((worker, idx) => {
      rawNodes.push({
        id: worker.id,
        type: "workerNode",
        position: { x: startX + idx * spacingX - 120, y: 200 },
        selected: selectedId === worker.id,
        data: { kind: "worker", worker, defaultProvider },
      });

      rawEdges.push({
        id: `orch->${worker.id}`,
        source: "orchestrator",
        target: worker.id,
        type: "smoothstep",
        animated: worker.enabled,
        style: {
          stroke: worker.enabled ? "#3b82f6" : "#a1a1aa",
          strokeWidth: worker.enabled ? 2 : 1.2,
        },
        markerEnd: {
          type: MarkerType.ArrowClosed,
          color: worker.enabled ? "#3b82f6" : "#a1a1aa",
        },
      });

      rawEdges.push({
        id: `${worker.id}->execution`,
        source: worker.id,
        target: "execution",
        type: "smoothstep",
        animated: worker.enabled && backend.mode === "docker",
        style: {
          stroke: worker.enabled ? "#8b5cf6" : "#a1a1aa",
          strokeWidth: 1.5,
          strokeDasharray: "4 4",
        },
        markerEnd: {
          type: MarkerType.ArrowClosed,
          color: worker.enabled ? "#8b5cf6" : "#a1a1aa",
        },
      });

      rawEdges.push({
        id: `${worker.id}->verifier`,
        source: worker.id,
        target: "verifier",
        type: "smoothstep",
        animated: worker.enabled && Boolean(dispatcher.verifierEnabled),
        style: {
          stroke: worker.enabled && dispatcher.verifierEnabled ? "#10b981" : "#a1a1aa",
          strokeWidth: 1.5,
        },
        markerEnd: {
          type: MarkerType.ArrowClosed,
          color: worker.enabled && dispatcher.verifierEnabled ? "#10b981" : "#a1a1aa",
        },
      });
    });

    rawNodes.push(
      {
        id: "execution",
        type: "executionNode",
        position: { x: 420 - 290, y: 385 },
        selected: selectedId === "execution",
        data: { kind: "execution", backend },
      },
      {
        id: "verifier",
        type: "verifierNode",
        position: { x: 420 + 30, y: 385 },
        selected: selectedId === "verifier",
        data: { kind: "verifier", enabled: Boolean(dispatcher.verifierEnabled) },
      },
    );

    return { nodes: rawNodes, edges: rawEdges };
  }, [dispatcher, roster, backend, defaultProvider, selectedId]);

  const applyTemplate = (preset: "fast" | "parallel" | "docker") => {
    if (preset === "fast") {
      setDispatcher((prev) => ({
        ...prev,
        bootstrapEnabled: true,
        initialParallelExplores: 1,
        maxParallelExplores: 2,
        verifierEnabled: true,
        workerRoster: DEFAULT_ROSTER.map((w) => ({
          ...w,
          enabled: w.role !== "verifier",
          concurrency: 1,
        })),
      }));
      setBackend({ ...DEFAULT_EXECUTION, mode: "local" });
    } else if (preset === "parallel") {
      setDispatcher((prev) => ({
        ...prev,
        bootstrapEnabled: true,
        initialParallelExplores: 3,
        maxParallelExplores: 4,
        verifierEnabled: true,
        workerRoster: DEFAULT_ROSTER.map((w) => ({ ...w, enabled: true })),
      }));
      setBackend({ ...DEFAULT_EXECUTION, mode: "local" });
    } else {
      setDispatcher((prev) => ({
        ...prev,
        bootstrapEnabled: true,
        initialParallelExplores: 3,
        maxParallelExplores: 6,
        verifierEnabled: true,
        workerRoster: DEFAULT_ROSTER.map((w) => ({ ...w, enabled: true })),
      }));
      setBackend({
        mode: "docker",
        dockerImage: "kalilinux/kali-rolling",
        dockerNetwork: "bridge",
        dockerReadOnlyRoot: true,
      });
    }
  };

  const addWorker = () => {
    const id = `worker-${Date.now().toString(36)}`;
    const next: WorkerRoleConfig = {
      id,
      name: `自定义 Worker ${roster.length + 1}`,
      role: "custom",
      provider: null,
      model: null,
      lane: `lane-${roster.length + 1}`,
      concurrency: 1,
      promptAddon: "",
      enabled: true,
    };
    setDispatcher((prev) => ({
      ...prev,
      workerRoster: [...(prev.workerRoster ?? DEFAULT_ROSTER), next],
    }));
    setSelectedId(id);
  };

  const updateWorker = (id: string, patch: Partial<WorkerRoleConfig>) => {
    setDispatcher((prev) => ({
      ...prev,
      workerRoster: (prev.workerRoster ?? DEFAULT_ROSTER).map((w) =>
        w.id === id ? { ...w, ...patch } : w,
      ),
    }));
  };

  const removeWorker = (id: string) => {
    setDispatcher((prev) => ({
      ...prev,
      workerRoster: (prev.workerRoster ?? DEFAULT_ROSTER).filter((w) => w.id !== id),
    }));
    setSelectedId("orchestrator");
  };

  const handleSave = async () => {
    setSaving(true);
    const res = await patchRuntimeConfig({
      dispatcher,
      executionBackend: backend,
    });
    setSaving(false);
    if (res.ok) {
      toast.success("已热更新内核并同步持久化配置", "topology.json + profile.patch.toml");
    } else {
      toast.error(res.error || "保存失败");
    }
  };

  const selectedWorker = roster.find((w) => w.id === selectedId);

  return (
    <div className="flex-1 min-h-0 flex flex-col overflow-hidden">
      {/* Top Preset Toolbar */}
      <div
        className="px-4 py-2.5 border-b flex items-center justify-between gap-3 flex-wrap shrink-0"
        style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)" }}
      >
        <div className="flex items-center gap-2 flex-wrap">
          <span className="text-[12px] font-medium" style={{ color: "var(--text-muted)" }}>
            快速预设：
          </span>
          <button
            type="button"
            onClick={() => applyTemplate("fast")}
            className="h-7 px-2.5 rounded-lg border text-[11.5px] font-medium hover:bg-black/5 transition-colors"
            style={{ borderColor: "var(--border-strong)" }}
          >
            轻量单兵 (1→2)
          </button>
          <button
            type="button"
            onClick={() => applyTemplate("parallel")}
            className="h-7 px-2.5 rounded-lg border text-[11.5px] font-medium hover:bg-black/5 transition-colors flex items-center gap-1"
            style={{ borderColor: "rgba(59, 130, 246, 0.4)", color: "#2563eb" }}
          >
            <Sparkles className="w-3 h-3" />
            三路并行作战 (3→4)
          </button>
          <button
            type="button"
            onClick={() => applyTemplate("docker")}
            className="h-7 px-2.5 rounded-lg border text-[11.5px] font-medium hover:bg-black/5 transition-colors flex items-center gap-1"
            style={{ borderColor: "rgba(139, 92, 246, 0.4)", color: "#7c3aed" }}
          >
            <Box className="w-3 h-3" />
            Docker 红队隔离
          </button>
        </div>

        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={addWorker}
            className="h-8 px-3 rounded-lg border text-[12px] font-medium flex items-center gap-1.5"
            style={{ borderColor: "var(--border-strong)" }}
          >
            <Plus className="w-3.5 h-3.5" />
            新增 Worker 角色
          </button>
          <button
            type="button"
            disabled={saving}
            onClick={() => void handleSave()}
            className="h-8 px-3.5 rounded-lg text-[12px] font-medium flex items-center gap-1.5 transition-opacity hover:opacity-90 disabled:opacity-45"
            style={{ background: "var(--accent-solid)", color: "var(--accent-solid-text)" }}
          >
            {saving ? <Save className="w-3.5 h-3.5 animate-pulse" /> : <Check className="w-3.5 h-3.5" />}
            <span>{saving ? "热更新中…" : "保存并热更新内核"}</span>
          </button>
        </div>
      </div>


      {/* Split Canvas + Inspector */}
      <div className="flex-1 min-h-0 flex flex-col lg:flex-row overflow-hidden">
        <div className="flex-1 min-h-[340px] relative">
          <ReactFlow
            nodes={nodes}
            edges={edges}
            nodeTypes={TOPOLOGY_NODE_TYPES}
            onNodeClick={(_, node) => setSelectedId(node.id)}
            fitView
            fitViewOptions={{ padding: 0.22 }}
            proOptions={{ hideAttribution: true }}
          >
            <Background
              variant={BackgroundVariant.Dots}
              gap={20}
              size={1.2}
              color={theme === "dark" ? "rgba(255,255,255,0.12)" : "rgba(24,24,27,0.12)"}
            />
            <Controls position="bottom-left" showInteractive={false} />
          </ReactFlow>
        </div>

        {/* Right Property Inspector */}
        <aside
          className="w-full lg:w-[340px] shrink-0 border-t lg:border-t-0 lg:border-l overflow-y-auto thin-scroll p-4 space-y-4"
          style={{ background: "var(--bg-surface)", borderColor: "var(--border-hairline)" }}
        >
          {selectedId === "orchestrator" && (
            <div className="space-y-3.5">
              <div className="text-[13.5px] font-semibold">主调度器配置 (Orchestrator)</div>
              <label className="flex items-center justify-between text-[12.5px]">
                <span>启用初始 Bootstrap 侦察</span>
                <input
                  type="checkbox"
                  checked={dispatcher.bootstrapEnabled}
                  onChange={(e) =>
                    setDispatcher((prev) => ({ ...prev, bootstrapEnabled: e.target.checked }))
                  }
                />
              </label>

              <div className="grid grid-cols-2 gap-2.5">
                <label className="space-y-1 text-[11.5px]">
                  <span style={{ color: "var(--text-muted)" }}>起步并发 (Initial)</span>
                  <input
                    type="number"
                    min={1}
                    max={12}
                    value={dispatcher.initialParallelExplores ?? 1}
                    onChange={(e) =>
                      setDispatcher((prev) => ({
                        ...prev,
                        initialParallelExplores: Math.max(1, Number(e.target.value) || 1),
                      }))
                    }
                    className="w-full h-8 px-2.5 rounded-lg border bg-transparent font-mono text-[12.5px]"
                    style={{ borderColor: "var(--border-strong)" }}
                  />
                </label>
                <label className="space-y-1 text-[11.5px]">
                  <span style={{ color: "var(--text-muted)" }}>最大并发 (Max)</span>
                  <input
                    type="number"
                    min={1}
                    max={16}
                    value={dispatcher.maxParallelExplores}
                    onChange={(e) =>
                      setDispatcher((prev) => ({
                        ...prev,
                        maxParallelExplores: Math.max(1, Number(e.target.value) || 1),
                      }))
                    }
                    className="w-full h-8 px-2.5 rounded-lg border bg-transparent font-mono text-[12.5px]"
                    style={{ borderColor: "var(--border-strong)" }}
                  />
                </label>
              </div>

              <label className="block space-y-1 text-[11.5px]">
                <span style={{ color: "var(--text-muted)" }}>最大迭代步数 (Max Iterations)</span>
                <input
                  type="number"
                  min={4}
                  max={256}
                  value={dispatcher.maxIterations}
                  onChange={(e) =>
                    setDispatcher((prev) => ({
                      ...prev,
                      maxIterations: Math.max(4, Number(e.target.value) || 64),
                    }))
                  }
                  className="w-full h-8 px-2.5 rounded-lg border bg-transparent font-mono text-[12.5px]"
                  style={{ borderColor: "var(--border-strong)" }}
                />
              </label>

              <div className="space-y-2.5 pt-1 border-t" style={{ borderColor: "var(--border-hairline)" }}>
                <div className="text-[12px] font-medium">异构模型槽位绑定</div>
                {(
                  [
                    { key: "reasonProvider" as const, label: "Reason / 规划器 Provider" },
                    { key: "exploreProvider" as const, label: "Explore / 执行器 Provider" },
                    { key: "bootstrapProvider" as const, label: "Bootstrap / 侦察 Provider" },
                  ] as const
                ).map((item) => (
                  <label key={item.key} className="block space-y-1 text-[11.5px]">
                    <span style={{ color: "var(--text-muted)" }}>{item.label}</span>
                    <select
                      value={dispatcher[item.key] ?? ""}
                      onChange={(e) =>
                        setDispatcher((prev) => ({
                          ...prev,
                          [item.key]: e.target.value || null,
                        }))
                      }
                      className="w-full h-8 px-2 rounded-lg border bg-transparent text-[12px]"
                      style={{ borderColor: "var(--border-strong)" }}
                    >
                      <option value="">跟随默认 ({defaultProvider})</option>
                      {providers.map((p) => (
                        <option key={p.name} value={p.name}>
                          {p.name} ({p.defaultModel || "default"})
                        </option>
                      ))}
                    </select>
                  </label>
                ))}
              </div>
            </div>
          )}

          {selectedWorker && (
            <div className="space-y-3.5">
              <div className="flex items-center justify-between gap-2">
                <span className="text-[13.5px] font-semibold">Worker 角色配置</span>
                {roster.length > 1 && (
                  <button
                    type="button"
                    onClick={() => removeWorker(selectedWorker.id)}
                    className="bui-icon-btn h-7 px-2 text-[11.5px] flex items-center gap-1 text-red-600"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                    移除
                  </button>
                )}
              </div>

              <label className="flex items-center justify-between text-[12.5px]">
                <span>启用该角色</span>
                <input
                  type="checkbox"
                  checked={selectedWorker.enabled}
                  onChange={(e) => updateWorker(selectedWorker.id, { enabled: e.target.checked })}
                />
              </label>

              <label className="block space-y-1 text-[11.5px]">
                <span style={{ color: "var(--text-muted)" }}>角色名称</span>
                <input
                  type="text"
                  value={selectedWorker.name}
                  onChange={(e) => updateWorker(selectedWorker.id, { name: e.target.value })}
                  className="w-full h-8 px-2.5 rounded-lg border bg-transparent text-[12.5px]"
                  style={{ borderColor: "var(--border-strong)" }}
                />
              </label>

              <div className="grid grid-cols-2 gap-2.5">
                <label className="space-y-1 text-[11.5px]">
                  <span style={{ color: "var(--text-muted)" }}>泳道归属 (Lane)</span>
                  <input
                    type="text"
                    value={selectedWorker.lane}
                    onChange={(e) => updateWorker(selectedWorker.id, { lane: e.target.value })}
                    className="w-full h-8 px-2.5 rounded-lg border bg-transparent font-mono text-[12px]"
                    style={{ borderColor: "var(--border-strong)" }}
                  />
                </label>
                <label className="space-y-1 text-[11.5px]">
                  <span style={{ color: "var(--text-muted)" }}>角色并发</span>
                  <input
                    type="number"
                    min={1}
                    max={8}
                    value={selectedWorker.concurrency}
                    onChange={(e) =>
                      updateWorker(selectedWorker.id, {
                        concurrency: Math.max(1, Number(e.target.value) || 1),
                      })
                    }
                    className="w-full h-8 px-2.5 rounded-lg border bg-transparent font-mono text-[12px]"
                    style={{ borderColor: "var(--border-strong)" }}
                  />
                </label>
              </div>

              <label className="block space-y-1 text-[11.5px]">
                <span style={{ color: "var(--text-muted)" }}>专属 Provider</span>
                <select
                  value={selectedWorker.provider ?? ""}
                  onChange={(e) =>
                    updateWorker(selectedWorker.id, { provider: e.target.value || null })
                  }
                  className="w-full h-8 px-2 rounded-lg border bg-transparent text-[12px]"
                  style={{ borderColor: "var(--border-strong)" }}
                >
                  <option value="">跟随 Explore / 默认</option>
                  {providers.map((p) => (
                    <option key={p.name} value={p.name}>
                      {p.name} ({p.defaultModel || "default"})
                    </option>
                  ))}
                </select>
              </label>

              <label className="block space-y-1 text-[11.5px]">
                <span style={{ color: "var(--text-muted)" }}>角色职责简报 (Prompt Addon)</span>
                <textarea
                  rows={4}
                  value={selectedWorker.promptAddon}
                  onChange={(e) => updateWorker(selectedWorker.id, { promptAddon: e.target.value })}
                  className="w-full p-2.5 rounded-lg border bg-transparent text-[12px] leading-relaxed resize-none"
                  style={{ borderColor: "var(--border-strong)" }}
                />
              </label>
            </div>
          )}

          {selectedId === "execution" && (
            <div className="space-y-3.5">
              <div className="text-[13.5px] font-semibold">执行后端 (ExecutionBackend)</div>
              <div className="grid grid-cols-2 gap-2">
                {(
                  [
                    { id: "local", label: "Local 宿主机" },
                    { id: "docker", label: "Docker 沙箱" },
                  ] as const
                ).map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    onClick={() => setBackend((prev) => ({ ...prev, mode: m.id }))}
                    className="h-9 rounded-lg border text-[12px] font-medium transition-colors"
                    style={
                      backend.mode === m.id
                        ? {
                            background: "var(--accent-solid)",
                            color: "var(--accent-solid-text)",
                            borderColor: "transparent",
                          }
                        : { borderColor: "var(--border-strong)", color: "var(--text-secondary)" }
                    }
                  >
                    {m.label}
                  </button>
                ))}
              </div>

              {backend.mode === "docker" && (
                <div className="space-y-3 pt-1">
                  <label className="block space-y-1 text-[11.5px]">
                    <span style={{ color: "var(--text-muted)" }}>Docker 镜像</span>
                    <input
                      type="text"
                      value={backend.dockerImage}
                      onChange={(e) =>
                        setBackend((prev) => ({ ...prev, dockerImage: e.target.value }))
                      }
                      className="w-full h-8 px-2.5 rounded-lg border bg-transparent font-mono text-[12px]"
                      style={{ borderColor: "var(--border-strong)" }}
                    />
                  </label>
                  <div className="flex flex-wrap gap-1.5">
                    {["ubuntu:24.04", "kalilinux/kali-rolling", "python:3.12-slim"].map((img) => (
                      <button
                        key={img}
                        type="button"
                        onClick={() => setBackend((prev) => ({ ...prev, dockerImage: img }))}
                        className="px-2 py-0.5 rounded-md text-[10.5px] font-mono border hover:bg-black/5"
                        style={{ borderColor: "var(--border-hairline)", color: "var(--text-secondary)" }}
                      >
                        {img}
                      </button>
                    ))}
                  </div>
                  <label className="block space-y-1 text-[11.5px]">
                    <span style={{ color: "var(--text-muted)" }}>网络模式</span>
                    <select
                      value={backend.dockerNetwork}
                      onChange={(e) =>
                        setBackend((prev) => ({ ...prev, dockerNetwork: e.target.value }))
                      }
                      className="w-full h-8 px-2 rounded-lg border bg-transparent font-mono text-[12px]"
                      style={{ borderColor: "var(--border-strong)" }}
                    >
                      <option value="bridge">bridge（默认外网可达）</option>
                      <option value="host">host（共享宿主机网络）</option>
                      <option value="none">none（完全断网隔离）</option>
                    </select>
                  </label>
                  <label className="flex items-center justify-between text-[12px]">
                    <span>只读根文件系统 (--read-only)</span>
                    <input
                      type="checkbox"
                      checked={backend.dockerReadOnlyRoot}
                      onChange={(e) =>
                        setBackend((prev) => ({ ...prev, dockerReadOnlyRoot: e.target.checked }))
                      }
                    />
                  </label>
                </div>
              )}
            </div>
          )}

          {selectedId === "verifier" && (
            <div className="space-y-3.5">
              <div className="text-[13.5px] font-semibold">核验门禁 (CompletionGuard)</div>
              <label className="flex items-center justify-between text-[12.5px]">
                <span>开启证据链完结门禁</span>
                <input
                  type="checkbox"
                  checked={Boolean(dispatcher.verifierEnabled)}
                  onChange={(e) =>
                    setDispatcher((prev) => ({ ...prev, verifierEnabled: e.target.checked }))
                  }
                />
              </label>
              <p className="text-[12px] leading-relaxed" style={{ color: "var(--text-muted)" }}>
                开启后，当黑板 Worker 申报任务完成时，`EvidenceCompletionGuard` 会强制校验是否存在带原始可复现证据（`evidence`）的有效 Fact；若无证据则自动驳回并注入系统提示，防止 AI 幻觉早退。
              </p>
            </div>
          )}
        </aside>
      </div>
    </div>
  );
}
