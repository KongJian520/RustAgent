import { memo, useState, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Menu } from "@base-ui/react/menu";
import { AnimatePresence, motion } from "motion/react";
import {
  Check,
  ChevronDown,
  FilePenLine,
  FilePlus2,
  Globe,
  Layers,
  MessageSquare,
  Plug,
  ShieldAlert,
  Terminal,
  X,
} from "lucide-react";
import type { ApprovalDecision, PendingApproval } from "../../api/types";

interface ApprovalBannerProps {
  approvals: PendingApproval[];
  onResolve: (approvalId: string, decision: ApprovalDecision) => Promise<void>;
}

const PREVIEW_CHAR_LIMIT = 420;

function asRecord(value: unknown): Record<string, unknown> | null {
  if (typeof value === "object" && value !== null && !Array.isArray(value)) {
    return value as Record<string, unknown>;
  }
  return null;
}

function asString(value: unknown): string | null {
  return typeof value === "string" && value.length > 0 ? value : null;
}

function formatJson(args: unknown): string {
  try {
    return JSON.stringify(args, null, 2);
  } catch {
    return String(args);
  }
}

interface ApprovalPayloadViewProps {
  item: PendingApproval;
  expanded: boolean;
  onToggleExpand: () => void;
}

function ApprovalPayloadView({
  item,
  expanded,
  onToggleExpand,
}: ApprovalPayloadViewProps) {
  const { t } = useTranslation();
  const obj = asRecord(item.arguments);

  if (item.tool_name === "exec" && obj) {
    const command = asString(obj.command);
    const cwd = asString(obj.cwd);
    if (command) {
      return (
        <div
          className="mt-2.5 overflow-hidden rounded-lg border font-mono text-[12px]"
          style={{
            backgroundColor: "var(--bg-canvas)",
            borderColor: "var(--border-hairline)",
          }}
        >
          {cwd && (
            <div
              className="truncate border-b px-2.5 py-1 text-[11px]"
              style={{
                borderColor: "var(--border-hairline)",
                color: "var(--text-muted)",
              }}
            >
              {cwd}
            </div>
          )}
          <pre
            className="thin-scroll max-h-40 overflow-auto whitespace-pre-wrap break-all px-2.5 py-2 leading-relaxed"
            style={{ color: "var(--text-primary)" }}
          >
            <span style={{ color: "var(--text-muted)" }}>$ </span>
            {command}
          </pre>
        </div>
      );
    }
  }

  if ((item.tool_name === "write" || item.tool_name === "edit") && obj) {
    const filePath = asString(obj.file_path);
    const content = asString(obj.content);
    const oldStr = asString(obj.old_string);
    const newStr = asString(obj.new_string);
    if (filePath) {
      const bodyText =
        item.tool_name === "write"
          ? content ?? ""
          : [
              oldStr !== null ? `- ${oldStr}` : null,
              newStr !== null ? `+ ${newStr}` : null,
            ]
              .filter(Boolean)
              .join("\n");
      const isLong = bodyText.length > PREVIEW_CHAR_LIMIT;
      const shownText =
        isLong && !expanded
          ? `${bodyText.slice(0, PREVIEW_CHAR_LIMIT)}…`
          : bodyText;

      return (
        <div
          className="mt-2.5 overflow-hidden rounded-lg border"
          style={{
            backgroundColor: "var(--bg-canvas)",
            borderColor: "var(--border-hairline)",
          }}
        >
          <div
            className="flex items-center justify-between gap-2 border-b px-2.5 py-1 font-mono text-[11px]"
            style={{
              borderColor: "var(--border-hairline)",
              color: "var(--text-secondary)",
            }}
          >
            <span className="truncate">{filePath}</span>
            {isLong && (
              <Button
                type="button"
                onClick={onToggleExpand}
                className="shrink-0 font-sans text-[11px] underline-offset-2 hover:underline"
                style={{ color: "var(--text-muted)" }}
              >
                {expanded ? t("approvalCollapseArgs") : t("approvalShowFullArgs")}
              </Button>
            )}
          </div>
          {shownText.length > 0 && (
            <pre
              className="thin-scroll max-h-48 overflow-auto whitespace-pre-wrap break-words px-2.5 py-2 font-mono text-[11.5px] leading-relaxed"
              style={{ color: "var(--text-secondary)" }}
            >
              {shownText}
            </pre>
          )}
        </div>
      );
    }
  }

  const fullText = formatJson(item.arguments);
  const isLong = fullText.length > PREVIEW_CHAR_LIMIT;
  const shown =
    isLong && !expanded
      ? `${fullText.slice(0, PREVIEW_CHAR_LIMIT)}\n…`
      : fullText;

  return (
    <div
      className="mt-2.5 overflow-hidden rounded-lg border"
      style={{
        backgroundColor: "var(--bg-canvas)",
        borderColor: "var(--border-hairline)",
      }}
    >
      <pre
        className="thin-scroll max-h-48 overflow-auto whitespace-pre-wrap break-words px-2.5 py-2 font-mono text-[11.5px] leading-relaxed"
        style={{ color: "var(--text-secondary)" }}
      >
        {shown}
      </pre>
      {isLong && (
        <div
          className="flex justify-end border-t px-2.5 py-1"
          style={{ borderColor: "var(--border-hairline)" }}
        >
          <Button
            type="button"
            onClick={onToggleExpand}
            className="text-[11px] underline-offset-2 hover:underline"
            style={{ color: "var(--text-muted)" }}
          >
            {expanded ? t("approvalCollapseArgs") : t("approvalShowFullArgs")}
          </Button>
        </div>
      )}
    </div>
  );
}

interface ApprovalCardProps {
  item: PendingApproval;
  onResolve: (approvalId: string, decision: ApprovalDecision) => Promise<void>;
  /** Inline mode renders inside a message thread tool step with lighter elevation. */
  inline?: boolean;
}

export const ApprovalCard = memo(function ApprovalCard({
  item,
  onResolve,
  inline = false,
}: ApprovalCardProps) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [isExpanded, setIsExpanded] = useState(false);
  const [isReasonOpen, setIsReasonOpen] = useState(false);
  const [denyReason, setDenyReason] = useState("");

  const prefix = item.suggested_command_prefix;
  const isBuiltin = item.tool_source === "builtin";
  const mcpServer = item.tool_source.startsWith("mcp:")
    ? item.tool_source.slice(4)
    : null;
  const mcpServerPattern = mcpServer ? `mcp__${mcpServer}__*` : null;

  const submit = async (decision: ApprovalDecision) => {
    setBusy(true);
    try {
      await onResolve(item.approval_id, decision);
    } finally {
      setBusy(false);
    }
  };

  const actionLabel =
    item.tool_name === "exec"
      ? t("approvalActionExec")
      : item.tool_name === "write"
        ? t("approvalActionWrite")
        : item.tool_name === "edit"
          ? t("approvalActionEdit")
          : !isBuiltin
            ? t("approvalActionMcp")
            : t("approvalRequestedTitle");

  const HeaderIcon =
    item.tool_name === "exec"
      ? Terminal
      : item.tool_name === "write"
        ? FilePlus2
        : item.tool_name === "edit"
          ? FilePenLine
          : !isBuiltin
            ? Plug
            : ShieldAlert;

  const handleDenyKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter" && !busy) {
      event.preventDefault();
      void submit({
        decision: "deny",
        reason: denyReason.trim() || undefined,
      });
    }
  };

  return (
    <div
      className={`rounded-xl border px-3.5 py-3 ${inline ? "shadow-sm" : "shadow-md"}`}
      style={{
        backgroundColor: "var(--bg-surface)",
        borderColor: "var(--border-strong)",
      }}
    >
      {/* Header: clear action + tool name + optional external source */}
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <HeaderIcon
            className="h-4 w-4 shrink-0"
            style={{ color: "var(--accent-warm)" }}
          />
          <span
            className="truncate text-[13px] font-semibold"
            style={{ color: "var(--text-primary)" }}
          >
            {actionLabel}
          </span>
          <code
            className="truncate rounded px-1.5 py-0.5 font-mono text-[11.5px]"
            style={{
              backgroundColor: "var(--bg-subtle)",
              color: "var(--text-secondary)",
            }}
          >
            {item.tool_name}
          </code>
        </div>
        {!isBuiltin && (
          <span
            className="shrink-0 font-mono text-[11px]"
            style={{ color: "var(--text-muted)" }}
          >
            {item.tool_source}
          </span>
        )}
      </div>

      {/* Smart per-tool payload preview */}
      <ApprovalPayloadView
        item={item}
        expanded={isExpanded}
        onToggleExpand={() => setIsExpanded((prev) => !prev)}
      />

      {/* Optional collapsible deny reason */}
      <AnimatePresence initial={false}>
        {isReasonOpen && (
          <motion.div
            key="deny-reason"
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: "auto", opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={{ duration: 0.16, ease: [0.22, 1, 0.36, 1] }}
            className="overflow-hidden"
          >
            <div className="pt-2">
              <input
                type="text"
                value={denyReason}
                onChange={(e) => setDenyReason(e.target.value)}
                onKeyDown={handleDenyKeyDown}
                placeholder={t("approvalDenyReasonPlaceholder")}
                disabled={busy}
                className="h-8 w-full rounded-lg border px-2.5 text-[12px] outline-none placeholder:text-[var(--text-muted)] focus:border-[var(--accent-warm)]"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-strong)",
                  color: "var(--text-primary)",
                }}
              />
            </div>
          </motion.div>
        )}
      </AnimatePresence>

      {/* Clean footer: optional reason toggle on left, Deny + Split Allow on right */}
      <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2">
        <Button
          type="button"
          disabled={busy}
          onClick={() => setIsReasonOpen((prev) => !prev)}
          className="inline-flex h-7 items-center gap-1 rounded-lg px-2 text-[11.5px] transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
          style={{
            color: isReasonOpen ? "var(--text-primary)" : "var(--text-muted)",
          }}
        >
          <MessageSquare className="h-3.5 w-3.5" />
          <span>{t("approvalAddDenyReason")}</span>
        </Button>

        <div className="flex items-center gap-1.5">
          <Button
            type="button"
            disabled={busy}
            onClick={() =>
              void submit({
                decision: "deny",
                reason: denyReason.trim() || undefined,
              })
            }
            className="inline-flex h-8 items-center gap-1 rounded-lg border px-3 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
            style={{
              borderColor: "var(--border-strong)",
              color: "var(--text-secondary)",
            }}
          >
            <X className="h-3.5 w-3.5" />
            <span>{t("approvalDeny")}</span>
          </Button>

          {/* Split primary allow button + Base UI Menu for session/global/prefix scopes */}
          <div
            className="inline-flex h-8 items-stretch overflow-hidden rounded-lg"
            style={{
              backgroundColor: "var(--accent-solid)",
              color: "var(--accent-solid-text)",
            }}
          >
            <Button
              type="button"
              disabled={busy}
              onClick={() => void submit({ decision: "allow_once" })}
              className="inline-flex items-center gap-1 px-3 text-[12px] font-medium transition-opacity hover:opacity-90 disabled:opacity-50"
            >
              <Check className="h-3.5 w-3.5" />
              <span>{t("approvalAllowOnce")}</span>
            </Button>
            <Menu.Root>
              <Menu.Trigger
                disabled={busy}
                aria-label={t("approvalAllowMore")}
                className="inline-flex items-center justify-center border-l border-white/20 px-2 transition-opacity hover:opacity-90 disabled:opacity-50"
              >
                <ChevronDown className="h-3.5 w-3.5" />
              </Menu.Trigger>
              <Menu.Portal>
                <Menu.Positioner
                  side="top"
                  align="end"
                  sideOffset={6}
                  collisionAvoidance={{
                    side: "flip",
                    align: "shift",
                    fallbackAxisSide: "none",
                  }}
                  className="z-[90]"
                >
                  <Menu.Popup className="popover-surface min-w-[200px] rounded-xl p-1 outline-none">
                    {prefix && (
                      <>
                        <Menu.Item
                          onClick={() =>
                            void submit({
                              decision: "allow_session",
                              command_prefix: prefix,
                            })
                          }
                          className="flex cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 text-[12px] outline-none data-[highlighted]:bg-[var(--bg-hover)]"
                          style={{ color: "var(--text-primary)" }}
                        >
                          <Layers className="h-3.5 w-3.5 shrink-0 opacity-75" />
                          <span className="truncate">
                            {t("approvalAllowSessionPrefix", { prefix })}
                          </span>
                        </Menu.Item>
                        <Menu.Item
                          onClick={() =>
                            void submit({
                              decision: "allow_global",
                              command_prefix: prefix,
                            })
                          }
                          className="flex cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 text-[12px] outline-none data-[highlighted]:bg-[var(--bg-hover)]"
                          style={{ color: "var(--text-primary)" }}
                        >
                          <Globe className="h-3.5 w-3.5 shrink-0 opacity-75" />
                          <span className="truncate">
                            {t("approvalAllowGlobalPrefix", { prefix })}
                          </span>
                        </Menu.Item>
                        <Menu.Separator
                          className="my-1 h-px"
                          style={{
                            backgroundColor: "var(--border-hairline)",
                          }}
                        />
                      </>
                    )}
                    <Menu.Item
                      onClick={() => void submit({ decision: "allow_session" })}
                      className="flex cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 text-[12px] outline-none data-[highlighted]:bg-[var(--bg-hover)]"
                      style={{ color: "var(--text-primary)" }}
                    >
                      <Layers className="h-3.5 w-3.5 shrink-0 opacity-75" />
                      <span className="truncate">
                        {item.tool_name === "exec"
                          ? t("approvalAllowSessionExecAll")
                          : t("approvalAllowSessionTool", {
                              tool: item.tool_name,
                            })}
                      </span>
                    </Menu.Item>
                    <Menu.Item
                      onClick={() => void submit({ decision: "allow_global" })}
                      className="flex cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 text-[12px] outline-none data-[highlighted]:bg-[var(--bg-hover)]"
                      style={{ color: "var(--text-primary)" }}
                    >
                      <Globe className="h-3.5 w-3.5 shrink-0 opacity-75" />
                      <span className="truncate">
                        {item.tool_name === "exec"
                          ? t("approvalAllowGlobalExecAll")
                          : t("approvalAllowGlobalTool", {
                              tool: item.tool_name,
                            })}
                      </span>
                    </Menu.Item>
                    {mcpServer && mcpServerPattern && (
                      <>
                        <Menu.Separator
                          className="my-1 h-px"
                          style={{
                            backgroundColor: "var(--border-hairline)",
                          }}
                        />
                        <Menu.Item
                          onClick={() =>
                            void submit({
                              decision: "allow_session",
                              tool_pattern: mcpServerPattern,
                            })
                          }
                          className="flex cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 text-[12px] outline-none data-[highlighted]:bg-[var(--bg-hover)]"
                          style={{ color: "var(--text-primary)" }}
                        >
                          <Plug className="h-3.5 w-3.5 shrink-0 opacity-75" />
                          <span className="truncate">
                            {t("approvalAllowSessionMcpServer", {
                              server: mcpServer,
                            })}
                          </span>
                        </Menu.Item>
                        <Menu.Item
                          onClick={() =>
                            void submit({
                              decision: "allow_global",
                              tool_pattern: mcpServerPattern,
                            })
                          }
                          className="flex cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 text-[12px] outline-none data-[highlighted]:bg-[var(--bg-hover)]"
                          style={{ color: "var(--text-primary)" }}
                        >
                          <Globe className="h-3.5 w-3.5 shrink-0 opacity-75" />
                          <span className="truncate">
                            {t("approvalAllowGlobalMcpServer", {
                              server: mcpServer,
                            })}
                          </span>
                        </Menu.Item>
                      </>
                    )}
                  </Menu.Popup>
                </Menu.Positioner>
              </Menu.Portal>
            </Menu.Root>
          </div>
        </div>
      </div>
    </div>
  );
});

export const ApprovalBanner = memo(function ApprovalBanner({
  approvals,
  onResolve,
}: ApprovalBannerProps) {
  return (
    <div className="thin-scroll mx-auto max-h-[50vh] w-full max-w-[var(--chat-max-w,760px)] space-y-2 overflow-y-auto px-4">
      <AnimatePresence initial={false}>
        {approvals.map((item) => (
          <motion.div
            key={item.approval_id}
            initial={{ height: 0, opacity: 0, y: 6 }}
            animate={{ height: "auto", opacity: 1, y: 0 }}
            exit={{ height: 0, opacity: 0, y: 6 }}
            transition={{ duration: 0.2, ease: [0.22, 1, 0.36, 1] }}
            className="overflow-hidden"
          >
            <ApprovalCard item={item} onResolve={onResolve} />
          </motion.div>
        ))}
      </AnimatePresence>
    </div>
  );
});
