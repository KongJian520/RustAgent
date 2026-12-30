import { memo, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Input } from "@base-ui/react/input";
import { Menu } from "@base-ui/react/menu";
import {
  Archive,
  ArchiveRestore,
  Loader2,
  MoreHorizontal,
  Pencil,
  Trash2,
} from "lucide-react";
import type { SessionSummary } from "../../api/types";

interface SessionListItemProps {
  session: SessionSummary;
  active: boolean;
  onSelect: (sessionId: string) => void;
  onRename: (sessionId: string, title: string) => Promise<boolean>;
  onArchive: (sessionId: string, archived: boolean) => Promise<boolean>;
  onDelete: (sessionId: string) => void | Promise<void>;
}

const MENU_ITEM_CLASS =
  "flex cursor-default select-none items-center gap-2 rounded-lg px-2.5 py-1.5 text-sm leading-none text-[var(--text-secondary)] outline-none data-[highlighted]:bg-[var(--bg-hover)] data-[highlighted]:text-[var(--text-primary)]";

export const SessionListItem = memo(function SessionListItem({
  session,
  active,
  onSelect,
  onRename,
  onArchive,
  onDelete,
}: SessionListItemProps) {
  const { t } = useTranslation();
  const isArchived = session.status === "archived";
  const title = session.title?.trim() || session.id;
  const isRunning = session.turn_status === "running";

  const [isRenaming, setIsRenaming] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [value, setValue] = useState(title);

  const triggerRef = useRef<HTMLElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const settledRef = useRef(false);

  useEffect(() => {
    if (!isRenaming) return;
    inputRef.current?.focus();
    inputRef.current?.select();
  }, [isRenaming]);

  const finishRename = (restoreFocus: boolean) => {
    setIsRenaming(false);
    if (restoreFocus) {
      window.requestAnimationFrame(() => triggerRef.current?.focus());
    }
  };

  const startRename = () => {
    setValue(title);
    settledRef.current = false;
    setIsRenaming(true);
  };

  const commitRename = async (
    input: HTMLInputElement | null,
    restoreFocus: boolean,
  ) => {
    if (settledRef.current) return;
    settledRef.current = true;

    const nextValue = value.trim();
    if (!nextValue || nextValue === title) {
      finishRename(restoreFocus);
      return;
    }

    const ok = await onRename(session.id, nextValue);
    if (ok) {
      finishRename(restoreFocus);
      return;
    }

    settledRef.current = false;
    input?.focus();
  };

  const cancelRename = () => {
    if (settledRef.current) return;
    settledRef.current = true;
    finishRename(true);
  };

  return (
    <div
      data-active={active ? "true" : undefined}
      className={`group relative flex h-8 items-center rounded-md text-[var(--text-primary)] transition-colors ${
        active || menuOpen
          ? "bg-[var(--bg-active)]"
          : "hover:bg-[var(--bg-hover)] focus-within:bg-[var(--bg-hover)]"
      }`}
    >
      {isRenaming ? (
        <Input
          ref={inputRef}
          value={value}
          aria-label={t("renameSession")}
          autoFocus
          onChange={(event) => setValue(event.target.value)}
          onBlur={() => void commitRename(null, false)}
          onKeyDown={(event) => {
            if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) {
              return;
            }
            if (event.key === "Enter") {
              event.preventDefault();
              void commitRename(event.currentTarget, true);
            } else if (event.key === "Escape") {
              event.preventDefault();
              cancelRename();
            }
          }}
          className="h-7 min-w-0 flex-1 rounded-md border bg-[var(--bg-surface)] px-2.5 pr-9 text-sm text-[var(--text-primary)] outline-none"
          style={{ borderColor: "var(--border-strong)" }}
        />
      ) : (
        <Button
          ref={triggerRef}
          type="button"
          onClick={() => onSelect(session.id)}
          aria-current={active ? "page" : undefined}
          className="flex h-full min-w-0 flex-1 items-center gap-1.5 rounded-md px-2.5 pr-8 text-left text-sm outline-none focus-visible:bg-[var(--bg-hover)]"
        >
          {isRunning && (
            <Loader2
              className="h-3.5 w-3.5 shrink-0 animate-spin text-[var(--text-muted)] motion-reduce:animate-none"
              aria-hidden="true"
            />
          )}
          <span className="min-w-0 flex-1 truncate">{title}</span>
          {isRunning && <span className="sr-only">{t("statusRunning")}</span>}
        </Button>
      )}

      <Menu.Root onOpenChange={setMenuOpen}>
        <Menu.Trigger
          type="button"
          aria-label={t("sessionMoreOptions")}
          className={`absolute right-1.5 top-1/2 flex h-6 w-6 -translate-y-1/2 items-center justify-center rounded-md text-[var(--text-muted)] transition-opacity hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] focus-visible:opacity-100 ${
            menuOpen || active ? "opacity-100" : "opacity-0 group-hover:opacity-100"
          }`}
        >
          <MoreHorizontal className="h-3.5 w-3.5" aria-hidden="true" />
        </Menu.Trigger>
        <Menu.Portal>
          <Menu.Positioner
            side="right"
            align="start"
            sideOffset={6}
            className="z-[90]"
          >
            <Menu.Popup className="popover-surface min-w-[150px] origin-[var(--transform-origin)] rounded-xl p-1.5 outline-none transition-[opacity,transform] duration-100 data-[starting-style]:scale-95 data-[starting-style]:opacity-0 data-[ending-style]:scale-95 data-[ending-style]:opacity-0">
              <Menu.Item
                className={MENU_ITEM_CLASS}
                onClick={() => {
                  setMenuOpen(false);
                  startRename();
                }}
              >
                <Pencil className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>{t("renameSession")}</span>
              </Menu.Item>
              <Menu.Item
                className={MENU_ITEM_CLASS}
                onClick={() => {
                  void onArchive(session.id, !isArchived);
                }}
              >
                {isArchived ? (
                  <ArchiveRestore
                    className="h-3.5 w-3.5 shrink-0"
                    aria-hidden="true"
                  />
                ) : (
                  <Archive className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                )}
                <span>
                  {isArchived ? t("unarchiveSession") : t("archiveSession")}
                </span>
              </Menu.Item>
              <Menu.Item
                className={`${MENU_ITEM_CLASS} text-[var(--status-error)] data-[highlighted]:bg-[rgba(220,38,38,0.08)] data-[highlighted]:text-[var(--status-error)]`}
                onClick={() => {
                  void onDelete(session.id);
                }}
              >
                <Trash2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>{t("delete")}</span>
              </Menu.Item>
            </Menu.Popup>
          </Menu.Positioner>
        </Menu.Portal>
      </Menu.Root>
    </div>
  );
});
