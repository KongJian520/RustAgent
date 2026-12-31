import type { ApiErrorEnvelope } from "./types";

export class ApiError extends Error {
  constructor(
    public readonly status: number,
    public readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "ApiError";
  }
}

const unauthorizedListeners = new Set<() => void>();

/**
 * Subscribes to 401 Unauthorized responses from protected `/api/*` endpoints.
 */
export function onUnauthorized(listener: () => void): () => void {
  unauthorizedListeners.add(listener);
  return () => {
    unauthorizedListeners.delete(listener);
  };
}

function notifyUnauthorized(): void {
  for (const listener of unauthorizedListeners) {
    listener();
  }
}

export interface RequestOptions {
  method?: string;
  body?: unknown;
  signal?: AbortSignal;
  headers?: Record<string, string>;
}

function isErrorEnvelope(value: unknown): value is ApiErrorEnvelope {
  if (typeof value !== "object" || value === null || !("error" in value)) {
    return false;
  }
  const err = (value as Record<string, unknown>).error;
  return (
    typeof err === "object" &&
    err !== null &&
    typeof (err as Record<string, unknown>).code === "string" &&
    typeof (err as Record<string, unknown>).message === "string"
  );
}

/**
 * Thin JSON HTTP helper using relative paths.
 *
 * Does not retry requests automatically, show toasts, or touch UI state.
 */
export async function apiRequest<T>(
  path: string,
  options: RequestOptions = {},
): Promise<T> {
  const headers: Record<string, string> = { ...options.headers };
  let body: BodyInit | undefined;

  if (options.body instanceof FormData) {
    body = options.body;
  } else if (options.body !== undefined) {
    headers["Content-Type"] = "application/json";
    body = JSON.stringify(options.body);
  }

  const response = await fetch(path, {
    method: options.method ?? "GET",
    headers,
    body,
    credentials: "same-origin",
    signal: options.signal,
  });

  if (response.status === 204) {
    return undefined as T;
  }

  const rawText = await response.text();
  let parsed: unknown;
  let parseFailed = false;

  if (rawText.length > 0) {
    try {
      parsed = JSON.parse(rawText) as unknown;
    } catch {
      parseFailed = true;
    }
  }

  if (!response.ok) {
    if (response.status === 401 && !path.startsWith("/api/auth/")) {
      notifyUnauthorized();
    }
    if (!parseFailed && isErrorEnvelope(parsed)) {
      throw new ApiError(
        response.status,
        parsed.error.code,
        parsed.error.message,
      );
    }
    const fallbackMessage = rawText.trim() || `HTTP ${response.status}`;
    throw new ApiError(response.status, "http_error", fallbackMessage);
  }

  if (parseFailed) {
    throw new ApiError(
      response.status,
      "invalid_json",
      "Server returned invalid JSON",
    );
  }

  return parsed as T;
}

export interface UploadProgress {
  loaded: number;
  total: number;
  /** Integer percentage in [0, 100]. */
  percent: number;
}

export interface UploadRequestOptions {
  formData: FormData;
  onProgress?: (progress: UploadProgress) => void;
  signal?: AbortSignal;
}

/**
 * Multipart upload helper backed by `XMLHttpRequest` so callers receive real
 * byte-level upload progress events and can cancel in-flight transfers.
 */
export function apiUploadWithProgress<T>(
  path: string,
  options: UploadRequestOptions,
): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    if (options.signal?.aborted) {
      reject(new DOMException("Upload aborted", "AbortError"));
      return;
    }

    const xhr = new XMLHttpRequest();
    xhr.open("POST", path, true);
    xhr.withCredentials = true;

    const cleanup = () => {
      options.signal?.removeEventListener("abort", handleAbort);
    };

    const handleAbort = () => {
      xhr.abort();
    };
    options.signal?.addEventListener("abort", handleAbort, { once: true });

    xhr.upload.addEventListener("progress", (event) => {
      if (!options.onProgress || !event.lengthComputable || event.total <= 0) {
        return;
      }
      const percent = Math.min(
        100,
        Math.max(0, Math.round((event.loaded / event.total) * 100)),
      );
      options.onProgress({
        loaded: event.loaded,
        total: event.total,
        percent,
      });
    });

    xhr.addEventListener("load", () => {
      cleanup();
      const rawText = xhr.responseText ?? "";
      let parsed: unknown;
      let parseFailed = false;
      if (rawText.length > 0) {
        try {
          parsed = JSON.parse(rawText) as unknown;
        } catch {
          parseFailed = true;
        }
      }

      if (xhr.status < 200 || xhr.status >= 300) {
        if (xhr.status === 401 && !path.startsWith("/api/auth/")) {
          notifyUnauthorized();
        }
        if (!parseFailed && isErrorEnvelope(parsed)) {
          reject(
            new ApiError(xhr.status, parsed.error.code, parsed.error.message),
          );
          return;
        }
        const fallbackMessage = rawText.trim() || `HTTP ${xhr.status}`;
        reject(new ApiError(xhr.status, "http_error", fallbackMessage));
        return;
      }

      if (parseFailed) {
        reject(
          new ApiError(
            xhr.status,
            "invalid_json",
            "Server returned invalid JSON",
          ),
        );
        return;
      }

      resolve(parsed as T);
    });

    xhr.addEventListener("error", () => {
      cleanup();
      reject(new ApiError(0, "network_error", "Network error during upload"));
    });

    xhr.addEventListener("abort", () => {
      cleanup();
      reject(new DOMException("Upload aborted", "AbortError"));
    });

    xhr.send(options.formData);
  });
}
