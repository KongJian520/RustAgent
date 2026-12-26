export const API_TOKEN_STORAGE_KEY = "rustagent:api-token:v1";

export function loadApiToken(): string {
  try {
    const params = new URLSearchParams(window.location.search);
    const urlToken = params.get("token")?.trim();
    if (urlToken) {
      window.localStorage.setItem(API_TOKEN_STORAGE_KEY, urlToken);
      params.delete("token");
      const nextQuery = params.toString();
      const nextUrl = `${window.location.pathname}${nextQuery ? `?${nextQuery}` : ""}${window.location.hash}`;
      window.history.replaceState(null, "", nextUrl);
      return urlToken;
    }
    return window.localStorage.getItem(API_TOKEN_STORAGE_KEY)?.trim() ?? "";
  } catch {
    return "";
  }
}

export function saveApiToken(token: string): void {
  const trimmed = token.trim();
  try {
    if (trimmed) {
      window.localStorage.setItem(API_TOKEN_STORAGE_KEY, trimmed);
    } else {
      window.localStorage.removeItem(API_TOKEN_STORAGE_KEY);
    }
  } catch {
    // Ignore storage quota or private-mode errors
  }
}

export function withAuthHeaders(headers?: HeadersInit): Headers {
  const merged = new Headers(headers);
  const token = loadApiToken();
  if (token && !merged.has("Authorization")) {
    merged.set("Authorization", `Bearer ${token}`);
  }
  return merged;
}

export function apiFetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
  return fetch(input, {
    ...init,
    headers: withAuthHeaders(init?.headers),
  });
}

export function appendAuthTokenToUrl(url: string): string {
  const token = loadApiToken();
  if (!token) return url;
  const sep = url.includes("?") ? "&" : "?";
  return `${url}${sep}token=${encodeURIComponent(token)}`;
}
