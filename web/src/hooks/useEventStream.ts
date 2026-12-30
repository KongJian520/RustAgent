import { useEffect, useRef } from "react";
import { openEventStream } from "../api/events";
import type {
  ApprovalResolvedPayload,
  DurableEventEnvelope,
  PendingApproval,
  ResyncPayload,
  StreamDeltaPayload,
} from "../api/types";
import type { ConnectionStatus } from "../features/chat/chatReducer";

interface UseEventStreamOptions {
  sessionId: string | null;
  connectionKey: number;
  afterSeq: number | null;
  onStatusChange: (status: ConnectionStatus) => void;
  onClosed?: (sessionId: string) => void;
  onSessionEvent: (envelope: DurableEventEnvelope) => void;
  onStreamDelta: (delta: StreamDeltaPayload) => void;
  onResync: (sessionId: string, payload: ResyncPayload) => void;
  onApprovalRequested?: (approval: PendingApproval) => void;
  onApprovalResolved?: (payload: ApprovalResolvedPayload) => void;
  onParseError?: (
    sessionId: string,
    eventName: string,
    rawData: string,
    error: unknown,
  ) => void;
}

/**
 * Manages the per-session `EventSource` lifecycle within React effects so
 * StrictMode remounts never leave duplicate subscriptions open. Only the
 * session with a known snapshot cursor holds an open connection; switching
 * sessions or clearing the cursor closes the previous one.
 */
export function useEventStream({
  sessionId,
  connectionKey,
  afterSeq,
  onStatusChange,
  onClosed,
  onSessionEvent,
  onStreamDelta,
  onResync,
  onApprovalRequested,
  onApprovalResolved,
  onParseError,
}: UseEventStreamOptions) {
  const callbacksRef = useRef({
    onStatusChange,
    onClosed,
    onSessionEvent,
    onStreamDelta,
    onResync,
    onApprovalRequested,
    onApprovalResolved,
    onParseError,
  });
  callbacksRef.current = {
    onStatusChange,
    onClosed,
    onSessionEvent,
    onStreamDelta,
    onResync,
    onApprovalRequested,
    onApprovalResolved,
    onParseError,
  };

  useEffect(() => {
    void connectionKey;
    if (!sessionId || afterSeq === null) return;
    callbacksRef.current.onStatusChange("connecting");

    const close = openEventStream({
      sessionId,
      afterSeq,
      onOpen: () => callbacksRef.current.onStatusChange("open"),
      onError: () => callbacksRef.current.onStatusChange("reconnecting"),
      onClosed: () => callbacksRef.current.onClosed?.(sessionId),
      onSessionEvent: (envelope) =>
        callbacksRef.current.onSessionEvent(envelope),
      onStreamDelta: (delta) => callbacksRef.current.onStreamDelta(delta),
      onApprovalRequested: (approval) =>
        callbacksRef.current.onApprovalRequested?.(approval),
      onApprovalResolved: (payload) =>
        callbacksRef.current.onApprovalResolved?.(payload),
      onParseError: (eventName, rawData, error) =>
        callbacksRef.current.onParseError?.(
          sessionId,
          eventName,
          rawData,
          error,
        ),
      onResync: (payload) => {
        close();
        callbacksRef.current.onResync(sessionId, payload);
      },
    });

    return close;
  }, [sessionId, connectionKey, afterSeq]);
}
