import { describe, expect, it } from "vitest";
import {
  base64DecodedByteLength,
  createPendingImage,
  imageDataUrl,
  isSupportedImageMimeType,
  MAX_IMAGE_BYTES,
  MAX_IMAGES_PER_MESSAGE,
  parseImageDataUrl,
  pendingImageToInput,
  validateImageFile,
  validateImageSelection,
} from "./images";

describe("image helpers", () => {
  it("recognizes only the supported MIME types", () => {
    expect(isSupportedImageMimeType("image/png")).toBe(true);
    expect(isSupportedImageMimeType("image/jpeg")).toBe(true);
    expect(isSupportedImageMimeType("image/webp")).toBe(true);
    expect(isSupportedImageMimeType("image/gif")).toBe(true);
    expect(isSupportedImageMimeType("image/svg+xml")).toBe(false);
    expect(isSupportedImageMimeType("application/pdf")).toBe(false);
    expect(isSupportedImageMimeType("")).toBe(false);
  });

  it("validates file metadata against type, emptiness, and 8 MiB limit", () => {
    expect(validateImageFile({ type: "image/png", size: 1 })).toBeNull();
    expect(
      validateImageFile({ type: "image/png", size: MAX_IMAGE_BYTES }),
    ).toBeNull();
    expect(
      validateImageFile({ type: "image/png", size: MAX_IMAGE_BYTES + 1 }),
    ).toBe("too_large");
    expect(validateImageFile({ type: "image/bmp", size: 10 })).toBe(
      "unsupported_type",
    );
    expect(validateImageFile({ type: "image/png", size: 0 })).toBe("empty");
    expect(validateImageFile({ type: "image/png", size: -1 })).toBe("empty");
  });

  it("caps selections at four images including already attached ones", () => {
    const files = [
      { name: "a.png", type: "image/png", size: 10 },
      { name: "b.jpg", type: "image/jpeg", size: 10 },
      { name: "c.webp", type: "image/webp", size: 10 },
      { name: "d.gif", type: "image/gif", size: 10 },
      { name: "e.png", type: "image/png", size: 10 },
    ];
    const fromEmpty = validateImageSelection(0, files);
    expect(fromEmpty.accepted.map((file) => file.name)).toEqual([
      "a.png",
      "b.jpg",
      "c.webp",
      "d.gif",
    ]);
    expect(fromEmpty.issues).toEqual([{ error: "too_many", name: "e.png" }]);

    const withExisting = validateImageSelection(3, files.slice(0, 2));
    expect(withExisting.accepted.map((file) => file.name)).toEqual(["a.png"]);
    expect(withExisting.issues).toEqual([{ error: "too_many", name: "b.jpg" }]);

    const alreadyFull = validateImageSelection(MAX_IMAGES_PER_MESSAGE, files);
    expect(alreadyFull.accepted).toEqual([]);
    expect(alreadyFull.issues).toHaveLength(MAX_IMAGES_PER_MESSAGE + 1);
    expect(alreadyFull.issues[0]).toEqual({
      error: "too_many",
      name: "a.png",
    });
  });

  it("reports per-file issues before consuming attachment slots", () => {
    const result = validateImageSelection(0, [
      { name: "bad.svg", type: "image/svg+xml", size: 10 },
      { name: "huge.png", type: "image/png", size: MAX_IMAGE_BYTES + 1 },
      { name: "ok.png", type: "image/png", size: 10 },
    ]);
    expect(result.accepted.map((file) => file.name)).toEqual(["ok.png"]);
    expect(result.issues).toEqual([
      { error: "unsupported_type", name: "bad.svg" },
      { error: "too_large", name: "huge.png" },
    ]);
  });

  it("computes decoded base64 sizes without allocating", () => {
    expect(base64DecodedByteLength("")).toBe(0);
    expect(base64DecodedByteLength("AA==")).toBe(1);
    expect(base64DecodedByteLength("AAA=")).toBe(2);
    expect(base64DecodedByteLength("AAAA")).toBe(3);
    expect(base64DecodedByteLength("AA==\n")).toBe(1);
    expect(base64DecodedByteLength("A".repeat(4 * 1024))).toBe(3072);
  });

  it("parses base64 data URLs and rejects non-image or malformed payloads", () => {
    expect(parseImageDataUrl("data:image/png;base64,QUJD")).toEqual({
      mime_type: "image/png",
      data_base64: "QUJD",
    });
    expect(parseImageDataUrl("data:image/PNG;base64,QUJD")).toEqual({
      mime_type: "image/png",
      data_base64: "QUJD",
    });
    expect(parseImageDataUrl("data:image/png,raw")).toBeNull();
    expect(parseImageDataUrl("data:image/png;base64,")).toBeNull();
    expect(parseImageDataUrl("not-a-data-url")).toBeNull();
    expect(parseImageDataUrl("data:;base64,QUJD")).toBeNull();
  });

  it("keeps pending ids client-side and strips them from wire inputs", () => {
    const pending = createPendingImage({
      mime_type: "image/png",
      data_base64: "QUJD",
      name: "shot.png",
    });
    const second = createPendingImage({
      mime_type: "image/png",
      data_base64: "QUJD",
    });
    expect(pending.id).not.toBe(second.id);
    expect(pendingImageToInput(pending)).toEqual({
      mime_type: "image/png",
      data_base64: "QUJD",
      name: "shot.png",
    });
    expect(pendingImageToInput(second)).toEqual({
      mime_type: "image/png",
      data_base64: "QUJD",
    });
    expect(imageDataUrl(pending)).toBe("data:image/png;base64,QUJD");
  });
});
