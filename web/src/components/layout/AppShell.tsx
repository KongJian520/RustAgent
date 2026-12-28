import type { ReactNode } from "react";

interface AppShellProps {
  sidebar: ReactNode;
  children: ReactNode;
}

export function AppShell({ sidebar, children }: AppShellProps) {
  return (
    <div className="flex h-full w-full overflow-hidden bg-[var(--bg-rail)]">
      {sidebar}
      <div className="flex min-w-0 flex-1 p-2 pl-0">
        <main className="app-canvas flex min-w-0 flex-1 flex-col overflow-hidden rounded-[18px]">
          {children}
        </main>
      </div>
    </div>
  );
}
