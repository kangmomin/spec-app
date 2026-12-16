import { getSchema, type JSONContent } from "@tiptap/core";
import { schemaExtensions } from "./editorExtensions";
import { hasUnsupportedMarkdown, parseMarkdown, serializeMarkdown } from "./markdown";

/**
 * 서버(Rust `spec_core::collab`)와 편집기(TS)가 같은 변환 결과를 쓰는지 확인하는 사례 표.
 * `contract/collab/cases.json`은 이 모듈이 만든다(`node scripts/gen-collab-cases.mjs`).
 */
export type CollabCase = {
  name: string;
  markdown: string;
  /** 편집기가 보는 문서(schema 기본 속성 포함). 지원하지 않는 문서는 null */
  json: JSONContent | null;
  /** json을 다시 Markdown으로 쓴 결과. 지원하지 않는 문서는 null */
  canonical: string | null;
  supported: boolean;
};

const schema = getSchema(schemaExtensions);

/** Why: 편집기는 빈 문서도 빈 문단 1개로 연다. Y 상태와 비교할 기준을 편집기가 보는 모양으로 맞춘다 */
export function editorJson(markdown: string): JSONContent {
  const doc = schema.nodeFromJSON(parseMarkdown(markdown));
  const filled = doc.content.size === 0 ? schema.topNodeType.createAndFill() : doc;
  if (!filled) throw new Error("빈 문서를 만들 수 없습니다");
  filled.check();
  return filled.toJSON() as JSONContent;
}

export function toCase(name: string, markdown: string): CollabCase {
  const supported = !hasUnsupportedMarkdown(markdown);
  if (!supported) return { name, markdown, json: null, canonical: null, supported };
  const json = editorJson(markdown);
  return { name, markdown, json, canonical: serializeMarkdown(json), supported };
}

const TABLE = "| 항목 | 값 |\n| --- | --- |\n| 유예 | 14일 |\n";

export const FIXED_CASES: { name: string; markdown: string }[] = [
  { name: "빈 문서", markdown: "" },
  { name: "빈 줄만 있는 문서", markdown: "\n\n\n" },
  { name: "디스크 본문 형식", markdown: "\n# 수강권\n\n유예 기간 7일\n" },
  { name: "CRLF 줄바꿈", markdown: "# 제목\r\n\r\n본문 첫 줄\r\n둘째 줄\r\n" },
  { name: "문단", markdown: "수강 종료 후 14일간 유예 기간을 제공한다.\n\n과제 제출은 가능하다.\n" },
  { name: "문단 안 줄바꿈", markdown: "첫 줄\n둘째 줄\n" },
  { name: "제목 1~6", markdown: "# 하나\n\n## 둘\n\n### 셋\n\n#### 넷\n\n##### 다섯\n\n###### 여섯\n" },
  { name: "밑줄 제목", markdown: "큰 제목\n===\n\n작은 제목\n---\n" },
  { name: "굵게", markdown: "**굵게** 글\n" },
  { name: "기울임", markdown: "*기울임* 과 _밑줄표 기울임_\n" },
  { name: "취소선", markdown: "~~취소~~ 글\n" },
  { name: "코드", markdown: "`const a = 1;` 코드\n" },
  { name: "역따옴표가 든 코드", markdown: "`` a`b `` 와 ` `c` `\n" },
  { name: "밑줄", markdown: "<u>밑줄</u> 글\n" },
  { name: "밑줄 안 굵게", markdown: "<u>밑줄 **굵게**</u>\n" },
  { name: "링크", markdown: "[참고 글](https://example.com/guide)\n" },
  { name: "제목 있는 링크", markdown: '[참고](https://example.com "설명")\n' },
  { name: "꺾쇠 자동 링크", markdown: "<https://example.com/a>\n" },
  { name: "맨 URL", markdown: "주소 https://example.com/a?b=1 와 www.example.com 와 user@example.com\n" },
  { name: "겹친 꾸밈", markdown: "***굵은 기울임*** **굵게 *안 기울임* 끝** [**굵은 링크**](https://x.y)\n" },
  { name: "줄바꿈(hardBreak)", markdown: "첫 줄  \n둘째 줄\\\n셋째 줄\n" },
  { name: "가로줄", markdown: "위\n\n---\n\n아래\n" },
  { name: "별표 가로줄", markdown: "***\n" },
  { name: "인용", markdown: "> 참고 글의 추천안\n" },
  { name: "인용 안 여러 블록", markdown: "> 첫 문단\n>\n> - 목록\n> - 둘째\n>\n> ```\n> 코드\n> ```\n" },
  { name: "중첩 인용", markdown: "> 바깥\n>\n> > 안쪽\n" },
  { name: "코드 블록", markdown: "```ts\nconst days = 14;\n\nreturn days;\n```\n" },
  { name: "언어 없는 빈 코드 블록", markdown: "```\n\n```\n" },
  { name: "물결 코드 블록", markdown: "~~~\n코드\n~~~\n" },
  { name: "들여쓴 코드 블록", markdown: "    들여쓴 코드\n" },
  { name: "글머리 목록", markdown: "- 결제\n- 강의\n" },
  { name: "번호 목록", markdown: "1. 첫째\n2. 둘째\n" },
  { name: "3부터 번호 목록", markdown: "3. 셋째\n4. 넷째\n" },
  { name: "괄호 번호 목록", markdown: "1) 첫째\n2) 둘째\n" },
  { name: "중첩 목록", markdown: "- 하나\n  - 둘\n    - 셋\n- 넷\n  1. 다섯\n  2. 여섯\n" },
  { name: "번호 목록 안 중첩", markdown: "1. 하나\n   - 둘\n2. 셋\n" },
  { name: "목록 항목 안 여러 문단", markdown: "- 첫 문단\n\n  둘째 문단\n- 다음\n" },
  { name: "할 일 목록", markdown: "- [ ] 정책 확인\n- [x] 초안 작성\n" },
  { name: "중첩 할 일 목록", markdown: "- [ ] 상위\n  - [x] 하위\n    - [ ] 더 아래\n- [x] 다음\n" },
  { name: "별표 할 일 목록", markdown: "* [ ] 첫째 항목\n* [x] 둘째 항목\n" },
  { name: "표", markdown: TABLE },
  { name: "좁은 표", markdown: "|이름|값|\n|-|-|\n|유예|14일|\n" },
  { name: "칸 수가 다른 표", markdown: "| 항목 | 값 | 비고 |\n| --- | --- | --- |\n| 유예 | 14일 |\n| 환불 |\n" },
  { name: "정렬 표", markdown: "| 왼쪽 | 가운데 | 오른쪽 |\n|:---|:---:|---:|\n| a | b | c |\n" },
  { name: "표 칸 안 꾸밈과 링크", markdown: "| a | b |\n|:-:|--:|\n| **굵게** | [링크](https://x.y) |\n" },
  { name: "표 칸 안 <br>", markdown: "| 항목 | 값 |\n| --- | --- |\n| 유예 | 14일<br>연장 가능 |\n" },
  { name: "표 칸 안 \\|", markdown: "| 항목 | 값 |\n| --- | --- |\n| 기호 | a \\| b |\n" },
  { name: "표 칸 안 코드의 |", markdown: "| 항목 | 값 |\n| --- | --- |\n| 코드 | `a|b` |\n" },
  { name: "머리글 밖 빈 칸", markdown: "| 항목 | 값 |\n| --- | --- |\n| 유예 | 14일 | |\n" },
  { name: "escape 별표", markdown: "2 \\* 3 = 6\n" },
  { name: "escape 밑줄표", markdown: "snake\\_case 와 \\_앞\n" },
  { name: "escape 샵(줄 가운데)", markdown: "번호 # 1 과 C#\n" },
  { name: "escape 꺾쇠와 앰퍼샌드", markdown: "a &lt; b &gt; c &amp; d 와 x < y\n" },
  { name: "escape 역따옴표", markdown: "\\`코드 아님\\`\n" },
  { name: "escape 대괄호", markdown: "\\[링크 아님\\](x)\n" },
  { name: "escape 세로줄", markdown: "a | b | c\n" },
  { name: "escape 물결과 역슬래시", markdown: "\\~\\~취소 아님\\~\\~ 와 C:\\\\경로\n" },
  { name: "escape 느낌표와 링크", markdown: "놀람\\![링크](https://x.y)\n" },
  { name: "HTML 개체", markdown: "&#65;&#x42; &quot;인용&quot; &copy;\n" },
  { name: "빈 문단(nbsp)", markdown: "a\n\n\n\n&nbsp;\n\nb\n" },
  { name: "빈 줄 여러 개", markdown: "a\n\n\n\nb\n" },
  { name: "한글과 이모지 표", markdown: "| 이름 😀 | 값 |\n| --- | --- |\n| 가나다 | 🎉 |\n" },
  // Why: 아래는 편집기가 내용을 잃거나 바꾸는 문서다. 서버도 sync하지 않아야 한다.
  { name: "미지원 이미지", markdown: "그림 ![도식](a.png) 설명\n" },
  { name: "미지원 블록 HTML", markdown: "<div>상자</div>\n" },
  { name: "미지원 인라인 HTML", markdown: "인라인 <b>HTML</b> 글\n" },
  { name: "미지원 HTML 주석", markdown: "<!-- 메모 -->\n\n본문\n" },
  { name: "미지원 각주", markdown: "본문[^1]\n\n[^1]: 설명\n" },
  { name: "미지원 목록 항목 안 제목", markdown: "- # 목록 안 제목\n- 둘째\n" },
  { name: "미지원 표 칸 안 이미지", markdown: "| 그림 | 설명 |\n| --- | --- |\n| ![x](y.png) | 값 |\n" },
  { name: "미지원 머리글보다 칸이 많은 행", markdown: "| 항목 | 값 |\n|---|---|\n| 유예 | 14일 | 비고 |\n" },
  { name: "미지원 줄 앞 샵 escape", markdown: "\\# 제목 아님\n" },
  { name: "미지원 느슨한 목록", markdown: "- a\n\n- b\n" },
  { name: "미지원 표 칸 <br>과 HTML", markdown: `${TABLE.replace("14일", "14일<br>연장")}\n<img src="a.png">\n` },
];

/** Why: 고정 시드 생성기. 실행할 때마다 같은 사례를 만들어 cases.json이 흔들리지 않게 한다 */
function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const WORDS = ["수강권", "유예", "환불", "policy", "a", "b2", "14일", "결제", "😀"];
const SYMBOLS = ["*", "_", "`", "[", "]", "~", "\\", "<", ">", "&", "|", "#", "!", "(", ")", ":", "/", '"', "-", "+", "1."];
const HREFS = ["https://example.com/a", "http://x.y/b_c", "./상대/경로.md", "https://e.com/q?a=1&b=2"];
const MARKS = ["bold", "italic", "strike", "underline", "link"] as const;

type Rand = () => number;
const pick = <T>(r: Rand, items: readonly T[]): T => items[Math.floor(r() * items.length)];
const chance = (r: Rand, p: number) => r() < p;

function word(r: Rand): string {
  return chance(r, 0.25) ? pick(r, SYMBOLS) + pick(r, WORDS) : pick(r, WORDS);
}

function phrase(r: Rand): string {
  const n = 1 + Math.floor(r() * 3);
  return Array.from({ length: n }, () => word(r)).join(" ");
}

function marksFor(r: Rand): JSONContent["marks"] {
  if (chance(r, 0.45)) return undefined;
  // Why: 편집기에서 code는 다른 꾸밈과 함께 쓸 수 없다(excludes).
  if (chance(r, 0.15)) return [{ type: "code" }];
  const marks = MARKS.filter(() => chance(r, 0.35)).map((type) =>
    type === "link" ? { type, attrs: { href: pick(r, HREFS), title: chance(r, 0.2) ? "설명" : null } } : { type },
  );
  return marks.length ? marks : undefined;
}

function inline(r: Rand, allowBreak: boolean): JSONContent[] {
  const out: JSONContent[] = [];
  const n = 1 + Math.floor(r() * 4);
  for (let i = 0; i < n; i += 1) {
    if (allowBreak && i > 0 && chance(r, 0.15)) out.push({ type: "hardBreak" });
    const text = (i > 0 ? " " : "") + phrase(r);
    out.push({ type: "text", text, marks: marksFor(r) });
  }
  return out;
}

function paragraph(r: Rand, allowEmpty: boolean, allowBreak = true): JSONContent {
  if (allowEmpty && chance(r, 0.12)) return { type: "paragraph" };
  return { type: "paragraph", content: inline(r, allowBreak) };
}

function listItem(r: Rand, type: string, depth: number): JSONContent {
  const content: JSONContent[] = [paragraph(r, false)];
  if (depth < 2 && chance(r, 0.3)) content.push(list(r, depth + 1, type === "taskItem" ? "taskList" : undefined));
  else if (type === "listItem" && chance(r, 0.15)) content.push(paragraph(r, false));
  const attrs = type === "taskItem" ? { checked: chance(r, 0.5) } : undefined;
  return { type, attrs, content };
}

function list(r: Rand, depth: number, forced?: string): JSONContent {
  const kind = forced ?? pick(r, ["bulletList", "orderedList", "taskList"]);
  const itemType = kind === "taskList" ? "taskItem" : "listItem";
  const items = Array.from({ length: 1 + Math.floor(r() * 3) }, () => listItem(r, itemType, depth));
  const attrs = kind === "orderedList" ? { start: chance(r, 0.3) ? 1 + Math.floor(r() * 12) : 1, type: null } : undefined;
  return { type: kind, attrs, content: items };
}

function table(r: Rand): JSONContent {
  const cols = 1 + Math.floor(r() * 3);
  const aligns = Array.from({ length: cols }, () => pick(r, [null, null, "left", "center", "right"]));
  const row = (cell: string): JSONContent => ({
    type: "tableRow",
    content: aligns.map((align) => ({ type: cell, attrs: { align }, content: [paragraph(r, true)] })),
  });
  return { type: "table", content: [row("tableHeader"), ...Array.from({ length: 1 + Math.floor(r() * 3) }, () => row("tableCell"))] };
}

function codeBlock(r: Rand): JSONContent {
  const lines = Array.from({ length: Math.floor(r() * 3) }, () => phrase(r));
  const text = lines.join("\n");
  return { type: "codeBlock", attrs: { language: pick(r, [null, "ts", "rust"]) }, content: text ? [{ type: "text", text }] : undefined };
}

function block(r: Rand, depth: number): JSONContent {
  const choice = r();
  if (choice < 0.3) return paragraph(r, true);
  if (choice < 0.4) return { type: "heading", attrs: { level: 1 + Math.floor(r() * 6) }, content: inline(r, false) };
  if (choice < 0.6) return list(r, 0);
  if (choice < 0.68 && depth < 2) {
    const children = Array.from({ length: 1 + Math.floor(r() * 3) }, () => block(r, depth + 1));
    return { type: "blockquote", content: children };
  }
  if (choice < 0.76) return codeBlock(r);
  if (choice < 0.82) return { type: "horizontalRule" };
  if (choice < 0.92 && depth === 0) return table(r);
  return paragraph(r, false);
}

/**
 * Why: 편집기가 만들 수 있는 문서를 무작위로 만들어 TS 직렬화 → Rust 해석이 같은지 본다.
 * 편집기 자신이 저장 → 다시 읽기에서 다른 문서로 읽는 경우(목록 안 들여쓰기 처리 등 편집기 쪽 한계)는 기준이 될 수 없어 뺀다.
 */
export function randomDocs(seed: number, count: number): JSONContent[] {
  const r = mulberry32(seed);
  const docs: JSONContent[] = [];
  while (docs.length < count) {
    const content = Array.from({ length: 1 + Math.floor(r() * 4) }, () => block(r, 0));
    const doc = schema.nodeFromJSON({ type: "doc", content }).toJSON() as JSONContent;
    const markdown = serializeMarkdown(doc);
    if (!hasUnsupportedMarkdown(markdown) && JSON.stringify(editorJson(markdown)) === JSON.stringify(doc)) docs.push(doc);
  }
  return docs;
}

export const RANDOM_SEED = 20261216;
export const RANDOM_COUNT = 80;

export function buildCollabCases(): CollabCase[] {
  const fixed = FIXED_CASES.map(({ name, markdown }) => toCase(name, markdown));
  const random = randomDocs(RANDOM_SEED, RANDOM_COUNT).map((doc, i) =>
    toCase(`무작위 ${String(i + 1).padStart(3, "0")}`, serializeMarkdown(doc)),
  );
  return [...fixed, ...random];
}
