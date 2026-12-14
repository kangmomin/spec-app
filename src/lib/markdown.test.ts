import type { JSONContent } from "@tiptap/core";
import { describe, expect, it } from "vitest";
import { parseMarkdown, serializeMarkdown } from "./markdown";

type Part = { type: string; attrs?: Record<string, unknown> };

// 노드와 mark를 모두 모은다. 블록 종류와 속성(제목 단계, 체크 상태, 링크 주소)을 확인하기 위해서이다.
function partsOf(node: JSONContent): Part[] {
  const own: Part[] = node.type ? [{ type: node.type, attrs: node.attrs }] : [];
  const marks: Part[] = (node.marks ?? []).map((m) => ({ type: m.type, attrs: m.attrs }));
  return [...own, ...marks, ...(node.content ?? []).flatMap(partsOf)];
}

const cases: { block: string; markdown: string; expected: Part[] }[] = [
  {
    block: "제목",
    markdown: "# 수강권 관리 정책\n\n## 유예 기간\n",
    expected: [
      { type: "heading", attrs: { level: 1 } },
      { type: "heading", attrs: { level: 2 } },
    ],
  },
  {
    block: "문단",
    markdown: "수강 종료 후 14일간 유예 기간을 제공한다.\n\n과제 제출은 가능하다.\n",
    expected: [{ type: "paragraph" }],
  },
  {
    block: "목록",
    markdown: "- 결제\n- 강의\n\n1. 첫째\n2. 둘째\n",
    expected: [{ type: "bulletList" }, { type: "orderedList" }, { type: "listItem" }],
  },
  {
    block: "체크 목록",
    markdown: "- [ ] 정책 확인\n- [x] 초안 작성\n",
    expected: [
      { type: "taskList" },
      { type: "taskItem", attrs: { checked: false } },
      { type: "taskItem", attrs: { checked: true } },
    ],
  },
  {
    block: "표",
    markdown: "| 항목 | 값 |\n| --- | --- |\n| 유예 | 14일 |\n",
    expected: [{ type: "table" }, { type: "tableRow" }],
  },
  {
    block: "코드",
    markdown: "```ts\nconst days = 14;\n```\n",
    expected: [{ type: "codeBlock", attrs: { language: "ts" } }],
  },
  {
    block: "인용",
    markdown: "> 참고 글의 추천안\n",
    expected: [{ type: "blockquote" }],
  },
  {
    block: "링크",
    markdown: "[참고 글](https://example.com/guide)\n",
    expected: [{ type: "link", attrs: { href: "https://example.com/guide" } }],
  },
];

describe("markdown", () => {
  it.each(cases)("AC-05 $block 블록을 Markdown으로 왕복해도 의미가 같다", ({ markdown, expected }) => {
    const doc = parseMarkdown(markdown);

    expect(partsOf(doc)).toEqual(
      expect.arrayContaining(
        expected.map((part) =>
          part.attrs
            ? expect.objectContaining({ type: part.type, attrs: expect.objectContaining(part.attrs) })
            : expect.objectContaining({ type: part.type }),
        ),
      ),
    );
    expect(parseMarkdown(serializeMarkdown(doc))).toEqual(doc);
  });
});
