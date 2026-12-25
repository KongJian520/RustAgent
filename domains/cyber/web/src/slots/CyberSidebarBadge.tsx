import { Flag } from "lucide-react";
import type { WorkbenchSession } from "@ai-harness/workbench-core";
import { getCandidateFlags } from "../types";

export function CyberSidebarBadge({ session }: { session: WorkbenchSession }) {
  const pendingFlags = getCandidateFlags(session).filter((f) => f.status === "pending").length;
  if (pendingFlags <= 0) return null;
  return (
    <span
      className="inline-flex items-center gap-0.5 px-1 py-0.2 rounded text-[9.5px] font-mono shrink-0"
      style={{ background: "rgba(217, 119, 6, 0.16)", color: "#b45309" }}
      title={`${pendingFlags} 个待核验 Flag`}
    >
      <Flag className="w-2.5 h-2.5" />
      {pendingFlags}
    </span>
  );
}
