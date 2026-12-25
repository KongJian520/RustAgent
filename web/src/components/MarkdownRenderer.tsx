import { Fragment, useEffect, useState, type ReactNode } from "react";
import { Check, Copy } from "lucide-react";
import { highlightCodeAsync, highlightCodeSync } from "../lib/shikiHighlighter";

interface MarkdownRendererProps {
  content: string;
  className?: string;
}

type Alignment = "left" | "center" | "right";

function CodeBlock({ language, code }: { language: string; code: string }) {
  const [copied, setCopied] = useState(false);
  const syncHtml = highlightCodeSync(code, language);
  const [asyncHtml, setAsyncHtml] = useState<string | null>(null);

  useEffect(() => {
    if (syncHtml !== null) {
      setAsyncHtml(null);
      return;
    }
    let cancelled = false;
    void highlightCodeAsync(code, language).then((html) => {
      if (!cancelled) setAsyncHtml(html);
    });
    return () => {
      cancelled = true;
    };
  }, [code, language, syncHtml]);

  const highlightedHtml = syncHtml ?? asyncHtml;

  const handleCopy = () => {
    void navigator.clipboard?.writeText(code);
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1500);
  };

  return (
    <div
      className="my-2.5 rounded-xl border overflow-hidden"
      style={{
        background: "var(--bg-canvas)",
        borderColor: "var(--border-hairline)",
      }}
    >
      <div
        className="px-3 py-1.5 border-b flex items-center justify-between gap-2 text-[11px]"
        style={{
          background: "var(--bg-subtle)",
          borderColor: "var(--border-hairline)",
          color: "var(--text-muted)",
        }}
      >
        <span className="font-mono lowercase">{language || "code"}</span>
        <button
          type="button"
          onClick={handleCopy}
          className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded transition-colors hover:bg-black/5 dark:hover:bg-white/10"
          style={{ color: copied ? "var(--status-run)" : "var(--text-muted)" }}
        >
          {copied ? <Check className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
          <span>{copied ? "已复制" : "复制"}</span>
        </button>
      </div>
      {highlightedHtml ? (
        <div
          className="shiki-wrap"
          dangerouslySetInnerHTML={{ __html: highlightedHtml }}
        />
      ) : (
        <pre
          className="p-3 font-mono text-[12.5px] leading-[1.6] overflow-x-auto thin-scroll m-0"
          style={{ color: "var(--text-primary)" }}
        >
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
}

function isSafeHref(raw: string): boolean {
  const trimmed = raw.trim().toLowerCase();
  return (
    trimmed.startsWith("http://") ||
    trimmed.startsWith("https://") ||
    trimmed.startsWith("mailto:") ||
    trimmed.startsWith("/") ||
    trimmed.startsWith("#")
  );
}

/**
 * Parses inline markdown syntax: inline code, links, bold+italic, bold, italic, strikethrough.
 * Inline code spans are matched first so markdown characters inside backticks are preserved verbatim.
 */
function renderInline(text: string, keyPrefix: string): ReactNode[] {
  const tokenRegex =
    /(`[^`\n]+`|\[([^\]\n]+)\]\(([^)\s]+(?:\s+"[^"]*")?)\)|\*\*\*([^*\n]+)\*\*\*|\*\*([^*\n]+)\*\*|__([^_\n]+)__|~~([^~\n]+)~~|\*([^*\n]+)\*)/g;

  const nodes: ReactNode[] = [];
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  let idx = 0;

  while ((match = tokenRegex.exec(text)) !== null) {
    if (match.index > lastIndex) {
      nodes.push(
        <Fragment key={`${keyPrefix}-t-${idx++}`}>
          {text.slice(lastIndex, match.index)}
        </Fragment>,
      );
    }

    const full = match[0];
    if (full.startsWith("`") && full.endsWith("`")) {
      nodes.push(
        <code
          key={`${keyPrefix}-c-${idx++}`}
          className="px-1.5 py-0.5 mx-0.5 rounded-md font-mono text-[0.87em]"
          style={{
            background: "var(--bg-subtle)",
            color: "var(--text-primary)",
          }}
        >
          {full.slice(1, -1)}
        </code>,
      );
    } else if (match[2] !== undefined && match[3] !== undefined) {
      const linkText = match[2];
      const hrefRaw = match[3].replace(/\s+"[^"]*"$/, "");
      if (isSafeHref(hrefRaw)) {
        const external = /^https?:\/\//i.test(hrefRaw);
        nodes.push(
          <a
            key={`${keyPrefix}-a-${idx++}`}
            href={hrefRaw}
            target={external ? "_blank" : undefined}
            rel={external ? "noopener noreferrer" : undefined}
            className="underline underline-offset-2 decoration-current/40 hover:decoration-current transition-colors"
            style={{ color: "var(--accent-warm, #2563eb)" }}
          >
            {renderInline(linkText, `${keyPrefix}-al-${idx}`)}
          </a>,
        );
      } else {
        nodes.push(<Fragment key={`${keyPrefix}-at-${idx++}`}>{linkText}</Fragment>);
      }
    } else if (match[4] !== undefined) {
      nodes.push(
        <strong key={`${keyPrefix}-bi-${idx++}`} className="font-semibold italic">
          {renderInline(match[4], `${keyPrefix}-bi-in-${idx}`)}
        </strong>,
      );
    } else if (match[5] !== undefined || match[6] !== undefined) {
      const inner = match[5] ?? match[6] ?? "";
      nodes.push(
        <strong key={`${keyPrefix}-b-${idx++}`} className="font-semibold">
          {renderInline(inner, `${keyPrefix}-b-in-${idx}`)}
        </strong>,
      );
    } else if (match[7] !== undefined) {
      nodes.push(
        <del key={`${keyPrefix}-s-${idx++}`} className="opacity-70 line-through">
          {renderInline(match[7], `${keyPrefix}-s-in-${idx}`)}
        </del>,
      );
    } else if (match[8] !== undefined) {
      nodes.push(
        <em key={`${keyPrefix}-i-${idx++}`} className="italic">
          {renderInline(match[8], `${keyPrefix}-i-in-${idx}`)}
        </em>,
      );
    } else {
      nodes.push(<Fragment key={`${keyPrefix}-r-${idx++}`}>{full}</Fragment>);
    }

    lastIndex = tokenRegex.lastIndex;
  }

  if (lastIndex < text.length) {
    nodes.push(<Fragment key={`${keyPrefix}-tail`}>{text.slice(lastIndex)}</Fragment>);
  }

  return nodes;
}

function renderLinesWithBreaks(lines: string[], keyPrefix: string): ReactNode[] {
  const out: ReactNode[] = [];
  lines.forEach((line, idx) => {
    if (idx > 0) {
      out.push(<br key={`${keyPrefix}-br-${idx}`} />);
    }
    out.push(
      <Fragment key={`${keyPrefix}-ln-${idx}`}>
        {renderInline(line, `${keyPrefix}-ln-${idx}`)}
      </Fragment>,
    );
  });
  return out;
}

function splitTableRow(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  const cells: string[] = [];
  let cur = "";
  let escaped = false;
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i];
    if (escaped) {
      cur += ch;
      escaped = false;
    } else if (ch === "\\") {
      escaped = true;
    } else if (ch === "|") {
      cells.push(cur.trim());
      cur = "";
    } else {
      cur += ch;
    }
  }
  cells.push(cur.trim());
  return cells;
}

function parseTableSeparator(line: string): Alignment[] | null {
  if (!line.includes("|")) return null;
  const cells = splitTableRow(line);
  if (cells.length === 0) return null;
  const aligns: Alignment[] = [];
  for (const cell of cells) {
    if (!/^:?-{3,}:?$/.test(cell)) return null;
    if (cell.startsWith(":") && cell.endsWith(":")) {
      aligns.push("center");
    } else if (cell.endsWith(":")) {
      aligns.push("right");
    } else {
      aligns.push("left");
    }
  }
  return aligns;
}

function isHeadingLine(line: string): boolean {
  return /^#{1,6}\s+/.test(line);
}

function isHorizontalRule(line: string): boolean {
  return /^(?:---+|\*\*\*+|___+)\s*$/.test(line.trim());
}

function isFenceStart(line: string): boolean {
  return /^\s*(`{3,}|~{3,})/.test(line);
}

function isBlockquoteLine(line: string): boolean {
  return /^\s*>\s?/.test(line);
}

function isUnorderedListLine(line: string): boolean {
  return /^\s*[-*+]\s+/.test(line);
}

function isOrderedListLine(line: string): boolean {
  return /^\s*\d+\.\s+/.test(line);
}

function isTableStart(lines: string[], idx: number): boolean {
  if (idx + 1 >= lines.length) return false;
  const header = lines[idx];
  const sep = lines[idx + 1];
  if (!header.includes("|")) return false;
  return parseTableSeparator(sep) !== null;
}

function isBlockBoundary(lines: string[], idx: number): boolean {
  const line = lines[idx];
  if (!line.trim()) return true;
  return (
    isFenceStart(line) ||
    isHeadingLine(line) ||
    isHorizontalRule(line) ||
    isBlockquoteLine(line) ||
    isUnorderedListLine(line) ||
    isOrderedListLine(line) ||
    isTableStart(lines, idx)
  );
}

interface ListItemNode {
  indent: number;
  ordered: boolean;
  checked?: boolean;
  lines: string[];
}

function renderListItems(items: ListItemNode[], keyPrefix: string): ReactNode {
  if (items.length === 0) return null;
  const ordered = items[0].ordered;
  const Tag = ordered ? "ol" : "ul";
  const listClass = ordered
    ? "my-2 pl-5 list-decimal space-y-1.5 marker:text-[var(--text-muted)]"
    : "my-2 pl-5 list-disc space-y-1.5 marker:text-[var(--text-muted)]";

  return (
    <Tag className={listClass}>
      {items.map((item, idx) => {
        const isTask = item.checked !== undefined;
        return (
          <li
            key={`${keyPrefix}-li-${idx}`}
            className={isTask ? "list-none -ml-5 flex items-start gap-2 leading-[1.7]" : "leading-[1.7] break-words"}
          >
            {isTask && (
              <span
                className="mt-1.5 w-3.5 h-3.5 rounded border inline-flex items-center justify-center shrink-0"
                style={{
                  borderColor: item.checked ? "var(--accent-solid)" : "var(--border-strong)",
                  background: item.checked ? "var(--accent-solid)" : "transparent",
                  color: "var(--accent-solid-text)",
                }}
              >
                {item.checked && <Check className="w-2.5 h-2.5" />}
              </span>
            )}
            <span className="min-w-0 flex-1">
              {renderLinesWithBreaks(item.lines, `${keyPrefix}-li-${idx}`)}
            </span>
          </li>
        );
      })}
    </Tag>
  );
}

function renderBlocks(raw: string, keyPrefix: string): ReactNode[] {
  const lines = raw.replace(/\r\n/g, "\n").split("\n");
  const blocks: ReactNode[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];

    if (!line.trim()) {
      i++;
      continue;
    }

    // 1. Fenced code block (supports streaming unclosed fences)
    const fenceMatch = /^\s*(`{3,}|~{3,})\s*([^\s`~]*)\s*$/.exec(line);
    if (fenceMatch) {
      const fenceChar = fenceMatch[1][0];
      const fenceLen = fenceMatch[1].length;
      const lang = fenceMatch[2] ?? "";
      const closeRe = new RegExp(`^\\s*${fenceChar === "`" ? "`" : "~"}{${fenceLen},}\\s*$`);
      const codeLines: string[] = [];
      i++;
      while (i < lines.length && !closeRe.test(lines[i])) {
        codeLines.push(lines[i]);
        i++;
      }
      if (i < lines.length && closeRe.test(lines[i])) {
        i++;
      }
      blocks.push(
        <CodeBlock
          key={`${keyPrefix}-code-${i}`}
          language={lang}
          code={codeLines.join("\n")}
        />,
      );
      continue;
    }

    // 2. Headings (# .. ######)
    const headingMatch = /^(#{1,6})\s+(.+?)\s*#*$/.exec(line);
    if (headingMatch) {
      const level = headingMatch[1].length;
      const headingText = headingMatch[2];
      const headingClasses: Record<number, string> = {
        1: "text-[1.35em] font-semibold tracking-tight mt-4 mb-2 leading-snug",
        2: "text-[1.18em] font-semibold tracking-tight mt-3.5 mb-1.5 leading-snug",
        3: "text-[1.06em] font-semibold mt-3 mb-1 leading-snug",
        4: "text-[0.98em] font-semibold mt-2.5 mb-1 leading-snug",
        5: "text-[0.92em] font-semibold mt-2 mb-1 leading-snug",
        6: "text-[0.88em] font-semibold mt-2 mb-1 leading-snug opacity-80",
      };
      const HeadingTag = `h${level}` as "h1" | "h2" | "h3" | "h4" | "h5" | "h6";
      blocks.push(
        <HeadingTag
          key={`${keyPrefix}-h-${i}`}
          className={headingClasses[level]}
          style={{ color: "var(--text-primary)" }}
        >
          {renderInline(headingText, `${keyPrefix}-h-${i}`)}
        </HeadingTag>,
      );
      i++;
      continue;
    }

    // 3. Horizontal rule
    if (isHorizontalRule(line)) {
      blocks.push(
        <hr
          key={`${keyPrefix}-hr-${i}`}
          className="my-3.5 border-0 border-t"
          style={{ borderColor: "var(--border-hairline)" }}
        />,
      );
      i++;
      continue;
    }

    // 4. GFM Pipe Table
    if (isTableStart(lines, i)) {
      const headerCells = splitTableRow(lines[i]);
      const aligns = parseTableSeparator(lines[i + 1]) ?? [];
      i += 2;
      const bodyRows: string[][] = [];
      while (i < lines.length && lines[i].trim() && lines[i].includes("|")) {
        bodyRows.push(splitTableRow(lines[i]));
        i++;
      }
      const colCount = Math.max(headerCells.length, aligns.length);
      blocks.push(
        <div
          key={`${keyPrefix}-tbl-${i}`}
          className="my-2.5 rounded-xl border overflow-x-auto thin-scroll"
          style={{ borderColor: "var(--border-hairline)" }}
        >
          <table className="w-full border-collapse text-[13px]">
            <thead>
              <tr style={{ background: "var(--bg-subtle)" }}>
                {Array.from({ length: colCount }).map((_, cIdx) => (
                  <th
                    key={`th-${cIdx}`}
                    className="px-3 py-2 font-semibold border-b whitespace-nowrap"
                    style={{
                      textAlign: aligns[cIdx] ?? "left",
                      borderColor: "var(--border-hairline)",
                      color: "var(--text-primary)",
                    }}
                  >
                    {renderInline(headerCells[cIdx] ?? "", `${keyPrefix}-th-${i}-${cIdx}`)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {bodyRows.map((row, rIdx) => (
                <tr
                  key={`tr-${rIdx}`}
                  className="border-t first:border-t-0"
                  style={{ borderColor: "var(--border-hairline)" }}
                >
                  {Array.from({ length: colCount }).map((_, cIdx) => (
                    <td
                      key={`td-${rIdx}-${cIdx}`}
                      className="px-3 py-2 align-top"
                      style={{
                        textAlign: aligns[cIdx] ?? "left",
                        color: "var(--text-secondary)",
                      }}
                    >
                      {renderInline(row[cIdx] ?? "", `${keyPrefix}-td-${i}-${rIdx}-${cIdx}`)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>,
      );
      continue;
    }

    // 5. Blockquote
    if (isBlockquoteLine(line)) {
      const quoteLines: string[] = [];
      while (i < lines.length && isBlockquoteLine(lines[i])) {
        quoteLines.push(lines[i].replace(/^\s*>\s?/, ""));
        i++;
      }
      blocks.push(
        <blockquote
          key={`${keyPrefix}-bq-${i}`}
          className="my-2.5 pl-3.5 py-0.5 border-l-2 space-y-1.5"
          style={{
            borderColor: "var(--border-strong)",
            color: "var(--text-secondary)",
          }}
        >
          {renderBlocks(quoteLines.join("\n"), `${keyPrefix}-bq-in-${i}`)}
        </blockquote>,
      );
      continue;
    }

    // 6. Ordered or Unordered list
    if (isUnorderedListLine(line) || isOrderedListLine(line)) {
      const ordered = isOrderedListLine(line);
      const items: ListItemNode[] = [];
      while (i < lines.length) {
        const cur = lines[i];
        if (!cur.trim()) {
          // Allow single blank line between list items of the same list type
          const next = lines[i + 1];
          if (
            next &&
            ((ordered && isOrderedListLine(next)) || (!ordered && isUnorderedListLine(next)))
          ) {
            i++;
            continue;
          }
          break;
        }
        const ulMatch = /^(\s*)[-*+]\s+(.*)$/.exec(cur);
        const olMatch = /^(\s*)\d+\.\s+(.*)$/.exec(cur);
        if (!ordered && ulMatch) {
          let text = ulMatch[2];
          let checked: boolean | undefined;
          const taskMatch = /^\[([ xX])\]\s+(.*)$/.exec(text);
          if (taskMatch) {
            checked = taskMatch[1].toLowerCase() === "x";
            text = taskMatch[2];
          }
          items.push({
            indent: ulMatch[1].length,
            ordered: false,
            checked,
            lines: [text],
          });
          i++;
          continue;
        }
        if (ordered && olMatch) {
          items.push({
            indent: olMatch[1].length,
            ordered: true,
            lines: [olMatch[2]],
          });
          i++;
          continue;
        }
        // Indented continuation line inside the last list item
        if (/^\s{2,}\S/.test(cur) && items.length > 0 && !isFenceStart(cur)) {
          items[items.length - 1].lines.push(cur.trim());
          i++;
          continue;
        }
        break;
      }
      blocks.push(
        <Fragment key={`${keyPrefix}-list-${i}`}>
          {renderListItems(items, `${keyPrefix}-list-${i}`)}
        </Fragment>,
      );
      continue;
    }

    // 7. Paragraph (collect consecutive non-boundary lines)
    const paraLines: string[] = [];
    while (i < lines.length && !isBlockBoundary(lines, i)) {
      paraLines.push(lines[i]);
      i++;
    }
    if (paraLines.length > 0) {
      blocks.push(
        <p
          key={`${keyPrefix}-p-${i}`}
          className="leading-[1.75] break-words"
          style={{ color: "var(--text-primary)" }}
        >
          {renderLinesWithBreaks(paraLines, `${keyPrefix}-p-${i}`)}
        </p>,
      );
    }
  }

  return blocks;
}

export function MarkdownRenderer({ content, className }: MarkdownRendererProps) {
  if (!content.trim()) return null;
  return (
    <div className={`space-y-2.5 min-w-0 ${className ?? ""}`}>
      {renderBlocks(content, "md")}
    </div>
  );
}
