import type { AnyExtension } from "@tiptap/core";
import Collaboration from "@tiptap/extension-collaboration";
import { TaskItem, TaskList } from "@tiptap/extension-list";
import { Plugin } from "@tiptap/pm/state";
import StarterKit from "@tiptap/starter-kit";
import type { Doc } from "yjs";
import { checkboxLabel, restSchemaExtensions, styleFreeTable } from "./editorExtensions";

// Why: Collaboration·Y를 가져오는 모듈이다. editorExtensions와 나눠야 웹 첫 화면·링크 화면 번들에 Y가 들어가지 않는다.

/**
 * Why: 협업 문서는 서버가 만든 Y 상태가 출처다. 문서를 스스로 고치는 기능(빈 끝 문단, 자동 링크)이 켜져 있으면
 * 여는 것만으로 변경이 생겨 모든 사람에게 퍼진다. 실행 취소는 Collaboration이 Y 기준으로 맡는다.
 */
function collabStarterKit() {
  return StarterKit.configure({
    undoRedo: false,
    trailingNode: false,
    link: { autolink: false, linkOnPaste: false, openOnClick: false },
  });
}

export function collabExtensions(document: Doc): AnyExtension[] {
  return [collabStarterKit(), ...restSchemaExtensions, Collaboration.configure({ document, field: "body" })];
}

const TASK_BOX = 'li[data-type="taskItem"] > label > input[type="checkbox"]';

// Why: 기본 노드 뷰는 숨김 글자를 style로 숨긴다. 웹은 CSP로 style을 막으므로 style 없이 그린다.
// 체크 상자는 편집할 수 있을 때만 누를 수 있다. 권한은 열린 동안 바뀌므로 편집기 상태를 따라간다.
const webTaskItem = TaskItem.configure({ nested: true, a11y: { checkboxLabel } }).extend({
  addNodeView() {
    return ({ node, HTMLAttributes, getPos, editor }) => {
      const item = document.createElement("li");
      const label = document.createElement("label");
      const box = document.createElement("input");
      const content = document.createElement("div");
      label.contentEditable = "false";
      box.type = "checkbox";
      box.disabled = !editor.isEditable;
      label.append(box);
      item.append(label, content);
      for (const [key, value] of Object.entries({ ...this.options.HTMLAttributes, ...HTMLAttributes })) {
        if (value !== null && value !== undefined && key !== "style") item.setAttribute(key, String(value));
      }
      item.setAttribute("data-type", this.name);
      const show = (current: typeof node) => {
        item.dataset.checked = String(current.attrs.checked === true);
        box.checked = current.attrs.checked === true;
        box.setAttribute("aria-label", checkboxLabel(current));
      };
      show(node);

      box.addEventListener("mousedown", (event) => event.preventDefault());
      box.addEventListener("change", () => {
        const checked = box.checked;
        const at = typeof getPos === "function" ? getPos() : undefined;
        if (!editor.isEditable || typeof at !== "number") {
          box.checked = !checked;
          return;
        }
        editor
          .chain()
          .command(({ tr }) => {
            const current = tr.doc.nodeAt(at);
            if (!current) return false;
            tr.setNodeMarkup(at, undefined, { ...current.attrs, checked });
            return true;
          })
          .run();
      });

      return {
        dom: item,
        contentDOM: content,
        update: (next) => {
          if (next.type !== node.type) return false;
          show(next);
          return true;
        },
        // Why: 체크 상자의 상태 바꾸기는 문서 내용이 아니다. 편집기가 본문 변경으로 읽지 않게 한다.
        ignoreMutation: (mutation) => mutation.type !== "selection" && label.contains(mutation.target),
      };
    };
  },
  addProseMirrorPlugins() {
    return [
      ...(this.parent?.() ?? []),
      new Plugin({
        view: (view) => {
          let editable: boolean | null = null;
          const sync = () => {
            if (editable === view.editable) return;
            editable = view.editable;
            view.dom.querySelectorAll<HTMLInputElement>(TASK_BOX).forEach((box) => {
              box.disabled = !view.editable;
            });
          };
          sync();
          return { update: sync };
        },
      }),
    ];
  },
});

/** Why: 웹 편집기다. schema는 collabExtensions와 같고, style을 쓰는 렌더(표·체크 항목)만 바꾼다 */
export function collabWebExtensions(document: Doc): AnyExtension[] {
  return [
    collabStarterKit(),
    TaskList,
    webTaskItem,
    ...styleFreeTable,
    Collaboration.configure({ document, field: "body" }),
  ];
}
