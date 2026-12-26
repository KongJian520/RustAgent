import { Component, type ErrorInfo, type ReactNode } from "react";
import { AlertTriangle, Home, RotateCcw } from "lucide-react";

interface PluginErrorBoundaryProps {
  pluginId: string;
  pluginLabel?: string;
  variant?: "page" | "slot";
  onGoHome?: () => void;
  children: ReactNode;
}

interface PluginErrorBoundaryState {
  hasError: boolean;
  errorMessage: string;
}

/**
 * Isolates rendering crashes inside extension UI surfaces (`SessionView`,
 * `InspectorDrawer`, `ThreadBanner`, `SidebarBadge`) so a buggy domain plugin
 * never whitescreens the core workbench.
 */
export class PluginErrorBoundary extends Component<
  PluginErrorBoundaryProps,
  PluginErrorBoundaryState
> {
  state: PluginErrorBoundaryState = {
    hasError: false,
    errorMessage: "",
  };

  static getDerivedStateFromError(error: unknown): PluginErrorBoundaryState {
    const errorMessage =
      error instanceof Error ? error.message : typeof error === "string" ? error : "未知渲染异常";
    return { hasError: true, errorMessage };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error(
      `[domain-plugin:${this.props.pluginId}] UI render error:`,
      error,
      info.componentStack,
    );
  }

  private handleReset = () => {
    this.setState({ hasError: false, errorMessage: "" });
  };

  render(): ReactNode {
    if (!this.state.hasError) {
      return this.props.children;
    }

    const { pluginId, pluginLabel, variant = "slot", onGoHome } = this.props;
    const displayName = pluginLabel ? `${pluginLabel} (${pluginId})` : pluginId;

    if (variant === "slot") {
      return (
        <span
          title={this.state.errorMessage || `插件 ${displayName} 渲染异常`}
          className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-[10.5px] font-medium shrink-0"
          style={{
            background: "rgba(220, 38, 38, 0.1)",
            color: "#dc2626",
          }}
        >
          <AlertTriangle className="w-3 h-3 shrink-0" />
          <span className="truncate max-w-[140px]">插件异常</span>
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              this.handleReset();
            }}
            aria-label={`重试渲染插件 ${displayName}`}
            className="inline-flex items-center justify-center rounded hover:bg-black/10 p-0.5"
          >
            <RotateCcw className="w-2.5 h-2.5" />
          </button>
        </span>
      );
    }

    return (
      <div className="flex-1 flex items-center justify-center p-6">
        <div
          className="w-full max-w-md rounded-2xl border p-5 space-y-3.5 text-center"
          style={{
            background: "var(--bg-surface)",
            borderColor: "rgba(220, 38, 38, 0.28)",
          }}
        >
          <div
            className="w-10 h-10 rounded-xl mx-auto flex items-center justify-center"
            style={{ background: "rgba(220, 38, 38, 0.1)", color: "#dc2626" }}
          >
            <AlertTriangle className="w-5 h-5" />
          </div>
          <div className="space-y-1">
            <div className="text-[14.5px] font-semibold" style={{ color: "var(--text-primary)" }}>
              插件「{displayName}」渲染异常
            </div>
            <p className="text-[12px] leading-relaxed" style={{ color: "var(--text-muted)" }}>
              该扩展视图已自动隔离，核心对话与其他工作区功能不受影响。
            </p>
          </div>
          {this.state.errorMessage && (
            <pre
              className="text-left font-mono text-[11px] leading-relaxed rounded-lg border px-2.5 py-2 max-h-28 overflow-y-auto thin-scroll whitespace-pre-wrap break-all"
              style={{
                background: "var(--bg-canvas)",
                borderColor: "var(--border-hairline)",
                color: "#dc2626",
              }}
            >
              {this.state.errorMessage}
            </pre>
          )}
          <div className="flex items-center justify-center gap-2 pt-1">
            <button
              type="button"
              onClick={this.handleReset}
              className="h-8 px-3 rounded-lg border text-[12px] font-medium inline-flex items-center gap-1.5"
              style={{
                borderColor: "var(--border-strong)",
                color: "var(--text-primary)",
                background: "var(--bg-elevated)",
              }}
            >
              <RotateCcw className="w-3.5 h-3.5" />
              重试渲染
            </button>
            {onGoHome && (
              <button
                type="button"
                onClick={onGoHome}
                className="h-8 px-3 rounded-lg text-[12px] font-medium inline-flex items-center gap-1.5"
                style={{
                  background: "var(--accent-solid)",
                  color: "var(--accent-solid-text)",
                }}
              >
                <Home className="w-3.5 h-3.5" />
                返回工作台首页
              </button>
            )}
          </div>
        </div>
      </div>
    );
  }
}
