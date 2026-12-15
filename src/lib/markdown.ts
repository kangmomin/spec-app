import type { JSONContent } from "@tiptap/core";
import { MarkdownManager } from "@tiptap/markdown";
import { localExtensions, schemaExtensions } from "./editorExtensions";

/** Why: 기존 사용처(DocEditor)는 연결 안 된 프로젝트의 편집기다. 이름을 바꾸지 않고 로컬 확장 목록을 가리킨다 */
export const editorExtensions = localExtensions;

// Why: 편집기마다 Markdown 확장을 넣으면 전역 marked에 tokenizer가 편집기 수만큼 쌓인다. 변환기는 1개만 둔다.
const manager = new MarkdownManager({ extensions: schemaExtensions });
// Why: 맨 URL을 링크로 바꾸면 저장할 때 `[주소](주소)`로 원문이 바뀐다. 서버 변환기(Rust)도 글자로 두어 양쪽 결과를 같게 한다.
manager.instance.use({ tokenizer: { url: () => undefined } });

export function parseMarkdown(markdown: string): JSONContent {
  return manager.parse(markdown);
}

export function serializeMarkdown(doc: JSONContent): string {
  return manager.serialize(doc);
}

type Token = { type: string } & Record<string, unknown>;
type TableToken = { type: "table"; raw: string; header: unknown[]; rows: { text: string }[][] };

// Why: 변환기가 tokenizer를 등록한 같은 marked로 나누어야 체크 목록 같은 확장 토큰을 같은 이름으로 비교한다.
function lexAll(markdown: string): Token[] {
  const tokens: Token[] = [];
  const visit = (value: unknown) => {
    if (Array.isArray(value)) {
      value.forEach(visit);
    } else if (value !== null && typeof value === "object") {
      if (typeof (value as { type?: unknown }).type === "string") tokens.push(value as Token);
      Object.values(value).forEach(visit);
    }
  };
  visit(manager.instance.lexer(markdown));
  return tokens;
}

function countTypes(tokens: Token[]): Map<string, number> {
  const counts = new Map<string, number>();
  tokens.forEach(({ type }) => counts.set(type, (counts.get(type) ?? 0) + 1));
  return counts;
}

function isTable(token: Token): token is Token & TableToken {
  return token.type === "table";
}

// Why: marked는 머리글보다 많은 칸을 토큰을 만들 때 버려서 왕복 비교에 보이지 않는다.
// 칸 수 상한(`|` 개수 + 1)만큼 넓은 머리글 아래에서 같은 marked로 행을 다시 나누어 버려진 칸을 찾는다.
function dropsTableCells(table: TableToken): boolean {
  const columns = table.header.length;
  const rows = table.raw.split("\n").slice(2).filter((line) => line.trim() !== "");
  const width = rows.reduce((max, row) => Math.max(max, row.split("|").length), columns);
  if (width === columns) return false;

  const [wide] = manager.instance.lexer(
    [`|${" h |".repeat(width)}`, `|${" --- |".repeat(width)}`, ...rows].join("\n"),
  ) as unknown as Token[];
  // Why: 같은 행이 다시 표로 나뉘지 않으면 칸을 확인할 수 없다. 내용을 잃지 않도록 표시할 수 없음으로 본다.
  if (!wide || !isTable(wide) || wide.rows.length !== rows.length) return true;
  return wide.rows.some((cells) => cells.slice(columns).some((cell) => cell.text !== ""));
}

/** Why: 편집기가 받지 못한 내용(이미지, HTML 등)은 첫 저장 때 파일에서 사라진다. 왕복 뒤 줄어드는 토큰 개수로 찾는다 */
export function hasUnsupportedMarkdown(markdown: string): boolean {
  try {
    const original = lexAll(markdown);
    const kept = countTypes(lexAll(serializeMarkdown(parseMarkdown(markdown))));
    // Why: 표 칸의 `<br>`처럼 왕복 뒤에도 같은 종류가 남으면 다른 곳의 손실이 가려진다. 종류별 개수를 비교한다.
    // 빈 줄(space)은 편집기가 앞뒤를 정리해서 없어져도 내용 손실이 아니다.
    const lost = [...countTypes(original)].some(([type, count]) => type !== "space" && (kept.get(type) ?? 0) < count);
    return lost || original.filter(isTable).some(dropsTableCells);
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
