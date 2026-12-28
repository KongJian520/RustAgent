import { useEffect, useRef } from "react";
import { openEventStream } from "../api/events";
import type {
  DurableEventEnvelope,
  ResyncPayload,
  StreamDeltaPayload,
} from "../api/types";
import type { ConnectionStatus } from "../features/chat/chatReducer";

interface UseEventStreamOptions {
  enabled: boolean;
  connectionKey: number;
  afterSeq: number;
  onStatusChange: (status: ConnectionStatus) => void;
  onSessionEvent: (envelope: DurableEventEnvelope) => void;
  onStreamDelta: (delta: StreamDeltaPayload) => void;
  onResync: (payload: ResyncPayload) => void;
}

/**
 * Manages the `EventSource` lifecycle within React effects so StrictMode
 * remounts never leave duplicate subscriptions open.
 */
export function useEventStream({
  enabled,
  connectionKey,
  afterSeq,
  onStatusChange,
  onSessionEvent,
  onStreamDelta,
  onResync,
}: UseEventStreamOptions) {
  const callbacksRef = useRef({
    onStatusChange,
    onSessionEvent,
    onStreamDelta,
    onResync,
  });
  callbacksRef.current = {
    onStatusChange,
    onSessionEvent,
    onStreamDelta,
    onResync,
  };

  useEffect(() => {
    if (!enabled) return;
    callbacksRef.current.onStatusChange("connecting");

    const close = openEventStream({
      afterSeq,
      onOpen: () => callbacksRef.current.onStatusChange("open"),
      onError: () => callbacksRef.current.onStatusChange("reconnecting"),
      onSessionEvent: (envelope) =>
        callbacksRef.current.onSessionEvent(envelope),
      onStreamDelta: (delta) => callbacksRef.current.onStreamDelta(delta),
      onResync: (payload) => {
        close();
        callbacksRef.current.onResync(payload);
      },
    });

    return close;
  }, [enabled, connectionKey, afterSeq]);
}
