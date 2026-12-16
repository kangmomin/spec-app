import type { JSONContent } from "@tiptap/core";
import { EditorContent, useEditor } from "@tiptap/react";
import { useMemo } from "react";
import { schemaExtensions } from "@/lib/editorExtensions";
import { hasUnsupportedMarkdown, parseMarkdown } from "@/lib/markdown";
import { EDITOR_ATTRIBUTES } from "./editorProps";
import "./editor.css";

const READ_ONLY_PROPS = { attributes: { ...EDITOR_ATTRIBUTES, "aria-readonly": "true", tabindex: "0" } };

/** Why: 로그인 없이 보는 화면의 본문이다. 편집기와 같은 schema로 그리되 고칠 수 없다 */
export function ReadOnlyDoc({ markdown }: { markdown: string }) {
  const content = useMemo(() => (hasUnsupportedMarkdown(markdown) ? null : parseMarkdown(markdown)), [markdown]);
  // Why: 편집기가 받지 못하는 내용(이미지, HTML 등)은 그리면 빠진다. 원문을 그대로 보인다.
  if (content === null) {
    return (
      <pre
        tabIndex={0}
        aria-label="문서 본문"
        className="rounded-lg bg-muted p-4 font-mono text-sm whitespace-pre-wrap break-words outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        {markdown}
      </pre>
    );
  }
  return <ReadOnlyEditor content={content} />;
}

function ReadOnlyEditor({ content }: { content: JSONContent }) {
  // Why: 같은 문서를 다시 읽어 내용이 바뀌면(deps) 새 내용으로 다시 그린다.
  const editor = useEditor(
    {
      extensions: schemaExtensions,
      content,
      editable: false,
      // Why: 웹은 CSP로 인라인 <style>을 막는다. tiptap 기본 규칙은 editor.css에 있다.
      injectCSS: false,
      editorProps: READ_ONLY_PROPS,
    },
    [content],
  );
  return <EditorContent editor={editor} className="doc-editor" />;
}
