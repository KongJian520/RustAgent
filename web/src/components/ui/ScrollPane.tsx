import type { CSSProperties, ReactNode, Ref } from "react";
import { ScrollArea } from "@base-ui/react/scroll-area";

type ScrollOrientation = "vertical" | "horizontal" | "both";

interface ScrollPaneProps {
  children: ReactNode;
  orientation?: ScrollOrientation;
  className?: string;
  rootStyle?: CSSProperties;
  viewportClassName?: string;
  viewportRef?: Ref<HTMLDivElement>;
  contentClassName?: string;
  contentStyle?: CSSProperties;
}

/**
 * Shared Base UI ScrollArea wrapper with the workbench's thin custom
 * scrollbars. `className` sizes the root; `viewportClassName` carries the
 * overflow axis and padding, while `contentClassName` styles the inner content.
 */
export function ScrollPane({
  children,
  orientation = "vertical",
  className,
  rootStyle,
  viewportClassName,
  viewportRef,
  contentClassName,
  contentStyle,
}: ScrollPaneProps) {
  const showVertical = orientation !== "horizontal";
  const showHorizontal = orientation !== "vertical";

  return (
    <ScrollArea.Root className={className} style={rootStyle}>
      <ScrollArea.Viewport ref={viewportRef} className={viewportClassName}>
        <ScrollArea.Content className={contentClassName} style={contentStyle}>
          {children}
        </ScrollArea.Content>
      </ScrollArea.Viewport>
      {showVertical && (
        <ScrollArea.Scrollbar
          orientation="vertical"
          className="m-px flex w-1.5 justify-center rounded-full opacity-0 transition-opacity data-[hovering]:opacity-100 data-[scrolling]:opacity-100"
        >
          <ScrollArea.Thumb
            className="w-full rounded-full"
            style={{ background: "var(--border-strong)" }}
          />
        </ScrollArea.Scrollbar>
      )}
      {showHorizontal && (
        <ScrollArea.Scrollbar
          orientation="horizontal"
          className="m-px flex h-1.5 flex-col items-center justify-center rounded-full opacity-0 transition-opacity data-[hovering]:opacity-100 data-[scrolling]:opacity-100"
        >
          <ScrollArea.Thumb
            className="h-full rounded-full"
            style={{ background: "var(--border-strong)" }}
          />
        </ScrollArea.Scrollbar>
      )}
    </ScrollArea.Root>
  );
}
