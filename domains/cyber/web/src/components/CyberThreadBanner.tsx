import type { WorkbenchSession } from "@ai-harness/workbench-core";
import { getCandidateFlags } from "../types";
import { FlagReviewBar } from "./FlagReviewBar";

export function CyberThreadBanner({
  session,
  compact = false,
}: {
  session: WorkbenchSession;
  compact?: boolean;
}) {
  return <FlagReviewBar flags={getCandidateFlags(session)} compact={compact} />;
}
