const DRAFTS_STORAGE_KEY = "harness-chat-drafts-v1";
const MAX_STORED_DRAFTS = 30;
const MAX_DRAFT_CHARS = 32_000;

/**
 * Filters out empty entries, caps individual draft length, and bounds total
 * stored keys so `localStorage` stays small and predictable.
 */
export function sanitizeDraftsForStorage(
  drafts: Record<string, string>,
): Record<string, string> {
  const entries = Object.entries(drafts)
    .filter(([key, value]) => key.length > 0 && value.trim().length > 0)
    .slice(-MAX_STORED_DRAFTS);

  const out: Record<string, string> = {};
  for (const [key, value] of entries) {
    out[key] =
      value.length > MAX_DRAFT_CHARS ? value.slice(0, MAX_DRAFT_CHARS) : value;
  }
  return out;
}

export function loadStoredDrafts(
  storage: Pick<Storage, "getItem"> | null = typeof window !== "undefined"
    ? window.localStorage
    : null,
): Record<string, string> {
  if (!storage) return {};
  try {
    const raw = storage.getItem(DRAFTS_STORAGE_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {};
    }
    const clean: Record<string, string> = {};
    for (const [key, value] of Object.entries(parsed)) {
      if (typeof value === "string" && value.trim().length > 0) {
        clean[key] = value;
      }
    }
    return sanitizeDraftsForStorage(clean);
  } catch {
    return {};
  }
}

export function saveStoredDrafts(
  drafts: Record<string, string>,
  storage: Pick<Storage, "setItem" | "removeItem"> | null = typeof window !==
  "undefined"
    ? window.localStorage
    : null,
): void {
  if (!storage) return;
  try {
    const sanitized = sanitizeDraftsForStorage(drafts);
    if (Object.keys(sanitized).length === 0) {
      storage.removeItem(DRAFTS_STORAGE_KEY);
    } else {
      storage.setItem(DRAFTS_STORAGE_KEY, JSON.stringify(sanitized));
    }
  } catch {
    // Ignore storage quota or private-mode errors.
  }
}
