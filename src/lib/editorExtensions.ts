import type { AnyExtension } from "@tiptap/core";
import Collaboration from "@tiptap/extension-collaboration";
import { TaskItem, TaskList } from "@tiptap/extension-list";
import { Table, TableCell, TableHeader, TableRow } from "@tiptap/extension-table";
import StarterKit from "@tiptap/starter-kit";
import type { Doc } from "yjs";

/** Why: StarterKit 밖의 노드다. 로컬·협업 편집기와 변환기가 같은 schema를 쓰도록 한 곳에 둔다 */
const restSchemaExtensions: AnyExtension[] = [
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

/** Why: 편집기와 Markdown 변환기(앱 TS·Rust)가 같은 문서 구조를 쓰도록 schema 확장 목록을 함께 쓴다 */
export const schemaExtensions: AnyExtension[] = [
  // Why: 링크를 누르면 WebView가 다른 주소로 옮겨 가서 편집 중인 화면을 잃는다.
  StarterKit.configure({ link: { openOnClick: false } }),
  ...restSchemaExtensions,
];

/** Why: 서버에 연결하지 않은 프로젝트의 편집기는 지금과 같게 동작해야 한다 */
export const localExtensions: AnyExtension[] = schemaExtensions;

/**
 * Why: 협업 문서는 서버가 만든 Y 상태가 출처다. 문서를 스스로 고치는 기능(빈 끝 문단, 자동 링크)이 켜져 있으면
 * 여는 것만으로 변경이 생겨 모든 사람에게 퍼진다. 실행 취소는 Collaboration이 Y 기준으로 맡는다.
 */
export function collabExtensions(document: Doc): AnyExtension[] {
  return [
    StarterKit.configure({
      undoRedo: false,
      trailingNode: false,
      link: { autolink: false, linkOnPaste: false, openOnClick: false },
    }),
    ...restSchemaExtensions,
    Collaboration.configure({ document, field: "body" }),
  ];
}
