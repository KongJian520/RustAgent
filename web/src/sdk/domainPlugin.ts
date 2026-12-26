import type { ComponentType } from "react";
import type { ServerSseEvent, WorkbenchSession } from "../types/protocol";

export interface DomainSessionViewProps {
  session: WorkbenchSession;
  search: Record<string, unknown>;
  onUpdateSearch: (
    updater: (prev: Record<string, unknown>) => Record<string, unknown>,
    replace?: boolean,
  ) => void;
}

export interface DomainExtraPage {
  /** Standalone route path (e.g. "/benchmark"). */
  path: string;
  /** Navigation label shown in the Sidebar. */
  label: string;
  /** Optional short right-side badge text (e.g. "LIVE"). */
  badge?: string;
  /** Sidebar icon component. */
  Icon: ComponentType<{ className?: string }>;
  /** Full-canvas page component. */
  Component: ComponentType;
}

export interface DomainPlugin {
  /** Unique domain plugin identifier (e.g. "cyber"). */
  id: string;
  /** Backend session mode handled by this plugin (e.g. "solve"). */
  mode: string;
  /** Short label shown in sidebar filter and session meta. */
  modeLabel: string;
  /** Full label shown in WelcomeView mode selector. */
  welcomeTabLabel: string;
  /** Running status label in the top App header. */
  runningStatusLabel: string;
  /** Done status label in the top App header. */
  doneStatusLabel: string;
  /** Route prefix without trailing slash (e.g. "/solve"). */
  routePrefix: string;
  /** Whether WelcomeView should show the optional target URL input bar. */
  showUrlInput?: boolean;
  /** Required kernel capability slot name (e.g. "Orchestrator"). */
  requiredSlot?: string;
  /** Required plugin hint displayed when the slot is unmounted. */
  requiredPluginHint?: string;
  /** Whether header pause/resume control is supported for this mode. */
  supportsPause?: boolean;
  /** Whether header inspector toggle is supported for this mode. */
  supportsInspector?: boolean;
  /** Mode icon for WelcomeView tab. */
  Icon: ComponentType<{ className?: string }>;
  /** Full-canvas session view component. */
  SessionView: ComponentType<DomainSessionViewProps>;
  /** Optional right-side inspector drawer component. */
  InspectorDrawer?: ComponentType;
  /** Optional inline badge rendered next to session title in Sidebar. */
  SidebarBadge?: ComponentType<{ session: WorkbenchSession }>;
  /** Optional banner rendered at the top of ThreadView. */
  ThreadBanner?: ComponentType<{ session: WorkbenchSession; compact?: boolean }>;
  /** Optional standalone pages exposed in the router and Sidebar. */
  extraPages?: DomainExtraPage[];
  /** Optional reducer for domain-specific custom SSE events. */
  reduceSseEvent?: (session: WorkbenchSession, ev: ServerSseEvent) => WorkbenchSession | null;
}
