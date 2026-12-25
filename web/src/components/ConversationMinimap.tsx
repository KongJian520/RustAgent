import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { ChatMessageRecord } from "../types/protocol";

export interface ConversationTurn {
  id: string;
  index: number;
  prompt: string;
  replyPreview: string;
}

function collapseWhitespace(raw: string): string {
  return raw.replace(/\s+/g, " ").trim();
}

function extractAssistantPreview(msg?: ChatMessageRecord): string {
  if (!msg) return "";
  const partText = (msg.parts ?? [])
    .filter((p): p is { type: "text"; text: string } => p.type === "text" && Boolean(p.text.trim()))
    .map((p) => p.text)
    .join("\n");
  const source = (partText || msg.text || "").trim();
  if (source) return source.slice(0, 480);
  if (msg.tools && msg.tools.length > 0) {
    return `调用了 ${msg.tools.length} 个工具：${msg.tools.map((t) => `\`${t.name}\``).slice(0, 3).join("、")}`;
  }
  if (msg.reasoning) {
    return msg.reasoning.trim().slice(0, 320);
  }
  return "";
}

function renderCompactInline(text: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  const pattern =
    /(`[^`\n]+`|\*\*[^*\n]+\*\*|__[^_\n]+__|~~[^~\n]+~~|\[([^\]\n]+)\]\(([^)\n]+)\)|\*[^*\n]+\*)/g;
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  let key = 0;

  while ((match = pattern.exec(text)) !== null) {
    if (match.index > lastIndex) {
      nodes.push(text.slice(lastIndex, match.index));
    }
    const token = match[0];
    if (token.startsWith("`") && token.endsWith("`")) {
      nodes.push(
        <code
          key={key++}
          className="font-mono text-[11px] px-1 py-[0.5px] rounded"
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
        <strong key={key++} className="font-semibold" style={{ color: "var(--text-primary)" }}>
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
        <span key={key++} className="underline decoration-dotted underline-offset-2">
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
                className="font-mono text-[10.5px] px-1.5 py-0.5 rounded"
                style={{ background: "var(--bg-subtle)", color: "var(--text-muted)" }}
              >
                {lang ? `${lang} 代码块` : "代码块"}
              </span>
            </div>,
          );
        } else {
          inFence = false;
        }
        continue;
      }
      if (inFence) continue;

      // GFM table block: header row + separator row + up to 3 preview body rows
      const nextLine = rawLines[i + 1]?.trim() ?? "";
      if (line.includes("|") && TABLE_SEP_RE.test(nextLine)) {
        const headers = splitTableRow(line);
        const rows: string[][] = [];
        let j = i + 2;
        while (j < rawLines.length && rawLines[j].trim().includes("|")) {
          if (rows.length < 3) {
            rows.push(splitTableRow(rawLines[j]));
          }
          j++;
        }
        items.push(
          <div
            key={`tbl-${i}`}
            className="rounded-md border overflow-hidden text-[11px]"
            style={{ borderColor: "var(--border-hairline)" }}
          >
            <table className="w-full border-collapse table-fixed">
              <thead>
                <tr style={{ background: "var(--bg-subtle)" }}>
                  {headers.map((h, ci) => (
                    <th
                      key={ci}
                      className="px-1.5 py-0.5 text-left font-medium truncate"
                      style={{ color: "var(--text-primary)" }}
                    >
                      {renderCompactInline(h)}
                    </th>
                  ))}
                </tr>
              </thead>
              {rows.length > 0 && (
                <tbody>
                  {rows.map((row, ri) => (
                    <tr
                      key={ri}
                      className="border-t"
                      style={{ borderColor: "var(--border-hairline)" }}
                    >
                      {headers.map((_, ci) => (
                        <td
                          key={ci}
                          className="px-1.5 py-0.5 truncate"
                          style={{ color: "var(--text-secondary)" }}
                        >
                          {renderCompactInline(row[ci] ?? "")}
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
            <span className="min-w-0 flex-1">{renderCompactInline(ulMatch[1])}</span>
          </div>,
        );
        continue;
      }

      const olMatch = line.match(/^(\d+)\.\s+(.+)$/);
      if (olMatch) {
        items.push(
          <div key={`ol-${i}`} className="flex items-start gap-1.5">
            <span className="shrink-0 font-mono text-[11px] opacity-65">{olMatch[1]}.</span>
            <span className="min-w-0 flex-1">{renderCompactInline(olMatch[2])}</span>
          </div>,
        );
        continue;
      }

      const quoteMatch = line.match(/^>\s?(.*)$/);
      if (quoteMatch) {
        items.push(
          <div
            key={`q-${i}`}
            className="pl-2 border-l-2 opacity-85"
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
  }, [content]);

  const shouldFade = content.length > 85 || blocks.length >= 4;

  return (
    <div
      className="mt-1.5 max-h-[104px] overflow-hidden space-y-1 text-[12px] leading-[1.52] break-words"
      style={{
        color: "var(--text-secondary)",
        ...(shouldFade
          ? {
              WebkitMaskImage: "linear-gradient(to bottom, #000 68%, transparent 100%)",
              maskImage: "linear-gradient(to bottom, #000 68%, transparent 100%)",
            }
          : {}),
      }}
    >
      {blocks}
    </div>
  );
}

function buildTurns(messages: ChatMessageRecord[]): ConversationTurn[] {
  const turns: ConversationTurn[] = [];
  for (let i = 0; i < messages.length; i++) {
    const msg = messages[i];
    if (msg.role !== "user") continue;

    let prompt = collapseWhitespace(msg.text || "");
    if (!prompt && msg.attachments && msg.attachments.length > 0) {
      prompt = `[附件] ${msg.attachments.map((a) => a.name).join("、")}`;
    }
    if (!prompt) prompt = `第 ${turns.length + 1} 轮提问`;

    const assistantParts: string[] = [];
    for (let j = i + 1; j < messages.length && messages[j].role === "assistant"; j++) {
      const snippet = extractAssistantPreview(messages[j]);
      if (snippet) assistantParts.push(snippet);
    }

    turns.push({
      id: msg.id,
      index: turns.length,
      prompt,
      replyPreview: assistantParts.join("\n") || "等待回复…",
    });
  }
  return turns;
}

interface ConversationMinimapProps {
  messages: ChatMessageRecord[];
  viewportEl: HTMLDivElement | null;
}

export function ConversationMinimap({ messages, viewportEl }: ConversationMinimapProps) {
  const turns = useMemo(() => buildTurns(messages), [messages]);
  const turnsKey = useMemo(() => turns.map((t) => t.id).join("|"), [turns]);

  const [activeTurnId, setActiveTurnId] = useState<string | null>(null);
  const [hoveredIndex, setHoveredIndex] = useState<number | null>(null);
  const [cardCenterY, setCardCenterY] = useState<number>(0);
  const [isDragging, setIsDragging] = useState(false);

  const railRef = useRef<HTMLDivElement | null>(null);
  const tickRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const leaveTimerRef = useRef<number>(0);

  // Keep activeTurnId valid when switching sessions or appending new turns
  useEffect(() => {
    if (turns.length === 0) {
      setActiveTurnId(null);
      return;
    }
    setActiveTurnId((prev) => {
      if (prev && turns.some((t) => t.id === prev)) return prev;
      return turns[turns.length - 1].id;
    });
  }, [turnsKey, turns]);

  // Track which turn is currently in the upper viewport band via IntersectionObserver + passive scroll fallback
  useEffect(() => {
    if (!viewportEl || turns.length < 2) return;

    const findElements = () =>
      Array.from(viewportEl.querySelectorAll<HTMLElement>("[data-turn-id]"));

    const computeActiveFromGeometry = () => {
      const els = findElements();
      if (els.length === 0) return;
      const vpRect = viewportEl.getBoundingClientRect();
      const anchorY = vpRect.top + Math.min(140, vpRect.height * 0.25);

      // If scrolled near the very bottom, highlight the last turn
      if (viewportEl.scrollHeight - viewportEl.scrollTop - viewportEl.clientHeight < 28) {
        const lastId = els[els.length - 1].dataset.turnId ?? null;
        if (lastId) setActiveTurnId(lastId);
        return;
      }

      let bestId = els[0].dataset.turnId ?? null;
      for (const el of els) {
        const top = el.getBoundingClientRect().top;
        if (top <= anchorY) {
          bestId = el.dataset.turnId ?? bestId;
        } else {
          break;
        }
      }
      if (bestId) setActiveTurnId(bestId);
    };

    const els = findElements();
    const io = new IntersectionObserver(
      () => {
        computeActiveFromGeometry();
      },
      {
        root: viewportEl,
        rootMargin: "-10% 0px -65% 0px",
        threshold: 0,
      },
    );

    for (const el of els) {
      io.observe(el);
    }

    // Also update gently on scroll end / coarse scroll via rAF so tall replies stay accurate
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
      io.disconnect();
      viewportEl.removeEventListener("scroll", onScroll);
      if (rafId) window.cancelAnimationFrame(rafId);
    };
  }, [viewportEl, turnsKey, turns.length]);

  useEffect(() => {
    return () => {
      if (leaveTimerRef.current) window.clearTimeout(leaveTimerRef.current);
    };
  }, []);

  const updateHovered = useCallback((idx: number) => {
    if (leaveTimerRef.current) {
      window.clearTimeout(leaveTimerRef.current);
      leaveTimerRef.current = 0;
    }
    setHoveredIndex(idx);
    const btn = tickRefs.current[idx];
    const rail = railRef.current;
    if (btn && rail) {
      const btnRect = btn.getBoundingClientRect();
      const railRect = rail.getBoundingClientRect();
      setCardCenterY(btnRect.top - railRect.top + btnRect.height / 2);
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
      if (!viewportEl) return;
      const target = viewportEl.querySelector<HTMLElement>(
        `[data-turn-id="${CSS.escape(turnId)}"]`,
      );
      if (!target) return;
      setActiveTurnId(turnId);
      target.scrollIntoView({ behavior, block: "start" });
    },
    [viewportEl],
  );

  const indexFromClientY = useCallback(
    (clientY: number): number | null => {
      const rail = railRef.current;
      if (!rail || turns.length === 0) return null;
      const rect = rail.getBoundingClientRect();
      const ratio = (clientY - rect.top) / Math.max(rect.height, 1);
      const idx = Math.floor(ratio * turns.length);
      return Math.max(0, Math.min(turns.length - 1, idx));
    },
    [turns.length],
  );

  if (turns.length < 2) return null;

  const activeIndex = turns.findIndex((t) => t.id === activeTurnId);
  const hoveredTurn = hoveredIndex !== null ? turns[hoveredIndex] : null;

  return (
    <div
      className="hidden md:flex items-center absolute left-2.5 top-1/2 -translate-y-1/2 z-30 select-none"
      onMouseLeave={scheduleHide}
    >
      <div
        ref={railRef}
        role="navigation"
        aria-label="对话轮次导航"
        className="relative flex flex-col items-start max-h-[62vh] overflow-y-auto py-1"
        style={{ scrollbarWidth: "none" }}
        onPointerDown={(e) => {
          if (e.button !== 0) return;
          const idx = indexFromClientY(e.clientY);
          if (idx === null) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          setIsDragging(true);
          updateHovered(idx);
          scrollToTurn(turns[idx].id, "smooth");
        }}
        onPointerMove={(e) => {
          if (!isDragging) return;
          const idx = indexFromClientY(e.clientY);
          if (idx === null || idx === hoveredIndex) return;
          updateHovered(idx);
          scrollToTurn(turns[idx].id, "auto");
        }}
        onPointerUp={(e) => {
          if (!isDragging) return;
          if (e.currentTarget.hasPointerCapture(e.pointerId)) {
            e.currentTarget.releasePointerCapture(e.pointerId);
          }
          setIsDragging(false);
          const rect = e.currentTarget.getBoundingClientRect();
          const inside =
            e.clientX >= rect.left &&
            e.clientX <= rect.right &&
            e.clientY >= rect.top &&
            e.clientY <= rect.bottom;
          if (!inside) setHoveredIndex(null);
        }}
        onPointerCancel={() => {
          setIsDragging(false);
        }}
      >
        {turns.map((turn, i) => {
          const isActive = turn.id === activeTurnId;
          let widthPx = 10;
          let opacity = 0.34;
          let isStrong = false;

          if (hoveredIndex !== null) {
            const dist = Math.abs(i - hoveredIndex);
            if (dist === 0) {
              widthPx = 24;
              opacity = 1;
              isStrong = true;
            } else if (dist === 1) {
              widthPx = 17;
              opacity = 0.6;
              isStrong = true;
            } else if (dist === 2) {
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
          } else if (activeIndex !== -1 && Math.abs(i - activeIndex) === 1) {
            widthPx = 13;
            opacity = 0.48;
          }

          return (
            <button
              key={turn.id}
              ref={(el) => {
                tickRefs.current[i] = el;
              }}
              type="button"
              aria-label={`跳转到第 ${i + 1} 轮：${turn.prompt}`}
              onMouseEnter={() => updateHovered(i)}
              onFocus={() => updateHovered(i)}
              onBlur={scheduleHide}
              onClick={() => scrollToTurn(turn.id, "smooth")}
              className="w-8 py-[5px] flex items-center justify-start cursor-pointer focus:outline-none"
            >
              <span
                className="block h-[2.5px] rounded-full transition-[width,opacity,background-color] duration-150 ease-out"
                style={{
                  width: `${widthPx}px`,
                  opacity,
                  backgroundColor: isStrong ? "var(--text-primary)" : "var(--text-muted)",
                }}
              />
            </button>
          );
        })}
      </div>

      {/* Single floating preview card aligned to hovered tick */}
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
              className="text-[13.5px] font-semibold leading-snug line-clamp-1"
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
}
