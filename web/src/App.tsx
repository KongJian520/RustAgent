import { useState } from "react";

export default function App() {
  const [theme, setTheme] = useState<"light" | "dark">("light");

  const toggleTheme = () => {
    const next = theme === "light" ? "dark" : "light";
    setTheme(next);
    document.documentElement.setAttribute("data-theme", next);
  };

  return (
    <div className="flex h-full w-full overflow-hidden bg-[var(--bg-rail)] p-2.5 gap-2.5">
      <aside className="hidden md:flex w-64 shrink-0 flex-col justify-between px-3 py-3">
        <div className="space-y-4">
          <div className="flex items-center justify-between px-1">
            <span className="text-sm font-semibold tracking-tight text-[var(--text-primary)]">
              ai-harness
            </span>
            <button
              type="button"
              onClick={toggleTheme}
              className="rounded-lg px-2 py-1 text-xs text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              {theme === "light" ? "Dark" : "Light"}
            </button>
          </div>
          <div className="rounded-lg border border-dashed border-[var(--border-strong)] px-3 py-2 text-xs text-[var(--text-muted)]">
            Sessions will connect in D2–D4.
          </div>
        </div>
        <div className="px-1 text-[11px] text-[var(--text-muted)]">
          V2 Workspace Shell · D1
        </div>
      </aside>

      <main className="app-canvas flex flex-1 min-w-0 flex-col rounded-2xl overflow-hidden">
        <header className="flex h-12 shrink-0 items-center justify-between border-b border-[var(--border-hairline)] px-5">
          <span className="text-xs font-medium text-[var(--text-secondary)]">
            Workspace
          </span>
          <span className="inline-flex items-center gap-1.5 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-2.5 py-0.5 text-[11px] text-[var(--text-muted)]">
            <span className="h-1.5 w-1.5 rounded-full bg-[var(--accent-warm)]" />
            Bootstrap
          </span>
        </header>

        <div className="fade-in flex flex-1 flex-col items-center justify-center px-6 text-center">
          <h1 className="editorial-title text-3xl text-[var(--text-primary)]">
            ai-harness-rs
          </h1>
          <p className="mt-2 max-w-md text-sm text-[var(--text-secondary)]">
            React, TypeScript, Vite, and Tailwind CSS workspace shell ready for
            typed API clients and SSE integration.
          </p>
        </div>
      </main>
    </div>
  );
}
