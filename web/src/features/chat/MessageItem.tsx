import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Collapsible } from "@base-ui/react/collapsible";
import { motion } from "motion/react";
import {
  AlertCircle,
  Brain,
  CheckCircle2,
  ChevronDown,
  Loader2,
  Wrench,
} from "lucide-react";
import type { Message } from "../../api/types";
import { MarkdownRenderer } from "../../components/ui/MarkdownRenderer";
import { ScrollPane } from "../../components/ui/ScrollPane";
import type { AssistantStepItem, AssistantTurnGroup } from "./groupMessages";

function ReasoningStep({ text }: { text: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);

  return (
    <Collapsible.Root
      className="timeline-step"
      data-open={open}
      open={open}
      onOpenChange={setOpen}
    >
      <span className="timeline-rail-top" aria-hidden="true" />
      <span className="timeline-rail-bottom" aria-hidden="true" />
      <span
        className="absolute left-[2.5px] top-[7px] h-[6px] w-[6px] rounded-full"
        style={{ background: "var(--text-muted)" }}
        aria-hidden="true"
      />
      <Collapsible.Trigger
        type="button"
        className="inline-flex items-center gap-1.5 rounded-md py-0.5 pr-1.5 text-[12px] font-medium transition-colors hover:text-[var(--text-primary)]"
        style={{ color: "var(--text-muted)" }}
      >
        <Brain className="h-3.5 w-3.5 shrink-0 opacity-80" />
        <span>{t("reasoning")}</span>
        <ChevronDown
          className="h-3 w-3 shrink-0 transition-transform duration-150"
          style={{ transform: open ? "rotate(180deg)" : "rotate(0deg)" }}
        />
      </Collapsible.Trigger>

      <Collapsible.Panel className="h-[var(--collapsible-panel-height)] overflow-hidden transition-[height,opacity] duration-200 ease-out data-[ending-style]:h-0 data-[ending-style]:opacity-0 data-[starting-style]:h-0 data-[starting-style]:opacity-0">
        <div
          className="mt-1 whitespace-pre-wrap break-words py-0.5 text-[12.5px] leading-relaxed"
          style={{ color: "var(--text-secondary)" }}
        >
          {text}
        </div>
      </Collapsible.Panel>
    </Collapsible.Root>
  );
}

function ToolStep({
  item,
}: {
  item: Extract<AssistantStepItem, { kind: "tool" }>;
}) {
  const [open, setOpen] = useState(false);
  const hasResult = item.result !== undefined;
  const isError = item.result?.is_error ?? false;

  const hasArgs =
    item.arguments !== undefined &&
    !(
      typeof item.arguments === "object" &&
      item.arguments !== null &&
      !Array.isArray(item.arguments) &&
      Object.keys(item.arguments as Record<string, unknown>).length === 0
    );

  return (
    <Collapsible.Root
      className="timeline-step"
      data-open={open}
      open={open}
      onOpenChange={setOpen}
    >
      <span className="timeline-rail-top" aria-hidden="true" />
      <span className="timeline-rail-bottom" aria-hidden="true" />
      <span
        className="absolute left-[2.5px] top-[7px] h-[6px] w-[6px] rounded-full"
        style={{
          background: isError
            ? "#dc2626"
            : hasResult
              ? "var(--status-run)"
              : "var(--accent-warm)",
        }}
        aria-hidden="true"
      />
      <Collapsible.Trigger
        type="button"
        className="inline-flex max-w-full items-center gap-1.5 rounded-md py-0.5 pr-1.5 text-[12px] transition-colors hover:text-[var(--text-primary)]"
        style={{ color: "var(--text-secondary)" }}
      >
        <Wrench
          className="h-3 w-3 shrink-0"
          style={{ color: "var(--accent-warm)" }}
        />
        <span className="truncate font-mono text-[11.5px] font-medium">
          {item.name}
        </span>
        {hasResult ? (
          isError ? (
            <AlertCircle
              className="h-3.5 w-3.5 shrink-0"
              style={{ color: "#dc2626" }}
            />
          ) : (
            <CheckCircle2
              className="h-3.5 w-3.5 shrink-0"
              style={{ color: "var(--status-run)" }}
            />
          )
        ) : (
          <Loader2
            className="h-3 w-3 shrink-0 animate-spin"
            style={{ color: "var(--text-muted)" }}
          />
        )}
        <ChevronDown
          className="h-3 w-3 shrink-0 opacity-70 transition-transform duration-150"
          style={{ transform: open ? "rotate(180deg)" : "rotate(0deg)" }}
        />
      </Collapsible.Trigger>

      <Collapsible.Panel className="h-[var(--collapsible-panel-height)] overflow-hidden transition-[height,opacity] duration-200 ease-out data-[ending-style]:h-0 data-[ending-style]:opacity-0 data-[starting-style]:h-0 data-[starting-style]:opacity-0">
        <div
          className="mt-1.5 space-y-2 rounded-xl border p-2.5 text-[11.5px]"
          style={{
            borderColor: "var(--border-hairline)",
            background: "var(--bg-subtle)",
          }}
        >
              {hasArgs && (
                <div className="space-y-1">
                  <div
                    className="text-[10.5px] font-medium uppercase tracking-wider"
                    style={{ color: "var(--text-muted)" }}
                  >
                    Input
                  </div>
                  <ScrollPane
                    orientation="horizontal"
                    viewportClassName="overflow-x-auto"
                  >
                    <pre className="m-0 whitespace-pre-wrap break-words font-mono text-[11px] text-[var(--text-secondary)]">
                      {JSON.stringify(item.arguments, null, 2)}
                    </pre>
                  </ScrollPane>
                </div>
              )}
              {item.result && (
                <div
                  className={`space-y-1 ${hasArgs ? "border-t pt-2" : ""}`}
                  style={{ borderColor: "var(--border-hairline)" }}
                >
                  <div
                    className="text-[10.5px] font-medium uppercase tracking-wider"
                    style={{
                      color: isError ? "#dc2626" : "var(--text-muted)",
                    }}
                  >
                    {isError ? "Error" : "Output"}
                  </div>
                  <ScrollPane
                    orientation="horizontal"
                    viewportClassName="overflow-x-auto"
                  >
                    <pre className="m-0 whitespace-pre-wrap break-words font-mono text-[11px] text-[var(--text-secondary)]">
                      {item.result.content}
                    </pre>
                  </ScrollPane>
                </div>
              )}
        </div>
      </Collapsible.Panel>
    </Collapsible.Root>
  );
}

export function UserMessageItem({ message }: { message: Message }) {
  return (
    <motion.div
      initial={{ opacity: 0, y: 6 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
      className="flex justify-end"
    >
      <div
        className="max-w-[82%] rounded-2xl border px-4 py-2.5"
        style={{
          borderColor: "var(--border-hairline)",
          background: "var(--bg-subtle)",
        }}
      >
        {message.parts.map((part, index) =>
          part.type === "text" ? (
            <div
              key={index}
              className="whitespace-pre-wrap break-words text-[14.5px] leading-relaxed text-[var(--text-primary)]"
            >
              {part.text}
            </div>
          ) : null,
        )}
      </div>
    </motion.div>
  );
}

export function AssistantTurnItem({ group }: { group: AssistantTurnGroup }) {
  const { lastUsage, totalTokens, stepCount } = group;

  return (
    <motion.div
      initial={{ opacity: 0, y: 6 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
      className="flex flex-col gap-2"
    >
      <div className="space-y-1">
        {group.items.map((item, index) => {
          switch (item.kind) {
            case "reasoning":
              return <ReasoningStep key={`r-${index}`} text={item.text} />;
            case "tool":
              return (
                <ToolStep key={`t-${item.call_id}-${index}`} item={item} />
              );
            case "text":
              return (
                <div key={`p-${index}`} className="pt-1">
                  <MarkdownRenderer content={item.text} />
                </div>
              );
          }
        })}
      </div>

      {lastUsage && (
        <div
          className="pt-0.5 font-mono text-[11px] tabular-nums select-none"
          style={{ color: "var(--text-muted)" }}
        >
          {lastUsage.prompt_tokens.toLocaleString()} in ·{" "}
          {lastUsage.completion_tokens.toLocaleString()} out ·{" "}
          {stepCount > 1
            ? `${lastUsage.total_tokens.toLocaleString()} ctx · ${totalTokens.toLocaleString()} total (${stepCount} steps)`
            : `${lastUsage.total_tokens.toLocaleString()} tokens`}
        </div>
      )}
    </motion.div>
  );
}
