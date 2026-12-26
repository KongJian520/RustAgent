import { useMemo } from "react";
import {
  useExternalStoreRuntime,
  type AppendMessage,
  type AttachmentAdapter,
  type CompleteAttachment,
  type PendingAttachment,
  type ThreadMessageLike,
} from "@assistant-ui/react";
import { useWorkbenchStore } from "../store/workbenchStore";
import type { ChatMessageRecord, UploadedFileItem } from "../types/protocol";

type MessagePart = Exclude<ThreadMessageLike["content"], string>[number];

const UPLOADED_ATTACHMENT_MIME = "application/x-rustagent-upload+json";

function convertMessage(msg: ChatMessageRecord): ThreadMessageLike {
  if (msg.role === "user") {
    return {
      id: msg.id,
      role: "user",
      content: [{ type: "text", text: msg.text }],
      metadata: {
        custom: {
          tag: msg.tag,
          attachments: msg.attachments ?? [],
        },
      },
    };
  }

  const parts: MessagePart[] = [];
  const toolById = new Map((msg.tools ?? []).map((t) => [t.id, t]));

  for (const entry of msg.parts ?? []) {
    if (entry.type === "reasoning") {
      if (entry.text) {
        parts.push({ type: "reasoning", text: entry.text });
      }
    } else if (entry.type === "text") {
      if (entry.text) {
        parts.push({ type: "text", text: entry.text });
      }
    } else if (entry.type === "tool") {
      const tool = toolById.get(entry.callId);
      if (tool) {
        parts.push({
          type: "tool-call",
          toolCallId: tool.id,
          toolName: tool.name,
          args: {
            summary: tool.summary,
            effect: tool.effect,
            status: tool.status,
            rawArgs: tool.argsJson ?? "",
            artifactPath: tool.artifactPath ?? "",
          },
          argsText: tool.argsJson ?? JSON.stringify({ summary: tool.summary, effect: tool.effect }),
          result: tool.output,
        });
      }
    }
  }

  return {
    id: msg.id,
    role: "assistant",
    content: parts,
    metadata: {
      custom: {
        model: msg.model,
        createdAtMs: msg.createdAtMs,
        reasoningDuration: msg.reasoningDuration,
        tools: msg.tools,
      },
    },
  };
}

function extractUploadedAttachments(message: AppendMessage): UploadedFileItem[] {
  const items: UploadedFileItem[] = [];
  for (const att of message.attachments ?? []) {
    if (!("content" in att) || !Array.isArray(att.content)) continue;
    for (const part of att.content) {
      if (
        part.type === "file" &&
        part.mimeType === UPLOADED_ATTACHMENT_MIME &&
        typeof part.data === "string"
      ) {
        try {
          items.push(JSON.parse(part.data) as UploadedFileItem);
        } catch {
          // Ignore malformed metadata
        }
      }
    }
  }
  return items;
}

export function useReadOnlyThreadRuntime(
  messages: ChatMessageRecord[],
  isRunning = false,
) {
  return useExternalStoreRuntime<ChatMessageRecord>({
    isRunning,
    messages,
    convertMessage,
    onNew: async () => {
      // Read-only thread: ignore user submissions.
    },
  });
}

export function useWorkbenchRuntime() {
  const sessions = useWorkbenchStore((s) => s.sessions);
  const activeSessionId = useWorkbenchStore((s) => s.activeSessionId);
  const interjectMode = useWorkbenchStore((s) => s.interjectMode);
  const sendSteering = useWorkbenchStore((s) => s.sendSteering);
  const uploadSessionFiles = useWorkbenchStore((s) => s.uploadSessionFiles);

  const activeSession = useMemo(
    () => sessions.find((s) => s.id === activeSessionId) ?? sessions[0],
    [sessions, activeSessionId],
  );

  const attachmentAdapter = useMemo<AttachmentAdapter>(
    () => ({
      accept: "*",
      async add({ file }): Promise<PendingAttachment> {
        const isImage = file.type.startsWith("image/");
        return {
          id: `att-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
          type: isImage ? "image" : "file",
          name: file.name,
          contentType: file.type || "application/octet-stream",
          file,
          status: { type: "requires-action", reason: "composer-send" },
        };
      },
      async remove() {
        // Pending files are only uploaded on send.
      },
      async send(attachment: PendingAttachment): Promise<CompleteAttachment> {
        const targetSessionId = useWorkbenchStore.getState().activeSessionId;
        if (!targetSessionId) {
          throw new Error("当前没有活动会话，无法上传文件");
        }
        const res = await uploadSessionFiles(targetSessionId, [attachment.file]);
        if (!res.ok || res.files.length === 0) {
          throw new Error(res.error ?? "文件上传失败");
        }
        const uploaded = res.files[0];
        return {
          id: attachment.id,
          type: attachment.type,
          name: uploaded.name,
          contentType: uploaded.mime,
          status: { type: "complete" },
          content: [
            {
              type: "file",
              filename: uploaded.name,
              mimeType: UPLOADED_ATTACHMENT_MIME,
              data: JSON.stringify(uploaded),
            },
          ],
        };
      },
    }),
    [uploadSessionFiles],
  );

  const onNew = async (message: AppendMessage) => {
    const textPart = message.content.find((p) => p.type === "text");
    const rawText = textPart && "text" in textPart ? textPart.text : "";
    const uploadedAttachments = extractUploadedAttachments(message);

    // Parse assistant-ui directive chips like `:command[/hint]{name=hint}`
    let parsedIntent: "hint" | "dispatch" | "progress" | undefined;
    const cleanedText = rawText
      .replace(/:command\[[^\]]*\]\{[^}]*name=(hint|dispatch|progress)[^}]*\}\s*/g, (_, name: string) => {
        parsedIntent = name as "hint" | "dispatch" | "progress";
        return "";
      })
      .trim();

    if (parsedIntent === "progress" && !cleanedText && uploadedAttachments.length === 0) {
      await sendSteering("汇报当前黑板进展与已确认事实", "progress");
      return;
    }
    await sendSteering(cleanedText || rawText, parsedIntent ?? "hint", uploadedAttachments);
  };

  return useExternalStoreRuntime<ChatMessageRecord>({
    isRunning: interjectMode === "wait" && activeSession?.status === "running",
    messages: activeSession?.messages ?? [],
    convertMessage,
    onNew,
    adapters: {
      attachments: attachmentAdapter,
    },
  });
}
