import type { JSONContent } from "@tiptap/core";
import { yXmlFragmentToProsemirrorJSON } from "@tiptap/y-tiptap";
import { useCallback, useEffect, useEffectEvent, useRef, useState } from "react";
import type * as Y from "yjs";
import { serializeMarkdown } from "@/lib/markdown";
import { treeStatus } from "../api";
import { INITIAL_SNAPSHOT, LiveClient, type LiveConnection } from "./liveClient";
import type { GoneReason, PresenceUser } from "./protocol";

export type WebCollabDoc = {
  status: "opening" | "open";
  /** Why: reset이 오면 새 Y.Doc으로 바뀐다. 편집기는 이 값이 바뀌면 다시 만든다 */
  doc: Y.Doc | null;
  docId: string | null;
  path: string | null;
  title: string | null;
  editable: boolean;
  /** 서버 상태로 다시 만드는 중이다 */
  resetting: boolean;
  presence: PresenceUser[];
  gone: GoneReason | null;
  source: "open" | "reset" | null;
  connection: LiveConnection;
  offline: boolean;
  unavailable: boolean;
  tooLarge: boolean;
  joinRetrying: boolean;
  /** 서버에 저장되었다고 확인하지 못한 내 편집이 있다 */
  unsaved: boolean;
  /** 서버 상태로 다시 만들 때 버린 내 편집(본문 Markdown) */
  lostChanges: string | null;
  dismissLost: () => void;
};

/** 본문 Y를 Markdown 글로 바꾼다. 사용자가 버려진 편집을 복사할 때 쓴다 */
export function bodyMarkdown(doc: Y.Doc): string {
  return serializeMarkdown(yXmlFragmentToProsemirrorJSON(doc.getXmlFragment("body")) as JSONContent);
}

/** 웹 문서 화면의 실시간 문서. 프로젝트당 연결 1개, 문서 1개를 연다 */
export function useWebCollabDoc(projectId: string, docId: string | null, onTree?: () => void): WebCollabDoc {
  const [snapshot, setSnapshot] = useState(INITIAL_SNAPSHOT);
  const client = useRef<LiveClient | null>(null);
  const latestDoc = useRef(docId);
  const treeChanged = useEffectEvent(() => onTree?.());

  useEffect(() => {
    latestDoc.current = docId;
  }, [docId]);

  useEffect(() => {
    const live = new LiveClient({
      projectId,
      checkTree: () => treeStatus(projectId),
      onTree: () => treeChanged(),
      describeLost: bodyMarkdown,
    });
    client.current = live;
    const unsubscribe = live.subscribe(() => setSnapshot(live.getSnapshot()));
    live.open(latestDoc.current);
    live.start();
    return () => {
      unsubscribe();
      live.dispose();
      if (client.current === live) client.current = null;
    };
  }, [projectId]);

  useEffect(() => {
    client.current?.open(docId);
  }, [docId]);

  const dismissLost = useCallback(() => client.current?.dismissLost(), []);

  return {
    status: snapshot.doc ? "open" : "opening",
    doc: snapshot.doc,
    docId: snapshot.docId,
    path: snapshot.path,
    title: snapshot.title,
    editable: snapshot.editable,
    resetting: snapshot.resetting,
    presence: snapshot.presence,
    gone: snapshot.gone,
    source: snapshot.source,
    connection: snapshot.connection,
    offline: snapshot.offline,
    unavailable: snapshot.unavailable,
    tooLarge: snapshot.tooLarge,
    joinRetrying: snapshot.joinRetrying,
    unsaved: snapshot.unsaved,
    lostChanges: snapshot.lost,
    dismissLost,
  };
}
