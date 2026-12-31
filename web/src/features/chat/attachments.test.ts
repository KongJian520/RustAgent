import { describe, expect, it } from "vitest";
import { formatFileSize, formatUploadedFilesPrompt } from "./attachments";

describe("formatFileSize", () => {
  it("formats bytes, kilobytes, and megabytes cleanly", () => {
    expect(formatFileSize(0)).toBe("0 B");
    expect(formatFileSize(512)).toBe("512 B");
    expect(formatFileSize(1536)).toBe("1.5 KB");
    expect(formatFileSize(12.5 * 1024 * 1024)).toBe("12.5 MB");
  });
});

describe("formatUploadedFilesPrompt", () => {
  it("returns trimmed text when no files are uploaded", () => {
    expect(formatUploadedFilesPrompt([], "  hello  ")).toBe("hello");
  });

  it("appends workspace paths and read_image hint for images", () => {
    const prompt = formatUploadedFilesPrompt(
      [
        {
          name: "easytier-cli.exe",
          relative_path: "uploads/easytier-cli.exe",
          size_bytes: 2 * 1024 * 1024,
          mime_type: "application/x-msdownload",
        },
        {
          name: "shot.png",
          relative_path: "uploads/shot.png",
          size_bytes: 4096,
          mime_type: "image/png",
        },
      ],
      "帮我分析这两个文件",
    );
    expect(prompt).toContain("帮我分析这两个文件");
    expect(prompt).toContain(
      "- `uploads/easytier-cli.exe` (2.0 MB, application/x-msdownload)",
    );
    expect(prompt).toContain(
      "- `uploads/shot.png` (4.0 KB, image/png — use `read_image` to inspect)",
    );
  });

  it("works when user sends files without accompanying text", () => {
    const prompt = formatUploadedFilesPrompt(
      [
        {
          name: "dump.bin",
          relative_path: "uploads/dump.bin",
          size_bytes: 128,
          mime_type: "application/octet-stream",
        },
      ],
      "   ",
    );
    expect(prompt).toBe(
      "[Uploaded files in workspace]\n- `uploads/dump.bin` (128 B, application/octet-stream)",
    );
  });
});
