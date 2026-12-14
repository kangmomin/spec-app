import type { JSONContent } from "@tiptap/core";
import { describe, expect, it } from "vitest";
import { hasUnsupportedMarkdown, parseMarkdown, serializeMarkdown } from "./markdown";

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

const unsupported: { label: string; markdown: string }[] = [
  { label: "이미지", markdown: "그림 ![도식](a.png) 설명\n" },
  { label: "블록 HTML", markdown: "<div>상자</div>\n" },
  { label: "인라인 HTML", markdown: "인라인 <b>HTML</b> 글\n" },
  { label: "HTML 주석", markdown: "<!-- 메모 -->\n\n본문\n" },
  { label: "각주 정의", markdown: "본문[^1]\n\n[^1]: 설명\n" },
  { label: "목록 항목 안의 제목", markdown: "- # 목록 안 제목\n- 둘째\n" },
  { label: "표 칸 안의 이미지", markdown: "| 그림 | 설명 |\n| --- | --- |\n| ![x](y.png) | 값 |\n" },
];

// Why: 거짓 양성이면 지원하는 문서도 읽기 전용이 된다. 다른 테스트가 여는 문서와 디스크의 본문 형식을 함께 확인한다.
const editable: { label: string; markdown: string }[] = [
  ...cases.map(({ block, markdown }) => ({ label: `${block} 블록`, markdown })),
  { label: "빈 문서", markdown: "" },
  { label: "디스크 본문 형식", markdown: "\n# 수강권\n\n유예 기간 7일\n" },
  { label: "DocEditor 문서 A", markdown: "# 수강권\n\n유예 기간 7일\n" },
  { label: "DocEditor 문서 B", markdown: "# 환불\n\n환불은 7일 안에 한다\n" },
  {
    label: "별표 체크 목록과 좁은 표",
    markdown: "# 점검표\n\n* [ ] 첫째 항목\n* [x] 둘째 항목\n\n|이름|값|\n|-|-|\n|유예|14일|\n",
  },
  { label: "글자 꾸밈과 구분선", markdown: "**굵게** *기울임* `코드` ~~취소~~\n\n---\n\n줄 끝  \n다음 줄\n" },
  { label: "중첩 목록과 인용 안 코드", markdown: "- 항목\n  - 중첩\n\n> - 인용 안 목록\n>\n> ```\n> 코드\n> ```\n" },
  { label: "표 칸 안의 꾸밈과 링크", markdown: "| a | b |\n|:-:|--:|\n| **굵게** | [링크](https://x.y) |\n" },
];

describe("hasUnsupportedMarkdown", () => {
  it.each(unsupported)("C-8 $label 이 있는 문서는 표시할 수 없는 Markdown으로 판정한다", ({ markdown }) => {
    expect(hasUnsupportedMarkdown(markdown)).toBe(true);
  });

  it.each(editable)("C-8 $label 은 편집할 수 있는 Markdown으로 판정한다", ({ markdown }) => {
    expect(hasUnsupportedMarkdown(markdown)).toBe(false);
  });
});

const BR_TABLE = "| 항목 | 값 |\n| --- | --- |\n| 유예 | 14일<br>연장 가능 |\n";

// Why: 왕복 결과에 같은 종류가 하나라도 남으면 다른 곳의 손실을 놓친다. 표 직렬화기는 칸의 줄바꿈을 `<br>`로 다시 쓴다.
const partlyLost: { label: string; markdown: string }[] = [
  { label: "표 칸 <br>과 다른 줄의 이미지 HTML", markdown: `${BR_TABLE}\n<img src="flow.png" width="400">\n` },
  { label: "표 칸 <br>과 HTML 주석", markdown: `${BR_TABLE}\n<!-- 검토 필요 -->\n\n본문\n` },
  { label: "표 칸 <br>과 details", markdown: `${BR_TABLE}\n<details>\n<summary>더보기</summary>\n\n내용\n\n</details>\n` },
  { label: "제목과 목록 항목 안의 제목", markdown: "# 정책\n\n- # 목록 안 제목\n- 둘째\n" },
  { label: "머리글보다 칸이 많은 표 행", markdown: "| 항목 | 값 |\n|---|---|\n| 유예 | 14일 | 비고: 환불 불가 |\n" },
  { label: "인용 안 표의 머리글보다 칸이 많은 행", markdown: "> | 항목 | 값 |\n> | --- | --- |\n> | 유예 | 14일 | 비고 |\n" },
];

const keptTables: { label: string; markdown: string }[] = [
  { label: "표 칸 <br>만 있는 문서", markdown: BR_TABLE },
  { label: "칸 수가 맞고 \\| 이스케이프가 있는 표", markdown: "| 항목 | 값 |\n| --- | --- |\n| 기호 | a \\| b |\n" },
  { label: "칸 안 코드에 | 가 있는 표", markdown: "| 항목 | 값 |\n| --- | --- |\n| 코드 | `a|b` |\n" },
  { label: "머리글보다 칸이 적은 표 행", markdown: "| 항목 | 값 | 비고 |\n| --- | --- | --- |\n| 유예 | 14일 |\n" },
  { label: "머리글 밖의 칸이 비어 있는 표 행", markdown: "| 항목 | 값 |\n| --- | --- |\n| 유예 | 14일 | |\n" },
];

describe("hasUnsupportedMarkdown 일부 손실", () => {
  it.each(partlyLost)("C-8 $label 이 있는 문서는 표시할 수 없는 Markdown으로 판정한다", ({ markdown }) => {
    expect(hasUnsupportedMarkdown(markdown)).toBe(true);
  });

  it.each(keptTables)("C-8 $label 은 편집할 수 있는 Markdown으로 판정한다", ({ markdown }) => {
    expect(hasUnsupportedMarkdown(markdown)).toBe(false);
  });
});
