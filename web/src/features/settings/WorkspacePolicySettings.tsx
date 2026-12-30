import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { FolderLock, Plus, Trash2 } from "lucide-react";
import {
  getWorkspacePolicy,
  updateWorkspacePolicy,
} from "../../api/workspacePolicy";

interface WorkspacePolicySettingsProps {
  open: boolean;
  onToast: (kind: "info" | "success" | "error", text: string) => void;
}

export function WorkspacePolicySettings({
  open,
  onToast,
}: WorkspacePolicySettingsProps) {
  const { t } = useTranslation();
  const [roots, setRoots] = useState<string[]>([]);
  const [draftPath, setDraftPath] = useState("");
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (!open) return;
    const controller = new AbortController();
    setLoading(true);
    getWorkspacePolicy(controller.signal)
      .then((policy) => {
        setRoots(policy.global_allowed_roots);
      })
      .catch((err) => {
        if (controller.signal.aborted) return;
        onToast("error", err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (!controller.signal.aborted) {
          setLoading(false);
        }
      });
    return () => controller.abort();
  }, [open, onToast]);

  const persistRoots = async (nextRoots: string[]) => {
    setSaving(true);
    try {
      const saved = await updateWorkspacePolicy({
        global_allowed_roots: nextRoots,
      });
      setRoots(saved.global_allowed_roots);
      onToast("success", t("workspacePolicySaved"));
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  const handleAdd = async () => {
    const trimmed = draftPath.trim();
    if (!trimmed) return;
    if (roots.includes(trimmed)) {
      setDraftPath("");
      return;
    }
    const nextRoots = [...roots, trimmed];
    setDraftPath("");
    await persistRoots(nextRoots);
  };

  const handleRemove = async (target: string) => {
    await persistRoots(roots.filter((item) => item !== target));
  };

  return (
    <div
      className="space-y-3 rounded-xl border px-4 py-3.5"
      style={{
        borderColor: "var(--border-hairline)",
        background: "var(--bg-surface)",
      }}
    >
      <div className="flex items-start gap-2.5">
        <FolderLock
          className="mt-0.5 h-4 w-4 shrink-0"
          style={{ color: "var(--text-secondary)" }}
        />
        <div className="min-w-0 flex-1">
          <div className="text-[13px] font-medium">
            {t("globalWorkspaceAllowlistTitle")}
          </div>
          <p
            className="mt-0.5 text-[11.5px] leading-relaxed"
            style={{ color: "var(--text-muted)" }}
          >
            {t("globalWorkspaceAllowlistDesc")}
          </p>
        </div>
      </div>

      <div className="flex items-center gap-2">
        <input
          type="text"
          value={draftPath}
          disabled={saving}
          onChange={(e) => setDraftPath(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              void handleAdd();
            }
          }}
          placeholder={t("workspaceAllowlistPlaceholder")}
          className="h-8 min-w-0 flex-1 rounded-lg border px-2.5 font-mono text-[12px] outline-none"
          style={{
            borderColor: "var(--border-strong)",
            background: "var(--bg-canvas)",
            color: "var(--text-primary)",
          }}
        />
        <Button
          type="button"
          disabled={saving || !draftPath.trim()}
          onClick={() => void handleAdd()}
          className="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg px-3 text-[12px] font-medium transition-opacity hover:opacity-90 disabled:opacity-40"
          style={{
            background: "var(--accent-solid)",
            color: "var(--accent-solid-text)",
          }}
        >
          <Plus className="h-3.5 w-3.5" />
          <span>{t("addDirectory")}</span>
        </Button>
      </div>

      {loading ? (
        <div
          className="text-[11.5px]"
          style={{ color: "var(--text-muted)" }}
        >
          {t("loading")}
        </div>
      ) : roots.length === 0 ? (
        <div
          className="rounded-lg border border-dashed px-3 py-2 text-[11.5px]"
          style={{
            borderColor: "var(--border-hairline)",
            color: "var(--text-muted)",
          }}
        >
          {t("globalWorkspaceAllowlistEmpty")}
        </div>
      ) : (
        <ul className="space-y-1.5">
          {roots.map((root) => (
            <li
              key={root}
              className="flex items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5"
              style={{
                borderColor: "var(--border-hairline)",
                background: "var(--bg-canvas)",
              }}
            >
              <span className="min-w-0 truncate font-mono text-[11.5px] text-[var(--text-primary)]">
                {root}
              </span>
              <Button
                type="button"
                disabled={saving}
                aria-label={t("remove")}
                onClick={() => void handleRemove(root)}
                className="bui-icon-btn flex h-6 w-6 shrink-0 items-center justify-center rounded-md text-[var(--text-muted)] hover:text-[var(--status-error)] disabled:opacity-40"
              >
                <Trash2 className="h-3.5 w-3.5" />
              </Button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
