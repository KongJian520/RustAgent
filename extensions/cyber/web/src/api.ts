import { apiFetch, useWorkbenchStore } from "@ai-harness/workbench-core";
import { withCandidateFlags, type CandidateFlagItem } from "./types";

export async function clearLaneWait(laneId: string): Promise<void> {
  const { activeSessionId, apiBase, setConnectionError } = useWorkbenchStore.getState();
  if (!activeSessionId) return;
  const base = apiBase.replace(/\/$/, "");
  try {
    const res = await apiFetch(
      `${base}/api/sessions/${encodeURIComponent(activeSessionId)}/lanes/${encodeURIComponent(laneId)}/clear-wait`,
      { method: "POST" },
    );
    if (!res.ok) {
      setConnectionError(`清除等待失败: HTTP ${res.status}`);
    }
  } catch (e) {
    setConnectionError(e instanceof Error ? `清除等待失败: ${e.message}` : "清除等待失败");
  }
}

export async function reviewFlag(
  flagId: string,
  action: "verify" | "reject",
  options?: { continueSolving?: boolean; note?: string },
): Promise<{ ok: boolean; error?: string }> {
  const { activeSessionId, apiBase, updateSession, setConnectionError } =
    useWorkbenchStore.getState();
  if (!activeSessionId) return { ok: false, error: "无活动会话" };
  const base = apiBase.replace(/\/$/, "");
  try {
    const res = await apiFetch(
      `${base}/api/sessions/${encodeURIComponent(activeSessionId)}/flags/${encodeURIComponent(flagId)}/review`,
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          action,
          continueSolving: options?.continueSolving,
          note: options?.note,
        }),
      },
    );
    if (!res.ok) {
      const errText = await res.text();
      const msg = errText || `HTTP ${res.status}`;
      setConnectionError(`提交 Flag 校验结果失败: ${msg}`);
      return { ok: false, error: msg };
    }
    const flags = (await res.json()) as CandidateFlagItem[];
    updateSession(activeSessionId, (sess) => withCandidateFlags(sess, flags));
    return { ok: true };
  } catch (e) {
    const msg = e instanceof Error ? e.message : "网络请求失败";
    setConnectionError(`提交 Flag 校验结果失败: ${msg}`);
    return { ok: false, error: msg };
  }
}
