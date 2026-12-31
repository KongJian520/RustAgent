import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { ChevronLeft, ChevronRight } from "lucide-react";
import type { BranchPoint } from "../../api/types";

interface BranchSwitcherProps {
  branch: BranchPoint;
  disabled?: boolean;
  onSelect: (turnId: string) => Promise<void> | void;
}

/**
 * Compact `< 1 / N >` sibling-branch selector for multi-branch conversation
 * trees, built with Base UI Button.
 */
export function BranchSwitcher({
  branch,
  disabled = false,
  onSelect,
}: BranchSwitcherProps) {
  const { t } = useTranslation();
  const total = branch.sibling_turn_ids.length;
  if (total <= 1) return null;

  const canPrev = !disabled && branch.active_index > 0;
  const canNext = !disabled && branch.active_index < total - 1;

  const handlePrev = () => {
    const target = branch.sibling_turn_ids[branch.active_index - 1];
    if (target) void onSelect(target);
  };

  const handleNext = () => {
    const target = branch.sibling_turn_ids[branch.active_index + 1];
    if (target) void onSelect(target);
  };

  return (
    <div
      className="inline-flex items-center gap-0.5 text-[11.5px] tabular-nums"
      style={{ color: "var(--text-muted)" }}
    >
      <Button
        type="button"
        disabled={!canPrev}
        onClick={handlePrev}
        aria-label={t("branchPrev")}
        title={t("branchPrev")}
        className="flex h-6 w-6 items-center justify-center rounded-md transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-35"
      >
        <ChevronLeft className="h-3.5 w-3.5" />
      </Button>
      <span className="min-w-[2.2rem] text-center font-mono text-[11px]">
        {branch.active_index + 1}/{total}
      </span>
      <Button
        type="button"
        disabled={!canNext}
        onClick={handleNext}
        aria-label={t("branchNext")}
        title={t("branchNext")}
        className="flex h-6 w-6 items-center justify-center rounded-md transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-35"
      >
        <ChevronRight className="h-3.5 w-3.5" />
      </Button>
    </div>
  );
}
