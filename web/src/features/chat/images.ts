import type { ImageInput } from "../../api/types";

export const SUPPORTED_IMAGE_MIME_TYPES = [
  "image/png",
  "image/jpeg",
  "image/webp",
  "image/gif",
] as const;

export type SupportedImageMimeType =
  (typeof SUPPORTED_IMAGE_MIME_TYPES)[number];

export const MAX_IMAGE_BYTES = 8 * 1024 * 1024;
export const MAX_IMAGES_PER_MESSAGE = 4;

/** Client-local image attachment with a stable id for React lists. */
export interface PendingImage extends ImageInput {
  id: string;
}

/** Minimal file metadata needed to validate a selection before reading it. */
export interface ImageFileLike {
  name?: string;
  type: string;
  size: number;
}

export type ImageValidationError =
  | "unsupported_type"
  | "too_large"
  | "empty"
  | "too_many";

export interface ImageSelectionIssue {
  error: ImageValidationError;
  name?: string;
}

export interface ImageSelectionResult<
  T extends ImageFileLike = ImageFileLike,
> {
  accepted: T[];
  issues: ImageSelectionIssue[];
}

export function isSupportedImageMimeType(
  mimeType: string,
): mimeType is SupportedImageMimeType {
  return (SUPPORTED_IMAGE_MIME_TYPES as readonly string[]).includes(mimeType);
}

/**
 * Validates one file from its metadata only, so oversized selections are
 * rejected before any base64/data-URL decoding happens.
 */
export function validateImageFile(
  file: ImageFileLike,
): ImageValidationError | null {
  if (!isSupportedImageMimeType(file.type)) return "unsupported_type";
  if (!Number.isFinite(file.size) || file.size <= 0) return "empty";
  if (file.size > MAX_IMAGE_BYTES) return "too_large";
  return null;
}

/**
 * Splits a user selection into files that may be attached now and issues to
 * report. Existing attachments count toward `MAX_IMAGES_PER_MESSAGE`; excess
 * files are reported as `too_many` rather than silently truncated.
 */
export function validateImageSelection<T extends ImageFileLike>(
  existingCount: number,
  files: readonly T[],
): ImageSelectionResult<T> {
  const accepted: T[] = [];
  const issues: ImageSelectionIssue[] = [];
  const used = Math.max(0, existingCount);
  let remaining = Math.max(0, MAX_IMAGES_PER_MESSAGE - used);
  for (const file of files) {
    const error = validateImageFile(file);
    if (error) {
      issues.push({ error, name: file.name });
      continue;
    }
    if (remaining <= 0) {
      issues.push({ error: "too_many", name: file.name });
      continue;
    }
    accepted.push(file);
    remaining -= 1;
  }
  return { accepted, issues };
}

/** Decoded byte length of a base64 string without allocating a buffer. */
export function base64DecodedByteLength(base64: string): number {
  const clean = base64.replace(/\s+/g, "");
  if (clean.length === 0) return 0;
  let padding = 0;
  if (clean.endsWith("==")) padding = 2;
  else if (clean.endsWith("=")) padding = 1;
  return Math.floor((clean.length * 3) / 4) - padding;
}

export interface ParsedImageDataUrl {
  mime_type: string;
  data_base64: string;
}

/** Splits a `data:<mime>;base64,<payload>` URL into wire image fields. */
export function parseImageDataUrl(dataUrl: string): ParsedImageDataUrl | null {
  const comma = dataUrl.indexOf(",");
  if (comma === -1) return null;
  const header = dataUrl.slice(0, comma);
  const match = /^data:([^;,]+);base64$/i.exec(header);
  if (!match) return null;
  const mimeType = match[1]?.trim().toLowerCase() ?? "";
  const dataBase64 = dataUrl.slice(comma + 1).replace(/\s+/g, "");
  if (!mimeType || dataBase64.length === 0) return null;
  return { mime_type: mimeType, data_base64: dataBase64 };
}

let pendingImageCounter = 0;

export function createPendingImage(input: ImageInput): PendingImage {
  pendingImageCounter += 1;
  return {
    ...input,
    id: `img-${Date.now().toString(36)}-${pendingImageCounter.toString(36)}`,
  };
}

/**
 * Reads a browser `File` into the inline `ImageInput` wire shape. The file
 * size is checked up front and the decoded base64 length is verified after
 * reading so a mislabeled payload cannot exceed the server limit.
 */
export function fileToImageInput(file: File): Promise<ImageInput> {
  return new Promise((resolve, reject) => {
    if (!isSupportedImageMimeType(file.type)) {
      reject(new Error("unsupported_type"));
      return;
    }
    if (file.size <= 0) {
      reject(new Error("empty"));
      return;
    }
    if (file.size > MAX_IMAGE_BYTES) {
      reject(new Error("too_large"));
      return;
    }
    const reader = new FileReader();
    reader.onerror = () => reject(new Error("read_failed"));
    reader.onload = () => {
      const raw = typeof reader.result === "string" ? reader.result : "";
      const parsed = parseImageDataUrl(raw);
      if (!parsed) {
        reject(new Error("read_failed"));
        return;
      }
      if (!isSupportedImageMimeType(parsed.mime_type)) {
        reject(new Error("unsupported_type"));
        return;
      }
      if (base64DecodedByteLength(parsed.data_base64) > MAX_IMAGE_BYTES) {
        reject(new Error("too_large"));
        return;
      }
      const name = file.name.trim();
      resolve({
        mime_type: parsed.mime_type,
        data_base64: parsed.data_base64,
        ...(name ? { name } : {}),
      });
    };
    reader.readAsDataURL(file);
  });
}

/** Strips client-only ids before posting to the backend. */
export function pendingImageToInput(image: PendingImage): ImageInput {
  const input: ImageInput = {
    mime_type: image.mime_type,
    data_base64: image.data_base64,
  };
  if (image.name) input.name = image.name;
  return input;
}

export function imageDataUrl(image: {
  mime_type: string;
  data_base64: string;
}): string {
  return `data:${image.mime_type};base64,${image.data_base64}`;
}
