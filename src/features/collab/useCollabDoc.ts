import { useCallback, useEffect, useEffectEvent, useRef, useState } from "react";
import * as Y from "yjs";
import { collabClose, collabFlush, collabOpen, collabPush, toAppError, type AppError, type CollabReason } from "@/lib/ipc";
import { decodeFrame, type Frame } from "./frame";

export type PresenceUser = { id: string; name: string };
export type GoneReason = "deleted" | "hidden" | "unsupported";

export type CollabDoc = {
  status: "opening" | "open" | "error";
  session: string | null;
  /** Why: reset이 오면 새 Y.Doc으로 바뀐다. 편집기는 이 값이 바뀌면 다시 만든다 */
  doc: Y.Doc | null;
  docId: string | null;
  path: string | null;
  title: string | null;
  editable: boolean;
  reason: CollabReason | null;
  presence: PresenceUser[];
  gone: GoneReason | null;
  error: AppError | null;
  /** 지금 Y.Doc을 만든 이유. reset이면 편집기가 본문에 포커스를 둔다 */
  source: "open" | "ready" | "reset" | null;
  /** 보내지 않은 로컬 변경을 보내고 로컬 저장(fsync)까지 기다린다 */
  flush: () => Promise<void>;
};

type CollabState = Omit<CollabDoc, "flush">;

const OPENING: CollabState = {
  status: "opening",
  session: null,
  doc: null,
  docId: null,
  path: null,
  title: null,
  editable: false,
  reason: null,
  presence: [],
  gone: null,
  error: null,
  source: null,
};

// Why: 서버·다른 세션에서 온 update를 표시한다. 이 origin의 update는 다시 보내지 않는다(echo 없음).
const REMOTE = Symbol("collab-remote");
// Why: 보내는 중에 쌓인 update가 이보다 많으면 1개로 합쳐 보낸다. 빠른 입력에서도 push 수가 늘지 않는다.
const MERGE_AT = 4;

type Live = {
  session: string | null;
  doc: Y.Doc | null;
  editable: boolean;
  seq: number;
  queue: Uint8Array[];
  sending: Promise<void> | null;
  /** push가 바뀐 세션 오류를 받았다(reset을 받지 못한 경우) */
  onStale: (session: string) => void;
};

function drain(live: Live): Promise<void> {
  if (live.sending) return live.sending;
  const run = async () => {
    while (live.queue.length > 0 && live.session !== null) {
      const batch = live.queue.length > MERGE_AT ? live.queue.splice(0) : live.queue.splice(0, 1);
      const update = batch.length === 1 ? batch[0] : Y.mergeUpdates(batch);
      live.seq += 1;
      const session = live.session;
      try {
        await collabPush(session, live.seq, update);
      } catch (e) {
        // Why: CONFLICT = 이미 바뀐 세션이다. 문서를 다시 연다. 그 밖(디스크 오류)은 flush가 알린다.
        if (toAppError(e).code === "CONFLICT") live.onStale(session);
      }
    }
  };
  live.sending = run().finally(() => {
    live.sending = null;
    if (live.queue.length > 0 && live.session !== null) void drain(live);
  });
  return live.sending;
}

function reasonOf(json: Record<string, unknown>): CollabReason | null {
  return typeof json.reason === "string" ? (json.reason as CollabReason) : null;
}

function usersOf(json: Record<string, unknown>): PresenceUser[] {
  if (!Array.isArray(json.users)) return [];
  return json.users.filter(
    (u): u is PresenceUser => typeof u === "object" && u !== null && typeof u.id === "string" && typeof u.name === "string",
  );
}

function goneOf(json: Record<string, unknown>): GoneReason {
  return json.reason === "hidden" || json.reason === "unsupported" ? json.reason : "deleted";
}

/**
 * 세션 channel ↔ Y.Doc. 남의 update는 다시 보내지 않고, 읽기 전용이면 로컬 변경을 보내지 않는다.
 * `canSend` = 서버 권한(링크)으로 이 문서를 바꿀 수 있는지.
 */
export function useCollabDoc(path: string, docId: string | null, canSend = true): CollabDoc {
  const [state, setState] = useState<CollabState>(OPENING);
  const [opening, setOpening] = useState(0);
  const live = useRef<Live | null>(null);
  const open = useEffectEvent((onMessage: (message: ArrayBuffer) => void) => collabOpen(path, docId, onMessage));
  const sendAllowed = useEffectEvent(() => canSend);
  // Why: 세션은 docId에 묶인다. 이름 변경·이동으로 경로만 바뀌면 다시 열지 않는다. docId가 없는 문서만 경로로 연다.
  const openKey = docId ?? `path:${path}`;

  useEffect(() => {
    let closed = false;
    const current: Live = {
      session: null,
      doc: null,
      editable: false,
      seq: 0,
      queue: [],
      sending: null,
      onStale: (session) => {
        if (!closed && current.session === session) setOpening((n) => n + 1);
      },
    };
    live.current = current;
    let early: ArrayBuffer[] | null = [];
    let detach: (() => void) | null = null;

    function adopt(update: Uint8Array): Y.Doc {
      detach?.();
      const doc = new Y.Doc();
      Y.applyUpdate(doc, update, REMOTE);
      const onUpdate = (change: Uint8Array, origin: unknown) => {
        if (origin === REMOTE || closed || !current.editable || !sendAllowed()) return;
        current.queue.push(change);
        void drain(current);
      };
      doc.on("update", onUpdate);
      detach = () => doc.off("update", onUpdate);
      current.doc = doc;
      return doc;
    }

    function handle(message: ArrayBuffer) {
      if (closed) return;
      if (early) {
        early.push(message);
        return;
      }
      let frame: Frame;
      try {
        frame = decodeFrame(message);
      } catch {
        return;
      }
      const json = (typeof frame.json === "object" && frame.json !== null ? frame.json : {}) as Record<string, unknown>;
      switch (frame.kind) {
        case "update":
          if (current.doc) Y.applyUpdate(current.doc, frame.bin, REMOTE);
          break;
        case "ready": {
          // Why: 연결 전에 보인 내용은 파일에서 만든 임시 상태다. 합치지 않고 서버 상태로 바꾼다.
          current.editable = json.editable === true;
          const doc = adopt(frame.bin);
          setState((s) => ({ ...s, doc, editable: current.editable, reason: reasonOf(json), source: "ready" }));
          break;
        }
        case "reset": {
          // Why: Rust가 로컬 Y를 서버 상태로 다시 만들었다. 옛 세션의 남은 변경은 백업되었으므로 버린다.
          current.queue = [];
          current.seq = 0;
          current.session = typeof json.session === "string" ? json.session : current.session;
          current.editable = json.editable === true;
          const doc = adopt(frame.bin);
          setState((s) => ({
            ...s,
            doc,
            session: current.session,
            editable: current.editable,
            reason: reasonOf(json),
            source: "reset",
          }));
          break;
        }
        case "access":
          current.editable = json.editable === true;
          setState((s) => ({ ...s, editable: current.editable, reason: reasonOf(json) }));
          break;
        case "presence":
          setState((s) => ({ ...s, presence: usersOf(json) }));
          break;
        case "gone":
          current.editable = false;
          setState((s) => ({ ...s, editable: false, gone: goneOf(json) }));
          break;
        default:
          break;
      }
    }

    open(handle).then(
      (result) => {
        if (closed) {
          void collabClose(result.session).catch(() => {});
          return;
        }
        current.session = result.session;
        current.editable = result.editable;
        const doc = adopt(result.update);
        setState({
          ...OPENING,
          status: "open",
          session: result.session,
          doc,
          docId: result.docId,
          path: result.path,
          title: result.title,
          editable: result.editable,
          reason: result.reason ?? null,
          source: "open",
        });
        const waiting = early ?? [];
        early = null;
        waiting.forEach(handle);
      },
      (e: unknown) => {
        if (closed) return;
        early = null;
        setState({ ...OPENING, status: "error", error: toAppError(e) });
      },
    );

    return () => {
      closed = true;
      detach?.();
      // Why: 닫기 전에 남은 로컬 변경을 보낸다. Rust는 서버 저장 전이면 로컬 Y를 남긴다.
      void drain(current).finally(() => {
        if (current.session !== null) void collabClose(current.session).catch(() => {});
      });
    };
  }, [openKey, opening]);

  const flush = useCallback(async () => {
    const current = live.current;
    if (!current) return;
    await drain(current);
    if (current.session !== null) await collabFlush(current.session);
  }, []);

  return { ...state, flush };
}
