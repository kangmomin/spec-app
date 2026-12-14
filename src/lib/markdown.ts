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

// Why: 변환기가 tokenizer를 등록한 같은 marked로 나누어야 체크 목록 같은 확장 토큰을 같은 이름으로 비교한다.
function tokenTypes(markdown: string): Set<string> {
  const types = new Set<string>();
  const visit = (value: unknown) => {
    if (Array.isArray(value)) {
      value.forEach(visit);
    } else if (value !== null && typeof value === "object") {
      const { type } = value as { type?: unknown };
      if (typeof type === "string") types.add(type);
      Object.values(value).forEach(visit);
    }
  };
  visit(manager.instance.lexer(markdown));
  return types;
}

/** Why: 편집기가 받지 못한 내용(이미지, HTML 등)은 첫 저장 때 파일에서 사라진다. 왕복 뒤 없어지는 토큰 종류로 찾는다 */
export function hasUnsupportedMarkdown(markdown: string): boolean {
  try {
    const kept = tokenTypes(serializeMarkdown(parseMarkdown(markdown)));
    // Why: 빈 줄은 편집기가 앞뒤를 정리해서 없어져도 내용 손실이 아니다.
    return [...tokenTypes(markdown)].some((type) => type !== "space" && !kept.has(type));
  } catch {
    // Why: 변환하지 못하는 문서는 편집기도 열 수 없다. 원문 그대로 읽기 전용으로 보인다.
    return true;
  }
}

/** Why: 파일 형식은 front matter 뒤에 빈 줄 1개를 둔다. 빈 문서는 create_doc처럼 빈 문자열이다 */
export function toFileBody(markdown: string): string {
  // Why: 앞의 빈 줄이 2개 이상이면 다시 읽을 때 빈 문단이 되어 저장할 때마다 늘어난다.
  const trimmed = markdown.replace(/^\n+/, "").replace(/\n+$/, "");
  return trimmed ? `\n${trimmed}\n` : "";
}
