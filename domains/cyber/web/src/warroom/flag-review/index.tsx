import { useEffect, useRef, useState } from "react";
import { reviewFlag } from "../../api";
import type { CandidateFlagItem } from "../../types";
import { FloatingFlagPill } from "./FloatingFlagPill";
import { InlineFlagList } from "./InlineFlagList";

export interface FlagReviewBarProps {
  flags: CandidateFlagItem[];
  compact?: boolean;
  floating?: boolean;
}

export function FlagReviewBar({ flags, compact = false, floating = false }: FlagReviewBarProps) {
  const [busyId, setBusyId] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [rejectingId, setRejectingId] = useState<string | null>(null);
  const [rejectNote, setRejectNote] = useState("");
  const [expanded, setExpanded] = useState(false);
  const [openHistoryIds, setOpenHistoryIds] = useState<Set<string>>(() => new Set());
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  if (!flags.length) return null;

  const sorted = [...flags].sort((a, b) => {
    const rank = (s: CandidateFlagItem["status"]) => (s === "pending" ? 0 : s === "verified" ? 1 : 2);
    if (rank(a.status) !== rank(b.status)) return rank(a.status) - rank(b.status);
    return b.detectedAtMs - a.detectedAtMs;
  });

  const pendingCount = flags.filter((f) => f.status === "pending").length;
  const verifiedCount = flags.filter((f) => f.status === "verified").length;
  const rejectedCount = flags.filter((f) => f.status === "rejected").length;

  const toggleHistory = (id: string) => {
    setOpenHistoryIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const handleCopy = async (flag: CandidateFlagItem) => {
    try {
      await navigator.clipboard.writeText(flag.value);
      setCopiedId(flag.id);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => setCopiedId(null), 1400);
    } catch {
      // Clipboard may be unavailable
    }
  };

  const handleVerify = async (flagId: string, continueSolving: boolean) => {
    setBusyId(flagId);
    try {
      await reviewFlag(flagId, "verify", { continueSolving });
    } finally {
      setBusyId(null);
    }
  };

  const handleReject = async (flagId: string) => {
    setBusyId(flagId);
    try {
      const result = await reviewFlag(flagId, "reject", {
        note: rejectNote.trim() || undefined,
      });
      if (result.ok) {
        setRejectingId(null);
        setRejectNote("");
      }
    } finally {
      setBusyId(null);
    }
  };

  if (floating) {
    return (
      <FloatingFlagPill
        sorted={sorted}
        pendingCount={pendingCount}
        verifiedCount={verifiedCount}
        rejectedCount={rejectedCount}
        busyId={busyId}
        copiedId={copiedId}
        rejectingId={rejectingId}
        rejectNote={rejectNote}
        expanded={expanded}
        openHistoryIds={openHistoryIds}
        onSetExpanded={setExpanded}
        onSetRejectingId={setRejectingId}
        onSetRejectNote={setRejectNote}
        onToggleHistory={toggleHistory}
        onCopy={(flag) => void handleCopy(flag)}
        onVerify={(flagId, continueSolving) => void handleVerify(flagId, continueSolving)}
        onReject={(flagId) => void handleReject(flagId)}
      />
    );
  }

  return (
    <InlineFlagList
      sorted={sorted}
      compact={compact}
      pendingCount={pendingCount}
      verifiedCount={verifiedCount}
      busyId={busyId}
      copiedId={copiedId}
      rejectingId={rejectingId}
      rejectNote={rejectNote}
      onSetRejectingId={setRejectingId}
      onSetRejectNote={setRejectNote}
      onCopy={(flag) => void handleCopy(flag)}
      onVerify={(flagId, continueSolving) => void handleVerify(flagId, continueSolving)}
      onReject={(flagId) => void handleReject(flagId)}
    />
  );
}
