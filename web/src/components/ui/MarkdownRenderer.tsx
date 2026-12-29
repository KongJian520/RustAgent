import { isValidElement, memo, useEffect, useState, type ReactNode } from "react";
import { Button } from "@base-ui/react/button";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { Check, Copy } from "lucide-react";
import { useTranslation } from "react-i18next";
import {
  highlightCodeAsync,
  highlightCodeSync,
} from "../../lib/shikiHighlighter";
import { ScrollPane } from "./ScrollPane";

interface MarkdownRendererProps {
  content: string;
  className?: string;
  variant?: "default" | "compact";
}

const CodeBlock = memo(function CodeBlock({
  language,
  code,
}: {
  language: string;
  code: string;
}) {
  const { t } = useTranslation();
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
      className="my-2.5 overflow-hidden rounded-xl border"
      style={{
        background: "var(--bg-canvas)",
        borderColor: "var(--border-hairline)",
      }}
    >
      <div
        className="flex items-center justify-between gap-2 border-b px-3 py-1.5 text-[11px]"
        style={{
          background: "var(--bg-subtle)",
          borderColor: "var(--border-hairline)",
          color: "var(--text-muted)",
        }}
      >
        <span className="font-mono lowercase">{language || "code"}</span>
        <Button
          type="button"
          onClick={handleCopy}
          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 transition-colors hover:bg-[var(--bg-hover)]"
          style={{ color: copied ? "var(--status-run)" : "var(--text-muted)" }}
        >
          {copied ? (
            <Check className="h-3 w-3" />
          ) : (
            <Copy className="h-3 w-3" />
          )}
          <span>{copied ? t("copied") : t("copy")}</span>
        </Button>
      </div>
      {highlightedHtml ? (
        <ScrollPane
          orientation="horizontal"
          viewportClassName="overflow-x-auto"
        >
          <div
            className="shiki-wrap"
            // biome-ignore lint/security/noDangerouslySetInnerHtml: Shiki generates syntax-highlighted HTML from code text
            dangerouslySetInnerHTML={{ __html: highlightedHtml }}
          />
        </ScrollPane>
      ) : (
        <ScrollPane
          orientation="horizontal"
          viewportClassName="overflow-x-auto"
        >
          <pre
            className="m-0 p-3 font-mono text-[12.5px] leading-[1.6]"
            style={{ color: "var(--text-primary)" }}
          >
            <code>{code}</code>
          </pre>
        </ScrollPane>
      )}
    </div>
  );
});

function extractText(node: ReactNode): string {
  if (typeof node === "string" || typeof node === "number") {
    return String(node);
  }
  if (Array.isArray(node)) {
    return node.map(extractText).join("");
  }
  if (isValidElement<{ children?: ReactNode }>(node)) {
    return extractText(node.props.children);
  }
  return "";
}

const components: Components = {
  h1: ({ children }) => (
    <h1 className="mt-4 mb-2 text-[20px] font-semibold tracking-tight text-[var(--text-primary)] first:mt-0">
      {children}
    </h1>
  ),
  h2: ({ children }) => (
    <h2 className="mt-4 mb-2 text-[17px] font-semibold tracking-tight text-[var(--text-primary)] first:mt-0">
      {children}
    </h2>
  ),
  h3: ({ children }) => (
    <h3 className="mt-3.5 mb-1.5 text-[15px] font-semibold text-[var(--text-primary)] first:mt-0">
      {children}
    </h3>
  ),
  h4: ({ children }) => (
    <h4 className="mt-3 mb-1 text-[14px] font-semibold text-[var(--text-primary)] first:mt-0">
      {children}
    </h4>
  ),
  p: ({ children }) => (
    <p className="break-words text-[14.5px] leading-[1.75] text-[var(--text-primary)]">
      {children}
    </p>
  ),
  ul: ({ children }) => (
    <ul className="my-2 list-disc space-y-1 pl-5 text-[14.5px] leading-[1.7] text-[var(--text-primary)]">
      {children}
    </ul>
  ),
  ol: ({ children, start }) => (
    <ol
      start={start}
      className="my-2 list-decimal space-y-1 pl-6 text-[14.5px] leading-[1.7] text-[var(--text-primary)]"
    >
      {children}
    </ol>
  ),
  li: ({ children }) => <li className="break-words">{children}</li>,
  blockquote: ({ children }) => (
    <blockquote
      className="my-2.5 space-y-1.5 border-l-2 py-0.5 pl-3.5"
      style={{
        borderColor: "var(--border-strong)",
        color: "var(--text-secondary)",
      }}
    >
      {children}
    </blockquote>
  ),
  hr: () => (
    <hr
      className="my-4 border-t"
      style={{ borderColor: "var(--border-hairline)" }}
    />
  ),
  a: ({ href, children }) => {
    const external = typeof href === "string" && /^https?:\/\//i.test(href);
    return (
      <a
        href={href}
        target={external ? "_blank" : undefined}
        rel={external ? "noopener noreferrer" : undefined}
        className="underline decoration-current/40 underline-offset-2 transition-colors hover:decoration-current"
        style={{ color: "var(--accent-warm)" }}
      >
        {children}
      </a>
    );
  },
  pre: ({ children }) => {
    if (isValidElement<{ className?: string; children?: ReactNode }>(children)) {
      const match = /language-([^\s]+)/.exec(children.props.className ?? "");
      const language = match ? match[1] : "";
      const code = extractText(children.props.children).replace(/\n$/, "");
      return <CodeBlock language={language} code={code} />;
    }
    return <CodeBlock language="" code={extractText(children)} />;
  },
  code: ({ className, children }) => {
    const isBlock = Boolean(className?.includes("language-"));
    if (isBlock) {
      return <code className={className}>{children}</code>;
    }
    return (
      <code
        className="mx-0.5 rounded-md px-1.5 py-0.5 font-mono text-[0.87em]"
        style={{
          background: "var(--bg-subtle)",
          color: "var(--text-primary)",
        }}
      >
        {children}
      </code>
    );
  },
  table: ({ children }) => (
    <ScrollPane
      orientation="horizontal"
      className="my-2.5 rounded-xl border"
      rootStyle={{ borderColor: "var(--border-hairline)" }}
      viewportClassName="overflow-x-auto"
    >
      <table className="w-full border-collapse text-left text-[13px]">
        {children}
      </table>
    </ScrollPane>
  ),
  thead: ({ children }) => (
    <thead style={{ background: "var(--bg-subtle)" }}>{children}</thead>
  ),
  th: ({ children }) => (
    <th
      className="whitespace-nowrap border-b px-3 py-2 font-semibold"
      style={{
        borderColor: "var(--border-hairline)",
        color: "var(--text-primary)",
      }}
    >
      {children}
    </th>
  ),
  tr: ({ children }) => (
    <tr
      className="border-t first:border-t-0"
      style={{ borderColor: "var(--border-hairline)" }}
    >
      {children}
    </tr>
  ),
  td: ({ children }) => (
    <td
      className="px-3 py-2 align-top"
      style={{ color: "var(--text-secondary)" }}
    >
      {children}
    </td>
  ),
};

const compactComponents: Components = {
  ...components,
  h1: ({ children }) => (
    <h1 className="mt-2.5 mb-1 text-[14px] font-semibold tracking-tight text-[var(--text-secondary)] first:mt-0">
      {children}
    </h1>
  ),
  h2: ({ children }) => (
    <h2 className="mt-2.5 mb-1 text-[13.5px] font-semibold tracking-tight text-[var(--text-secondary)] first:mt-0">
      {children}
    </h2>
  ),
  h3: ({ children }) => (
    <h3 className="mt-2 mb-1 text-[13px] font-semibold text-[var(--text-secondary)] first:mt-0">
      {children}
    </h3>
  ),
  h4: ({ children }) => (
    <h4 className="mt-2 mb-0.5 text-[12.5px] font-semibold text-[var(--text-secondary)] first:mt-0">
      {children}
    </h4>
  ),
  p: ({ children }) => (
    <p className="break-words text-[12.5px] leading-relaxed text-[var(--text-secondary)]">
      {children}
    </p>
  ),
  ul: ({ children }) => (
    <ul className="my-1.5 list-disc space-y-0.5 pl-5 text-[12.5px] leading-relaxed text-[var(--text-secondary)]">
      {children}
    </ul>
  ),
  ol: ({ children, start }) => (
    <ol
      start={start}
      className="my-1.5 list-decimal space-y-0.5 pl-5 text-[12.5px] leading-relaxed text-[var(--text-secondary)]"
    >
      {children}
    </ol>
  ),
  blockquote: ({ children }) => (
    <blockquote
      className="my-1.5 space-y-1 border-l-2 py-0.5 pl-3 text-[12.5px] leading-relaxed"
      style={{
        borderColor: "var(--border-strong)",
        color: "var(--text-muted)",
      }}
    >
      {children}
    </blockquote>
  ),
  hr: () => (
    <hr
      className="my-2.5 border-t"
      style={{ borderColor: "var(--border-hairline)" }}
    />
  ),
};

export const MarkdownRenderer = memo(function MarkdownRenderer({
  content,
  className,
  variant = "default",
}: MarkdownRendererProps) {
  if (!content.trim()) return null;
  const isCompact = variant === "compact";
  return (
    <div
      className={`min-w-0 ${isCompact ? "space-y-1.5" : "space-y-2.5"} ${className ?? ""}`}
    >
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={isCompact ? compactComponents : components}
      >
        {content}
      </ReactMarkdown>
    </div>
  );
});
