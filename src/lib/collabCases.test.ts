import { Editor, type JSONContent } from "@tiptap/core";
import { readFileSync } from "node:fs";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import * as Y from "yjs";
import { buildCollabCases, type CollabCase, RANDOM_COUNT } from "./collabCases";
import { collabExtensions } from "./collabExtensions";
import { localExtensions } from "./editorExtensions";

type YCase = { name: string; update: string; json: JSONContent; canonical: string };

// Why: jsdom 환경에서는 import.meta.url이 파일 경로가 아니다. vitest는 저장소 루트에서 돈다.
const readContract = <T,>(file: string): T => JSON.parse(readFileSync(path.join(process.cwd(), "contract/collab", file), "utf8")) as T;
const fromHex = (hex: string) => Uint8Array.from(hex.match(/../g) ?? [], (byte) => parseInt(byte, 16));

// Why: y-prosemirror는 첫 그리기·고치기를 다음 tick에 할 수 있다. 그 뒤에 변경 여부를 본다.
const settle = () => new Promise((resolve) => setTimeout(resolve, 10));

const editors: Editor[] = [];
afterEach(() => {
  editors.splice(0).forEach((editor) => editor.destroy());
});

function openCollab(doc: Y.Doc): Editor {
  const editor = new Editor({ extensions: collabExtensions(doc) });
  editors.push(editor);
  return editor;
}

describe("contract/collab/cases.json", () => {
  it("ct02 사례 파일이 지금 편집기 변환 결과와 같다", () => {
    const cases = readContract<CollabCase[]>("cases.json");
    expect(cases).toEqual(buildCollabCases());
    expect(cases.filter((c) => c.name.startsWith("무작위 "))).toHaveLength(RANDOM_COUNT);
  });
});

describe("contract/collab/y-updates.json (Rust가 만든 Y 상태)", () => {
  const yCases = readContract<YCase[]>("y-updates.json");
  const supported = readContract<CollabCase[]>("cases.json").filter((c) => c.supported);

  it("ct03 지원 사례마다 Y 상태가 있다", () => {
    expect(yCases.map((c) => c.name)).toEqual(supported.map((c) => c.name));
  });

  it.each(yCases.map((c) => [c.name, c] as const))("ct03 %s: 편집기가 고치지 않고 그대로 연다", async (_name, yCase) => {
    const doc = new Y.Doc();
    Y.applyUpdate(doc, fromHex(yCase.update));
    const localUpdates: unknown[] = [];
    doc.on("update", (_update: Uint8Array, origin: unknown) => {
      if (origin !== "remote") localUpdates.push(origin);
    });
    const editor = openCollab(doc);
    await settle();
    expect(editor.getJSON()).toEqual(yCase.json);
    // Why: 편집기가 Y 문서를 schema에 맞게 고치면 열기만 해도 변경이 생겨 남에게 퍼진다.
    expect(localUpdates).toHaveLength(0);

    const remote = new Y.Doc();
    Y.applyUpdate(remote, fromHex(yCase.update));
    const paragraph = new Y.XmlElement("paragraph");
    const text = new Y.XmlText();
    text.insert(0, "원격 입력");
    paragraph.insert(0, [text]);
    remote.getXmlFragment("body").push([paragraph]);
    Y.applyUpdate(doc, Y.encodeStateAsUpdate(remote, Y.encodeStateVector(doc)), "remote");
    await settle();

    expect(editor.getJSON().content?.at(-1)).toEqual({ type: "paragraph", content: [{ type: "text", text: "원격 입력" }] });
    expect(localUpdates).toHaveLength(0);
  });
});

describe("editorExtensions", () => {
  it("로컬 편집기는 되돌리기를 쓴다", () => {
    const editor = new Editor({ extensions: localExtensions, content: "<p>가</p>" });
    editors.push(editor);
    editor.commands.insertContentAt(editor.state.doc.content.size - 1, "나");
    expect(editor.getText()).toBe("가나");
    expect(editor.commands.undo()).toBe(true);
    expect(editor.getText()).toBe("가");
  });

  it("공동 편집기는 받은 문서에 빈 끝 문단을 덧붙이지 않는다", async () => {
    const remote = new Y.Doc();
    const heading = new Y.XmlElement("heading");
    heading.setAttribute("level", 2 as unknown as string);
    const text = new Y.XmlText();
    text.insert(0, "제목");
    heading.insert(0, [text]);
    remote.getXmlFragment("body").push([heading]);
    const doc = new Y.Doc();
    Y.applyUpdate(doc, Y.encodeStateAsUpdate(remote));
    const editor = openCollab(doc);
    await settle();
    expect(editor.getJSON()).toEqual({ type: "doc", content: [{ type: "heading", attrs: { level: 2 }, content: [{ type: "text", text: "제목" }] }] });
  });
});
