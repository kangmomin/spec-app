import type { AnyExtension } from "@tiptap/core";
import { EditorContent, useEditor, type Editor } from "@tiptap/react";
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from "react";
import type * as Y from "yjs";
import { EditorToolbar } from "@/features/editor/EditorToolbar";
import { EDITOR_PROPS, readOnlyProps } from "@/features/editor/editorProps";
import { DOC_STATUSES, type DocStatus } from "@/lib/docStatus";
import type { DocMeta } from "@/lib/ipc";
import "@/features/editor/editor.css";
import { Presence } from "./Presence";
import type { PresenceUser } from "./useCollabDoc";

/** 편집기가 내려가는 순간의 포커스 위치. 다음 편집기가 읽는다 */
export type LeftFocus = { inside: boolean; idle: boolean };

export type CollabBodyProps = {
  doc: Y.Doc;
  docId: string;
  title: string;
  readOnly: boolean;
  /** 읽기 전용인 이유. 본문·속성·도구 모음이 이 글을 설명으로 쓴다 */
  reason: string | null;
  /** 이유 위에 보이는 안내 */
  notice?: string | null;
  presence: PresenceUser[];
  fromReset: boolean;
  rootRef: RefObject<HTMLDivElement | null>;
  leftFocus: RefObject<LeftFocus>;
  /** 새 편집기가 생길 때 부른다. 돌려준 함수는 편집기가 바뀌거나 내려갈 때 부른다 */
  onEditor?: (editor: Editor) => (() => void) | void;
  extensions: (doc: Y.Doc) => AnyExtension[];
  /** Why: 웹은 CSP로 인라인 <style>을 막는다. 기본 규칙은 editor.css에 있다 */
  injectCSS?: boolean;
  /** stacked = 속성·도구 모음·본문을 위에서 아래로(앱). columns = 본문 옆에 속성(웹) */
  layout?: "stacked" | "columns";
  renderProperties: (meta: DocMeta, onChange: (meta: DocMeta) => void, readOnly: boolean) => ReactNode;
};

/** 협업 문서의 본문·속성·도구 모음. 연결·권한은 모르고 받은 Y.Doc만 그린다 */
export function CollabBody({
  doc,
  docId,
  title,
  readOnly,
  reason,
  notice = null,
  presence,
  fromReset,
  rootRef,
  leftFocus,
  onEditor,
  extensions: makeExtensions,
  injectCSS = true,
  layout = "stacked",
  renderProperties,
}: CollabBodyProps) {
  const reasonId = useId();
  const editable = !readOnly;
  const editorProps = useMemo(() => (editable ? EDITOR_PROPS : readOnlyProps(reasonId)), [editable, reasonId]);
  const [extensions] = useState(() => makeExtensions(doc));
  const controlsRef = useRef<HTMLDivElement>(null);
  const propertiesRef = useRef<HTMLDivElement>(null);
  const toolbarFocused = useRef(false);
  const [meta, setMeta] = useState(() => readMeta(doc, docId, title));
  const columns = layout === "columns";

  const editor = useEditor({ extensions, editable, editorProps, injectCSS });

  useEffect(() => {
    // Why: 읽기 전용 전환은 변경이 아니므로 update를 보내지 않는다.
    editor.setEditable(editable, false);
  }, [editor, editable]);

  // Why: 속성·도구가 비활성이 되면 그 안의 포커스를 잃는다. 브라우저가 포커스를 치우기 전에 본문으로 옮긴다.
  // 웹은 도구 모음을 숨기므로 그 안에 있던 포커스는 이미 사라졌다. 기억한 위치로 판단한다.
  useLayoutEffect(() => {
    if (editable || editor.isDestroyed) return;
    const active = document.activeElement;
    const lostToolbar = columns && toolbarFocused.current && (active === null || active === document.body);
    toolbarFocused.current = false;
    if (controlsRef.current?.contains(active) || propertiesRef.current?.contains(active) || lostToolbar) {
      editor.view.dom.focus();
    }
  }, [editor, editable, columns]);

  const fromResetRef = useRef(fromReset);
  // Why: 옛 편집기 안에 있던 포커스만 되돌린다. reset은 아무 곳에도 포커스가 없을 때도 본문에 준다. 다른 곳의 포커스는 빼앗지 않는다.
  useEffect(() => {
    const left = leftFocus.current;
    leftFocus.current = { inside: false, idle: false };
    if ((left.inside || (fromResetRef.current && left.idle)) && !editor.isDestroyed) editor.view.dom.focus();
  }, [editor, leftFocus]);

  // Why: reset·ready로 편집기를 새로 그리면 옛 DOM과 함께 포커스가 사라진다. DOM을 떼기 전에 포커스 위치를 남긴다.
  useLayoutEffect(() => {
    const root = rootRef.current;
    return () => {
      const active = document.activeElement;
      leftFocus.current = { inside: root?.contains(active) ?? false, idle: active === null || active === document.body };
    };
  }, [rootRef, leftFocus]);

  useEffect(() => onEditor?.(editor), [editor, onEditor]);

  // Why: 남의 속성 변경은 패널을 새로 그리지 않고 값만 바꾼다. 입력 중인 칸의 포커스와 글자를 지킨다.
  useEffect(() => {
    const map = doc.getMap("meta");
    const reread = () => setMeta(readMeta(doc, docId, title));
    reread();
    map.observe(reread);
    return () => map.unobserve(reread);
  }, [doc, docId, title]);

  function changeMeta(next: DocMeta) {
    const map = doc.getMap("meta");
    // Why: 바뀐 키만 쓴다. 다른 사람이 동시에 바꾼 다른 키를 덮지 않는다.
    doc.transact(() => {
      for (const key of META_KEYS) {
        if (!sameValue(next[key], meta[key])) map.set(key, next[key]);
      }
    });
  }

  const properties = (
    <fieldset disabled={!editable} aria-describedby={editable ? undefined : reasonId} className="m-0 min-w-0 border-0 p-0">
      {renderProperties(meta, changeMeta, !editable)}
    </fieldset>
  );
  const toolbar = <EditorToolbar editor={editor} disabled={!editable} describedBy={editable ? undefined : reasonId} />;

  if (columns) {
    return (
      <div ref={rootRef} className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_18rem]">
        <div className="grid min-w-0 content-start gap-3">
          <Presence users={presence} className="text-sm text-muted-foreground" />
          {notice && <p className="text-sm text-muted-foreground">{notice}</p>}
          {reason && (
            <p id={reasonId} className="text-sm text-muted-foreground">
              {reason}
            </p>
          )}
          {editable && (
            <div
              ref={controlsRef}
              onFocus={() => {
                toolbarFocused.current = true;
              }}
              onBlur={() => {
                toolbarFocused.current = false;
              }}
            >
              {toolbar}
            </div>
          )}
          <EditorContent editor={editor} className="doc-editor" />
        </div>
        <div ref={propertiesRef} className="min-w-0">
          {properties}
        </div>
      </div>
    );
  }

  return (
    <div ref={rootRef} className="flex flex-col">
      <Presence users={presence} />
      {notice && <p className="px-6 pt-2 text-sm text-muted-foreground">{notice}</p>}
      {reason && (
        <p id={reasonId} className="px-6 pt-2 text-sm text-muted-foreground">
          {reason}
        </p>
      )}
      <div ref={controlsRef}>
        {properties}
        {toolbar}
      </div>
      <EditorContent editor={editor} className="doc-editor" />
    </div>
  );
}

const META_KEYS = ["status", "version", "features", "related", "qa"] as const;

function sameValue(a: unknown, b: unknown): boolean {
  if (Array.isArray(a) && Array.isArray(b)) return a.length === b.length && a.every((item, i) => item === b[i]);
  return a === b;
}

function stringList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

function readMeta(doc: Y.Doc, docId: string, title: string): DocMeta {
  const map = doc.getMap("meta");
  const status = map.get("status");
  const version = map.get("version");
  return {
    id: docId,
    title,
    status: DOC_STATUSES.includes(status as DocStatus) ? (status as DocStatus) : "draft",
    version: typeof version === "string" ? version : "",
    features: stringList(map.get("features")),
    related: stringList(map.get("related")),
    qa: stringList(map.get("qa")),
  };
}
