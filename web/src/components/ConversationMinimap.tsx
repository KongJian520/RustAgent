import {
  memo,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { Button } from "@base-ui/react/button";
import type { Message } from "../api/types";

export interface ConversationTurn {
  id: string;
  index: number;
  prompt: string;
  replyPreview: string;
}

function collapseWhitespace(raw: string): string {
  return raw.replace(/\s+/g, " ").trim();
}

function messageText(message: Message): string {
  return (message.parts ?? [])
    .filter(
      (part): part is { type: "text"; text: string } =>
        part.type === "text" && Boolean(part.text.trim()),
    )
    .map((part) => part.text)
    .join("\n");
}

function extractAssistantPreview(message: Message, t: TFunction): string {
  const source = messageText(message).trim();
  if (source) return source.slice(0, 480);

  const toolNames = (message.parts ?? [])
    .filter(
      (part): part is { type: "tool_call"; call_id: string; name: string; arguments: unknown } =>
        part.type === "tool_call",
    )
    .map((part) => part.name);
  if (toolNames.length > 0) {
    const tools = toolNames
      .slice(0, 3)
      .map((name) => `\`${name}\``)
      .join(t("toolListSeparator"));
    return t("calledTools", { total: toolNames.length, tools });
  }

  const reasoning = (message.parts ?? [])
    .filter(
      (part): part is { type: "reasoning"; text: string } =>
        part.type === "reasoning",
    )
    .map((part) => part.text)
    .join("\n")
    .trim();
  if (reasoning) return reasoning.slice(0, 320);
  return "";
}

function renderCompactInline(text: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  const pattern =
    /(`[^`\n]+`|\*\*[^*\n]+\*\*|__[^_\n]+__|~~[^~\n]+~~|\[([^\]\n]+)\]\(([^)\n]+)\)|\*[^*\n]+\*)/g;
  let lastIndex = 0;
  let key = 0;

  for (
    let match = pattern.exec(text);
    match !== null;
    match = pattern.exec(text)
  ) {
    if (match.index > lastIndex) {
      nodes.push(text.slice(lastIndex, match.index));
    }
    const token = match[0];
    if (token.startsWith("`") && token.endsWith("`")) {
      nodes.push(
        <code
          key={key++}
          className="rounded px-1 py-[0.5px] font-mono text-[11px]"
          style={{ background: "var(--bg-subtle)", color: "var(--text-primary)" }}
        >
          {token.slice(1, -1)}
        </code>,
      );
    } else if (
      (token.startsWith("**") && token.endsWith("**")) ||
      (token.startsWith("__") && token.endsWith("__"))
    ) {
      nodes.push(
        <strong
          key={key++}
          className="font-semibold"
          style={{ color: "var(--text-primary)" }}
        >
          {token.slice(2, -2)}
        </strong>,
      );
    } else if (token.startsWith("~~") && token.endsWith("~~")) {
      nodes.push(
        <del key={key++} className="opacity-70">
          {token.slice(2, -2)}
        </del>,
      );
    } else if (token.startsWith("[") && match[2]) {
      nodes.push(
        <span
          key={key++}
          className="underline decoration-dotted underline-offset-2"
        >
          {match[2]}
        </span>,
      );
    } else if (token.startsWith("*") && token.endsWith("*")) {
      nodes.push(
        <em key={key++} className="italic">
          {token.slice(1, -1)}
        </em>,
      );
    } else {
      nodes.push(token);
    }
    lastIndex = pattern.lastIndex;
  }

  if (lastIndex < text.length) {
    nodes.push(text.slice(lastIndex));
  }
  return nodes;
}

const TABLE_SEP_RE = /^\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)+\|?$/;

function splitTableRow(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  return trimmed.split("|").map((cell) => cell.trim());
}

function CompactMarkdownPreview({ content }: { content: string }) {
  const { t } = useTranslation();
  const blocks = useMemo(() => {
    const rawLines = content.replace(/\r\n/g, "\n").split("\n");
    const items: ReactNode[] = [];
    let inFence = false;

    for (let i = 0; i < rawLines.length && items.length < 6; i++) {
      const line = rawLines[i].trim();
      if (!line) continue;

      if (line.startsWith("```")) {
        if (!inFence) {
          inFence = true;
          const lang = line.slice(3).trim();
          items.push(
            <div key={`code-${i}`} className="inline-flex items-center">
              <span
                className="rounded px-1.5 py-0.5 font-mono text-[10.5px]"
                style={{
                  background: "var(--bg-subtle)",
                  color: "var(--text-muted)",
                }}
              >
                {lang
                  ? t("codeBlockWithLang", { lang })
                  : t("codeBlock")}
              </span>
            </div>,
          );
        } else {
          inFence = false;
        }
        continue;
      }
      if (inFence) continue;

      // GFM table block: header row + separator row + up to 3 preview body rows.
      const nextLine = rawLines[i + 1]?.trim() ?? "";
      if (line.includes("|") && TABLE_SEP_RE.test(nextLine)) {
        const headers = splitTableRow(line).map((text, col) => ({
          id: `h-${i}-${col}`,
          text,
        }));
        const rows: Array<{
          id: string;
          cells: Array<{ id: string; text: string }>;
        }> = [];
        let j = i + 2;
        while (j < rawLines.length && rawLines[j].trim().includes("|")) {
          if (rows.length < 3) {
            const rawCells = splitTableRow(rawLines[j]);
            rows.push({
              id: `r-${i}-${j}`,
              cells: headers.map((header, col) => ({
                id: `${header.id}-${j}`,
                text: rawCells[col] ?? "",
              })),
            });
          }
          j++;
        }
        items.push(
          <div
            key={`tbl-${i}`}
            className="overflow-hidden rounded-md border text-[11px]"
            style={{ borderColor: "var(--border-hairline)" }}
          >
            <table className="w-full table-fixed border-collapse">
              <thead>
                <tr style={{ background: "var(--bg-subtle)" }}>
                  {headers.map((header) => (
                    <th
                      key={header.id}
                      className="truncate px-1.5 py-0.5 text-left font-medium"
                      style={{ color: "var(--text-primary)" }}
                    >
                      {renderCompactInline(header.text)}
                    </th>
                  ))}
                </tr>
              </thead>
              {rows.length > 0 && (
                <tbody>
                  {rows.map((row) => (
                    <tr
                      key={row.id}
                      className="border-t"
                      style={{ borderColor: "var(--border-hairline)" }}
                    >
                      {row.cells.map((cell) => (
                        <td
                          key={cell.id}
                          className="truncate px-1.5 py-0.5"
                          style={{ color: "var(--text-secondary)" }}
                        >
                          {renderCompactInline(cell.text)}
                        </td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              )}
            </table>
          </div>,
        );
        i = j - 1;
        continue;
      }

      if (/^([-*_])\1{2,}$/.test(line)) continue;

      const headingMatch = line.match(/^#{1,6}\s+(.+)$/);
      if (headingMatch) {
        items.push(
          <div
            key={`h-${i}`}
            className="font-semibold leading-snug"
            style={{ color: "var(--text-primary)" }}
          >
            {renderCompactInline(headingMatch[1])}
          </div>,
        );
        continue;
      }

      const ulMatch = line.match(/^[-*+]\s+(.+)$/);
      if (ulMatch) {
        items.push(
          <div key={`ul-${i}`} className="flex items-start gap-1.5">
            <span className="shrink-0 opacity-60" aria-hidden="true">
              •
            </span>
            <span className="min-w-0 flex-1">
              {renderCompactInline(ulMatch[1])}
            </span>
          </div>,
        );
        continue;
      }

      const olMatch = line.match(/^(\d+)\.\s+(.+)$/);
      if (olMatch) {
        items.push(
          <div key={`ol-${i}`} className="flex items-start gap-1.5">
            <span className="shrink-0 font-mono text-[11px] opacity-65">
              {olMatch[1]}.
            </span>
            <span className="min-w-0 flex-1">
              {renderCompactInline(olMatch[2])}
            </span>
          </div>,
        );
        continue;
      }

      const quoteMatch = line.match(/^>\s?(.*)$/);
      if (quoteMatch) {
        items.push(
          <div
            key={`q-${i}`}
            className="border-l-2 pl-2 opacity-85"
            style={{ borderColor: "var(--border-strong)" }}
          >
            {renderCompactInline(quoteMatch[1])}
          </div>,
        );
        continue;
      }

      items.push(<div key={`p-${i}`}>{renderCompactInline(line)}</div>);
    }

    return items;
  }, [content, t]);

  const shouldFade = content.length > 85 || blocks.length >= 4;

  return (
    <div
      className="mt-1.5 max-h-[104px] space-y-1 overflow-hidden break-words text-[12px] leading-[1.52]"
      style={{
        color: "var(--text-secondary)",
        ...(shouldFade
          ? {
              WebkitMaskImage:
                "linear-gradient(to bottom, #000 68%, transparent 100%)",
              maskImage: "linear-gradient(to bottom, #000 68%, transparent 100%)",
            }
          : {}),
      }}
    >
      {blocks}
    </div>
  );
}

/**
 * Builds one minimap turn per user message. Everything until the next user
 * message (assistant steps, tool results) belongs to that turn's reply preview.
 */
export function buildTurns(
  messages: Message[],
  t: TFunction,
): ConversationTurn[] {
  const turns: ConversationTurn[] = [];
  let turnIndex = 0;

  for (let i = 0; i < messages.length; i++) {
    const message = messages[i];
    if (message.role !== "user") continue;

    const prompt =
      collapseWhitespace(messageText(message)) ||
      t("turnPromptFallback", { index: turnIndex + 1 });

    const assistantParts: string[] = [];
    for (
      let j = i + 1;
      j < messages.length && messages[j].role !== "user";
      j++
    ) {
      if (messages[j].role !== "assistant") continue;
      const snippet = extractAssistantPreview(messages[j], t);
      if (snippet) assistantParts.push(snippet);
    }

    turns.push({
      id: `turn-${turnIndex}`,
      index: turnIndex,
      prompt,
      replyPreview:
        assistantParts.join("\n") || t("waitingForReply"),
    });
    turnIndex++;
  }

  return turns;
}

interface ConversationMinimapProps {
  messages: Message[];
  viewportEl: HTMLDivElement | null;
  /** Controlled active turn id provided by a virtualized message list. */
  activeTurnId?: string | null;
  /** Custom jump handler for virtualized lists where off-screen turns are unmounted. */
  onJumpToTurn?: (turnId: string, behavior: ScrollBehavior) => void;
}

export const ConversationMinimap = memo(function ConversationMinimap({
  messages,
  viewportEl,
  activeTurnId: controlledActiveTurnId,
  onJumpToTurn,
}: ConversationMinimapProps) {
  const { t } = useTranslation();
  const turns = useMemo(() => buildTurns(messages, t), [messages, t]);
  const turnsKey = useMemo(() => turns.map((turn) => turn.id).join("|"), [turns]);

  const isControlled = controlledActiveTurnId !== undefined;
  const [uncontrolledActiveTurnId, setUncontrolledActiveTurnId] = useState<
    string | null
  >(null);
  const activeTurnId = isControlled
    ? controlledActiveTurnId
    : uncontrolledActiveTurnId;
  const [hoveredIndex, setHoveredIndex] = useState<number | null>(null);
  const [cardCenterY, setCardCenterY] = useState<number>(0);
  const [isDragging, setIsDragging] = useState(false);

  const railRef = useRef<HTMLDivElement | null>(null);
  const tickRefs = useRef<Array<HTMLElement | null>>([]);
  const leaveTimerRef = useRef<number>(0);

  // Keep uncontrolled activeTurnId valid when switching sessions or appending new turns.
  useEffect(() => {
    if (isControlled) return;
    if (turns.length === 0) {
      setUncontrolledActiveTurnId(null);
      return;
    }
    setUncontrolledActiveTurnId((previous) => {
      if (previous && turns.some((turn) => turn.id === previous)) {
        return previous;
      }
      return turns[turns.length - 1].id;
    });
  }, [isControlled, turns]);

  // Track the turn in the upper viewport band via IntersectionObserver + scroll fallback
  // when not driven by a virtualized list.
  useEffect(() => {
    void turnsKey;
    if (isControlled || !viewportEl || turns.length < 2) return;

    const findElements = () =>
      Array.from(viewportEl.querySelectorAll<HTMLElement>("[data-turn-id]"));

    const computeActiveFromGeometry = () => {
      const elements = findElements();
      if (elements.length === 0) return;
      const viewportRect = viewportEl.getBoundingClientRect();
      const anchorY = viewportRect.top + Math.min(140, viewportRect.height * 0.25);

      // When scrolled near the bottom, highlight the last turn.
      if (
        viewportEl.scrollHeight -
          viewportEl.scrollTop -
          viewportEl.clientHeight <
        28
      ) {
        const lastId = elements[elements.length - 1].dataset.turnId ?? null;
        if (lastId) setUncontrolledActiveTurnId(lastId);
        return;
      }

      let bestId = elements[0].dataset.turnId ?? null;
      for (const element of elements) {
        const top = element.getBoundingClientRect().top;
        if (top <= anchorY) {
          bestId = element.dataset.turnId ?? bestId;
        } else {
          break;
        }
      }
      if (bestId) setUncontrolledActiveTurnId(bestId);
    };

    const elements = findElements();
    const observer = new IntersectionObserver(
      () => {
        computeActiveFromGeometry();
      },
      {
        root: viewportEl,
        rootMargin: "-10% 0px -65% 0px",
        threshold: 0,
      },
    );

    for (const element of elements) {
      observer.observe(element);
    }

    // rAF-throttled scroll fallback keeps tall replies accurate.
    let rafId = 0;
    const onScroll = () => {
      if (rafId) return;
      rafId = window.requestAnimationFrame(() => {
        rafId = 0;
        computeActiveFromGeometry();
      });
    };
    viewportEl.addEventListener("scroll", onScroll, { passive: true });
    computeActiveFromGeometry();

    return () => {
      observer.disconnect();
      viewportEl.removeEventListener("scroll", onScroll);
      if (rafId) window.cancelAnimationFrame(rafId);
    };
  }, [isControlled, viewportEl, turnsKey, turns.length]);

  useEffect(() => {
    return () => {
      if (leaveTimerRef.current) window.clearTimeout(leaveTimerRef.current);
    };
  }, []);

  const updateHovered = useCallback((index: number) => {
    if (leaveTimerRef.current) {
      window.clearTimeout(leaveTimerRef.current);
      leaveTimerRef.current = 0;
    }
    setHoveredIndex(index);
    const button = tickRefs.current[index];
    const rail = railRef.current;
    if (button && rail) {
      const buttonRect = button.getBoundingClientRect();
      const railRect = rail.getBoundingClientRect();
      setCardCenterY(buttonRect.top - railRect.top + buttonRect.height / 2);
    }
  }, []);

  const scheduleHide = useCallback(() => {
    if (isDragging) return;
    if (leaveTimerRef.current) window.clearTimeout(leaveTimerRef.current);
    leaveTimerRef.current = window.setTimeout(() => {
      leaveTimerRef.current = 0;
      setHoveredIndex(null);
    }, 90);
  }, [isDragging]);

  const scrollToTurn = useCallback(
    (turnId: string, behavior: ScrollBehavior = "smooth") => {
      if (onJumpToTurn) {
        onJumpToTurn(turnId, behavior);
        return;
      }
      if (!viewportEl) return;
      const target = viewportEl.querySelector<HTMLElement>(
        `[data-turn-id="${CSS.escape(turnId)}"]`,
      );
      if (!target) return;
      setUncontrolledActiveTurnId(turnId);
      target.scrollIntoView({ behavior, block: "start" });
    },
    [onJumpToTurn, viewportEl],
  );

  const indexFromClientY = useCallback(
    (clientY: number): number | null => {
      const rail = railRef.current;
      if (!rail || turns.length === 0) return null;
      const rect = rail.getBoundingClientRect();
      const ratio = (clientY - rect.top) / Math.max(rect.height, 1);
      const index = Math.floor(ratio * turns.length);
      return Math.max(0, Math.min(turns.length - 1, index));
    },
    [turns.length],
  );

  if (turns.length < 2) return null;

  const activeIndex = turns.findIndex((turn) => turn.id === activeTurnId);
  const hoveredTurn =
    hoveredIndex !== null ? (turns[hoveredIndex] ?? null) : null;

  return (
    <div className="absolute left-2.5 top-1/2 z-30 hidden -translate-y-1/2 select-none items-center md:flex">
      <nav
        ref={railRef}
        aria-label={t("conversationNavigation")}
        onMouseLeave={scheduleHide}
        className="relative flex max-h-[62vh] flex-col items-start overflow-y-auto py-1"
        style={{ scrollbarWidth: "none" }}
        onPointerDown={(event) => {
          if (event.button !== 0) return;
          const index = indexFromClientY(event.clientY);
          if (index === null) return;
          event.currentTarget.setPointerCapture(event.pointerId);
          setIsDragging(true);
          updateHovered(index);
          scrollToTurn(turns[index].id, "smooth");
        }}
        onPointerMove={(event) => {
          if (!isDragging) return;
          const index = indexFromClientY(event.clientY);
          if (index === null || index === hoveredIndex) return;
          updateHovered(index);
          scrollToTurn(turns[index].id, "auto");
        }}
        onPointerUp={(event) => {
          if (!isDragging) return;
          if (event.currentTarget.hasPointerCapture(event.pointerId)) {
            event.currentTarget.releasePointerCapture(event.pointerId);
          }
          setIsDragging(false);
          const rect = event.currentTarget.getBoundingClientRect();
          const inside =
            event.clientX >= rect.left &&
            event.clientX <= rect.right &&
            event.clientY >= rect.top &&
            event.clientY <= rect.bottom;
          if (!inside) setHoveredIndex(null);
        }}
        onPointerCancel={() => {
          setIsDragging(false);
        }}
      >
        {turns.map((turn, index) => {
          const isActive = turn.id === activeTurnId;
          let widthPx = 10;
          let opacity = 0.34;
          let isStrong = false;

          if (hoveredIndex !== null) {
            const distance = Math.abs(index - hoveredIndex);
            if (distance === 0) {
              widthPx = 24;
              opacity = 1;
              isStrong = true;
            } else if (distance === 1) {
              widthPx = 17;
              opacity = 0.6;
              isStrong = true;
            } else if (distance === 2) {
              widthPx = 13;
              opacity = 0.45;
            } else if (isActive) {
              widthPx = 15;
              opacity = 0.72;
              isStrong = true;
            }
          } else if (isActive) {
            widthPx = 20;
            opacity = 0.95;
            isStrong = true;
          } else if (activeIndex !== -1 && Math.abs(index - activeIndex) === 1) {
            widthPx = 13;
            opacity = 0.48;
          }

          return (
            <Button
              key={turn.id}
              ref={(element) => {
                tickRefs.current[index] = element;
              }}
              type="button"
              aria-label={t("jumpToTurn", {
                index: index + 1,
                prompt: turn.prompt,
              })}
              onMouseEnter={() => updateHovered(index)}
              onFocus={() => updateHovered(index)}
              onBlur={scheduleHide}
              onClick={() => scrollToTurn(turn.id, "smooth")}
              className="flex w-8 cursor-pointer items-center justify-start rounded-md py-[5px] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--accent-warm)]"
            >
              <span
                className="block h-[2.5px] rounded-full transition-[width,opacity,background-color] duration-150 ease-out"
                style={{
                  width: `${widthPx}px`,
                  opacity,
                  backgroundColor: isStrong
                    ? "var(--text-primary)"
                    : "var(--text-muted)",
                }}
              />
            </Button>
          );
        })}
      </nav>

      {/* Single floating preview card aligned to the hovered tick. */}
      <div
        aria-hidden={!hoveredTurn}
        className="pointer-events-none absolute left-10 top-0 z-40 transition-[opacity,transform] duration-150 ease-out"
        style={{
          opacity: hoveredTurn ? 1 : 0,
          transform: `translate3d(${hoveredTurn ? 0 : -4}px, ${cardCenterY}px, 0) translateY(-50%)`,
          willChange: "transform, opacity",
        }}
      >
        {hoveredTurn && (
          <div className="popover-surface w-[310px] max-w-[56vw] rounded-2xl px-4 py-3">
            <div
              className="line-clamp-1 text-[13.5px] font-semibold leading-snug"
              style={{ color: "var(--text-primary)" }}
            >
              {hoveredTurn.prompt}
            </div>
            <CompactMarkdownPreview content={hoveredTurn.replyPreview} />
          </div>
        )}
      </div>
    </div>
  );
});
