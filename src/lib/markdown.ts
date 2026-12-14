import type { JSONContent } from "@tiptap/core";

// Phase 5.1 스텁. 구현은 U6가 한다. 편집기와 같은 확장 목록으로 Markdown과 Tiptap 문서를 바꾼다.

export const parseMarkdown: (markdown: string) => JSONContent = () => ({ type: "doc", content: [] });

export const serializeMarkdown: (doc: JSONContent) => string = () => "";
