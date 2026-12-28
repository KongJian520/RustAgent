import type { ReactNode } from "react";

interface AppShellProps {
  sidebar: ReactNode;
  children: ReactNode;
}

export function AppShell({ sidebar, children }: AppShellProps) {
  return (
    <div className="flex h-full w-full gap-2.5 overflow-hidden bg-[var(--bg-rail)] p-2.5">
      <aside className="hidden w-64 shrink-0 flex-col md:flex">{sidebar}</aside>
      <main className="app-canvas flex min-w-0 flex-1 flex-col overflow-hidden rounded-2xl">
        {children}
      </main>
    </div>
  );
}
