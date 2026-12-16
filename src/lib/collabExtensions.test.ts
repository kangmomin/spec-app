import { Editor, getSchema } from "@tiptap/core";
import { prosemirrorJSONToYXmlFragment } from "@tiptap/y-tiptap";
import { fireEvent } from "@testing-library/react";
import { readFileSync } from "node:fs";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import * as Y from "yjs";
import { collabExtensions, collabWebExtensions } from "./collabExtensions";
import { schemaExtensions } from "./editorExtensions";
import { parseMarkdown } from "./markdown";

const MARKDOWN = "| 가 | 나 |\n|:-:|--:|\n| 1 | 2 |\n\n- [x] 끝난 일\n- [ ] 남은 일\n";

const settle = () => new Promise((resolve) => setTimeout(resolve, 10));

const editors: Editor[] = [];
afterEach(() => {
  editors.splice(0).forEach((editor) => editor.destroy());
  document.body.innerHTML = "";
  document.head.querySelectorAll("style").forEach((node) => node.remove());
});

function seededDoc(): Y.Doc {
  const doc = new Y.Doc();
  prosemirrorJSONToYXmlFragment(getSchema(schemaExtensions), parseMarkdown(MARKDOWN), doc.getXmlFragment("body"));
  return doc;
}

function mount(doc: Y.Doc, editable: boolean): { editor: Editor; root: HTMLElement } {
  const root = document.createElement("div");
  document.body.append(root);
  const editor = new Editor({ element: root, extensions: collabWebExtensions(doc), injectCSS: false, editable });
  editors.push(editor);
  return { editor, root };
}

function checkboxes(root: HTMLElement): HTMLInputElement[] {
  return Array.from(root.querySelectorAll<HTMLInputElement>('input[type="checkbox"]'));
}

describe("collabWebExtensions", () => {
  it("표·체크 목록을 그려도 style 속성과 <style>이 없다", async () => {
    const { root } = mount(seededDoc(), true);
    await settle();

    expect(root.querySelector("table")).not.toBeNull();
    expect(checkboxes(root)).toHaveLength(2);
    expect(root.querySelector('[data-align="center"]')).not.toBeNull();
    expect(root.querySelectorAll("[style]")).toHaveLength(0);
    expect(document.querySelectorAll("style")).toHaveLength(0);
  });

  it("체크 상자에 이름이 있다", async () => {
    const { root } = mount(seededDoc(), true);
    await settle();

    expect(checkboxes(root).map((box) => box.getAttribute("aria-label"))).toEqual(["체크 항목: 끝난 일", "체크 항목: 남은 일"]);
    expect(checkboxes(root)[0].checked).toBe(true);
  });

  it("편집할 수 있으면 체크 상자를 눌러 Y 문서를 바꾼다", async () => {
    const doc = seededDoc();
    const { root } = mount(doc, true);
    await settle();
    const local: Uint8Array[] = [];
    doc.on("update", (update: Uint8Array) => local.push(update));

    const box = checkboxes(root)[1];
    expect(box).not.toBeDisabled();
    fireEvent.click(box);
    await settle();

    expect(local.length).toBeGreaterThan(0);
    expect(checkboxes(root)[1].checked).toBe(true);
    expect(root.querySelectorAll("[style]")).toHaveLength(0);
  });

  it("읽기 전용이면 체크 상자를 고칠 수 없고, 편집 권한이 바뀌면 따라 바뀐다", async () => {
    const doc = seededDoc();
    const { editor, root } = mount(doc, false);
    await settle();
    const local: Uint8Array[] = [];
    doc.on("update", (update: Uint8Array) => local.push(update));

    expect(checkboxes(root).every((box) => box.disabled)).toBe(true);
    fireEvent.click(checkboxes(root)[1]);
    await settle();
    expect(local).toHaveLength(0);

    editor.setEditable(true, false);
    expect(checkboxes(root).every((box) => !box.disabled)).toBe(true);
    editor.setEditable(false, false);
    expect(checkboxes(root).every((box) => box.disabled)).toBe(true);
  });
});

describe("collabExtensions 모듈 분리", () => {
  it("앱 협업 확장은 새 모듈에서 Y 문서를 연다", async () => {
    const doc = seededDoc();
    const editor = new Editor({ extensions: collabExtensions(doc) });
    editors.push(editor);
    await settle();
    expect(editor.getText()).toContain("남은 일");
  });

  it("editorExtensions는 협업 확장을 가져오지 않는다(첫 화면 번들에 Y가 들어가지 않게)", () => {
    const source = readFileSync(path.join(process.cwd(), "src/lib/editorExtensions.ts"), "utf8");
    expect(source).not.toMatch(/extension-collaboration|from "yjs"/);
  });
});
