import type { TreeDoc } from "./api";

export type DocItem = { kind: "doc"; doc: TreeDoc };
export type FolderItem = { kind: "folder"; name: string; path: string; children: TreeItem[] };
export type TreeItem = DocItem | FolderItem;

/** 폴더 경로. 맨 위 문서는 빈 문자열이다 */
export function parentOf(path: string): string {
  const at = path.lastIndexOf("/");
  return at < 0 ? "" : path.slice(0, at);
}

/**
 * 서버가 주는 문서 경로로 폴더를 만든다. 빈 폴더는 없다(권한 있는 문서만 온다).
 * Why: 서버가 경로 순으로 주므로 그 순서를 지킨다. 폴더는 처음 나온 자리에 둔다.
 */
export function buildDocTree(docs: TreeDoc[]): TreeItem[] {
  const root: TreeItem[] = [];
  const folders = new Map<string, FolderItem>();

  function childrenOf(folder: string): TreeItem[] {
    if (folder === "") return root;
    const found = folders.get(folder);
    if (found) return found.children;
    const item: FolderItem = { kind: "folder", name: folder.slice(folder.lastIndexOf("/") + 1), path: folder, children: [] };
    folders.set(folder, item);
    childrenOf(parentOf(folder)).push(item);
    return item.children;
  }

  for (const doc of docs) childrenOf(parentOf(doc.path)).push({ kind: "doc", doc });
  return root;
}
