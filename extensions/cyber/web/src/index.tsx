import { Activity, Globe } from "lucide-react";
import type { DomainPlugin, DomainSessionViewProps } from "@ai-harness/workbench-core";
import { CyberSidebarBadge } from "./slots/CyberSidebarBadge";
import { CyberThreadBanner } from "./slots/CyberThreadBanner";
import { InspectorDrawer } from "./slots/InspectorDrawer";
import { BenchmarkMonitorView } from "./views/benchmark/BenchmarkMonitorView";
import { SolveWarRoomView, type SolveViewMode } from "./warroom/SolveWarRoomView";
import { withCandidateFlags, type CandidateFlagItem } from "./types";

function CyberSolveSessionView({ session, search, onUpdateSearch }: DomainSessionViewProps) {
  const viewMode: SolveViewMode =
    search.view === "dag" || search.view === "timeline" || search.view === "ledger"
      ? search.view
      : "tree";

  const focusNodeId =
    typeof search.focus === "string" && search.focus.length > 0 ? search.focus : undefined;

  return (
    <SolveWarRoomView
      session={session}
      viewMode={viewMode}
      chatOpen={search.chat === "open"}
      focusNodeId={focusNodeId}
      onSetViewMode={(view) => {
        onUpdateSearch((prev) => ({ ...prev, view }), true);
      }}
      onSetChatOpen={(open) => {
        onUpdateSearch((prev) => ({ ...prev, chat: open ? "open" : "closed" }), true);
      }}
      onFocusNodeChange={(focus) => {
        onUpdateSearch((prev) => ({ ...prev, focus }), true);
      }}
      onInspectInDag={(nodeId) => {
        onUpdateSearch((prev) => ({ ...prev, view: "dag", focus: nodeId }), false);
      }}
    />
  );
}

export const cyberDomainPlugin: DomainPlugin = {
  id: "cyber",
  mode: "solve",
  modeLabel: "黑板作战",
  welcomeTabLabel: "黑板作战 (Solve DAG)",
  runningStatusLabel: "黑板作战中",
  doneStatusLabel: "已完成",
  routePrefix: "/solve",
  showUrlInput: true,
  requiredSlot: "Orchestrator",
  requiredPluginHint: "orch.blackboard",
  supportsPause: true,
  supportsInspector: true,
  Icon: Globe,
  SessionView: CyberSolveSessionView,
  InspectorDrawer,
  SidebarBadge: CyberSidebarBadge,
  ThreadBanner: CyberThreadBanner,
  extraPages: [
    {
      path: "/benchmark",
      label: "容器评测监控",
      badge: "LIVE",
      Icon: Activity,
      Component: BenchmarkMonitorView,
    },
  ],
  reduceSseEvent: (session, ev) => {
    if (ev.type === "flags.updated" && Array.isArray(ev.flags)) {
      return withCandidateFlags(session, ev.flags as CandidateFlagItem[]);
    }
    return null;
  },
};

export { SolveWarRoomView, type SolveViewMode } from "./warroom/SolveWarRoomView";
export { BlackboardGraph } from "./views/dag/BlackboardGraph";
export { FlagReviewBar } from "./warroom/flag-review";
export { ParallelBattleTree } from "./views/tree/ParallelBattleTree";
export { EvidenceAssetLedgerView } from "./views/ledger/EvidenceAssetLedgerView";
export { TimelineGanttView } from "./views/timeline/TimelineGanttView";
export { InspectorDrawer } from "./slots/InspectorDrawer";
export { clearLaneWait, reviewFlag } from "./api";
export {
  getCandidateFlags,
  withCandidateFlags,
  type CandidateFlagItem,
  type CandidateFlagStatus,
} from "./types";
