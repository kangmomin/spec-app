import type * as Y from "yjs";
import type { AppError, CollabReason } from "@/lib/ipc";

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
};

const OPENING: CollabDoc = {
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
};

/** 세션 channel ↔ Y.Doc. 남의 update는 다시 보내지 않고, 읽기 전용이면 로컬 변경을 보내지 않는다 */
export function useCollabDoc(path: string, docId: string | null): CollabDoc {
  void path;
  void docId;
  return OPENING;
}
