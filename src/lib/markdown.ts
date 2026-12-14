import type { JSONContent } from "@tiptap/core";
import { TaskItem, TaskList } from "@tiptap/extension-list";
import { Table, TableCell, TableHeader, TableRow } from "@tiptap/extension-table";
import { MarkdownManager } from "@tiptap/markdown";
import StarterKit from "@tiptap/starter-kit";

/** Why: 편집기와 Markdown 변환기가 같은 문서 구조를 쓰도록 확장 목록을 함께 쓴다 */
export const editorExtensions = [
  // Why: 링크를 누르면 WebView가 다른 주소로 옮겨 가서 편집 중인 화면을 잃는다.
  StarterKit.configure({ link: { openOnClick: false } }),
  TaskList,
  TaskItem.configure({
    nested: true,
    a11y: { checkboxLabel: (node) => `체크 항목: ${node.textContent || "빈 항목"}` },
  }),
  Table,
  TableRow,
  // Why: Markdown 표의 셀은 한 줄이다. 셀에 문단을 여러 개 두면 저장할 때 내용이 합쳐진다.
  TableHeader.extend({ content: "paragraph" }),
  TableCell.extend({ content: "paragraph" }),
];

// Why: 편집기마다 Markdown 확장을 넣으면 전역 marked에 tokenizer가 편집기 수만큼 쌓인다. 변환기는 1개만 둔다.
const manager = new MarkdownManager({ extensions: editorExtensions });

export function parseMarkdown(markdown: string): JSONContent {
  return manager.parse(markdown);
}

export function serializeMarkdown(doc: JSONContent): string {
  return manager.serialize(doc);
}

/** Why: 파일 형식은 front matter 뒤에 빈 줄 1개를 둔다. 빈 문서는 create_doc처럼 빈 문자열이다 */
export function toFileBody(markdown: string): string {
  // Why: 앞의 빈 줄이 2개 이상이면 다시 읽을 때 빈 문단이 되어 저장할 때마다 늘어난다.
  const trimmed = markdown.replace(/^\n+/, "").replace(/\n+$/, "");
  return trimmed ? `\n${trimmed}\n` : "";
}
