import {
  useEffect,
  useRef,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
} from "react";
import { useTranslation } from "react-i18next";

const STORAGE_KEY = "ai_harness_chat_width";
const DEFAULT_CHAT_WIDTH = 680;
const MIN_CHAT_WIDTH = 560;
const MAX_CHAT_WIDTH = 1360;

export function clampChatWidth(
  value: number,
  maxLimit = MAX_CHAT_WIDTH,
): number {
  return Math.max(MIN_CHAT_WIDTH, Math.min(maxLimit, Math.round(value)));
}

function readSavedChatWidth(): number {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return DEFAULT_CHAT_WIDTH;
    const parsed = Number.parseInt(raw, 10);
    if (!Number.isFinite(parsed)) return DEFAULT_CHAT_WIDTH;
    return clampChatWidth(parsed);
  } catch {
    return DEFAULT_CHAT_WIDTH;
  }
}

function saveChatWidth(px: number): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, String(px));
  } catch {
    // Ignore storage quota/private mode errors.
  }
}

function applyChatWidthCss(px: number): void {
  document.documentElement.style.setProperty("--chat-max-width", `${px}px`);
}

let initialized = false;

/** Initializes `--chat-max-width` from localStorage so all chat views stay aligned. */
export function useInitChatWidth(): void {
  useEffect(() => {
    if (initialized || typeof window === "undefined") return;
    initialized = true;
    applyChatWidthCss(readSavedChatWidth());
  }, []);
}

interface ChatWidthResizeHandlesProps {
  containerRef: RefObject<HTMLDivElement | null>;
}

/**
 * The v2 message column sits inside `ScrollArea.Content`, so the element that
 * bounds the chat width is the grandparent viewport rather than the immediate
 * parent used by v1. Fall back to the immediate parent when reused elsewhere.
 */
function resolveWidthBounds(container: HTMLDivElement): HTMLElement | null {
  const parent = container.parentElement;
  if (!parent) return null;
  return parent.getAttribute("role") === "presentation"
    ? parent.parentElement
    : parent;
}

/**
 * Invisible left/right edge drag handles for symmetric chat-column resizing.
 * Writes directly to `--chat-max-width` inside requestAnimationFrame with zero
 * React re-renders during drag, and persists the final width on pointer release.
 */
export function ChatWidthResizeHandles({
  containerRef,
}: ChatWidthResizeHandlesProps) {
  const { t } = useTranslation();
  const hudRef = useRef<HTMLDivElement | null>(null);
  const hudValRef = useRef<HTMLSpanElement | null>(null);
  const rafRef = useRef<number>(0);
  const resetTimerRef = useRef<number>(0);

  useEffect(() => {
    return () => {
      if (rafRef.current) cancelAnimationFrame(rafRef.current);
      if (resetTimerRef.current) window.clearTimeout(resetTimerRef.current);
      document.body.classList.remove("chat-width-resizing");
    };
  }, []);

  const handleDoubleClick = () => {
    const cols = document.querySelectorAll<HTMLElement>(".chat-width-col");
    for (const el of cols) {
      el.classList.add("chat-width-col-reset");
    }
    applyChatWidthCss(DEFAULT_CHAT_WIDTH);
    saveChatWidth(DEFAULT_CHAT_WIDTH);

    if (resetTimerRef.current) window.clearTimeout(resetTimerRef.current);
    resetTimerRef.current = window.setTimeout(() => {
      for (const el of cols) {
        el.classList.remove("chat-width-col-reset");
      }
      resetTimerRef.current = 0;
    }, 200);
  };

  const startResize =
    (side: "left" | "right") =>
    (event: ReactPointerEvent<HTMLButtonElement>) => {
      if (event.button !== 0) return;
      const container = containerRef.current;
      if (!container) return;

      event.preventDefault();
      const handleEl = event.currentTarget;
      handleEl.setPointerCapture(event.pointerId);

      const startX = event.clientX;
      const startWidth = Math.round(container.getBoundingClientRect().width);
      const bounds = resolveWidthBounds(container);
      const parentWidth = bounds?.clientWidth ?? window.innerWidth;
      const maxAvail = Math.max(
        MIN_CHAT_WIDTH,
        Math.min(MAX_CHAT_WIDTH, Math.floor(parentWidth - 32)),
      );

      let latestWidth = clampChatWidth(startWidth, maxAvail);
      let pendingWidth: number | null = null;

      document.body.classList.add("chat-width-resizing");
      handleEl.setAttribute("data-active", "true");
      if (hudValRef.current) hudValRef.current.textContent = `${latestWidth}px`;
      if (hudRef.current) hudRef.current.setAttribute("data-visible", "true");

      const onMove = (ev: PointerEvent) => {
        const dx = ev.clientX - startX;
        const delta = side === "right" ? dx * 2 : -dx * 2;
        pendingWidth = clampChatWidth(startWidth + delta, maxAvail);
        if (rafRef.current) return;
        rafRef.current = requestAnimationFrame(() => {
          rafRef.current = 0;
          if (pendingWidth !== null) {
            latestWidth = pendingWidth;
            pendingWidth = null;
            applyChatWidthCss(latestWidth);
            if (hudValRef.current) {
              hudValRef.current.textContent = `${latestWidth}px`;
            }
          }
        });
      };

      const onEnd = () => {
        if (rafRef.current) {
          cancelAnimationFrame(rafRef.current);
          rafRef.current = 0;
        }
        if (pendingWidth !== null) {
          latestWidth = pendingWidth;
          pendingWidth = null;
          applyChatWidthCss(latestWidth);
        }
        saveChatWidth(latestWidth);
        document.body.classList.remove("chat-width-resizing");
        handleEl.removeAttribute("data-active");
        if (hudRef.current) hudRef.current.setAttribute("data-visible", "false");
        handleEl.removeEventListener("pointermove", onMove);
        handleEl.removeEventListener("pointerup", onEnd);
        handleEl.removeEventListener("pointercancel", onEnd);
      };

      handleEl.addEventListener("pointermove", onMove);
      handleEl.addEventListener("pointerup", onEnd);
      handleEl.addEventListener("pointercancel", onEnd);
    };

  return (
    <>
      <div className="chat-drag-guide hidden md:block" aria-hidden="true" />
      <button
        type="button"
        aria-label={t("chatWidthResizeAria")}
        className="chat-edge-handle chat-edge-handle-left hidden border-0 bg-transparent p-0 md:flex"
        onPointerDown={startResize("left")}
        onDoubleClick={handleDoubleClick}
      >
        <div className="chat-edge-bar" />
        <div className="chat-edge-pill" />
      </button>
      <button
        type="button"
        aria-label={t("chatWidthResizeAria")}
        className="chat-edge-handle chat-edge-handle-right hidden border-0 bg-transparent p-0 md:flex"
        onPointerDown={startResize("right")}
        onDoubleClick={handleDoubleClick}
      >
        <div className="chat-edge-bar" />
        <div className="chat-edge-pill" />
      </button>
      <div
        ref={hudRef}
        data-visible="false"
        className="chat-width-hud flex items-center gap-2 rounded-full px-3 py-1 font-mono text-[11.5px] font-medium shadow-md"
        style={{
          background: "var(--accent-solid)",
          color: "var(--accent-solid-text)",
        }}
        aria-hidden="true"
      >
        <span ref={hudValRef}>{DEFAULT_CHAT_WIDTH}px</span>
        <span className="text-[10.5px] opacity-65">
          {t("chatWidthResetHint")}
        </span>
      </div>
    </>
  );
}
