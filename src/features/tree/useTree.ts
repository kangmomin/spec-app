import { useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { useCurrentDoc } from "@/features/shell/CurrentDocContext";
import { deleteEntry, getTree, moveDoc, renameEntry, toAppError, type AppError, type TreeNode } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { useSaveGuard } from "@/lib/saveGuard";

export const PREFIX_PATTERN = /^[A-Z]{2,5}$/;
export const PREFIX_FORMAT_MESSAGE = "접두어는 영문 대문자 2~5자입니다";

export function useTree() {
  return useQuery({ queryKey: queryKeys.tree, queryFn: getTree });
}

// Why: 머리말(DocHeader)과 같은 이름을 보인다. 속성 오류 문서는 제목이 없어서 파일 이름을 쓴다.
export function displayName(node: TreeNode): string {
  if (node.kind === "folder") return node.name;
  return node.title || node.name.replace(/\.md$/i, "");
}

export function parentOf(path: string): string {
  const slash = path.lastIndexOf("/");
  return slash < 0 ? "" : path.slice(0, slash);
}

export function ancestorsOf(path: string): string[] {
  const parts = path.split("/");
  return parts.slice(0, -1).map((_, i) => parts.slice(0, i + 1).join("/"));
}

export function covers(entryPath: string, path: string | null): boolean {
  return path !== null && (path === entryPath || path.startsWith(`${entryPath}/`));
}

export function folderPaths(nodes: TreeNode[], out: string[] = []): string[] {
  for (const node of nodes) {
    if (node.kind !== "folder") continue;
    out.push(node.path);
    if (node.children) folderPaths(node.children, out);
  }
  return out;
}

export function entryErrorText(error: AppError): string {
  switch (error.code) {
    case "PREFIX_INVALID":
      return PREFIX_FORMAT_MESSAGE;
    case "PREFIX_DUPLICATE":
      return "이미 사용 중인 접두어입니다";
    case "PATH_NOT_EMPTY":
      return "문서가 아닌 파일이 있어서 폴더를 삭제할 수 없습니다";
    default:
      return error.message;
  }
}

export function invalidateTreeAndStatus(queryClient: QueryClient) {
  void queryClient.invalidateQueries({ queryKey: queryKeys.status });
  return queryClient.invalidateQueries({ queryKey: queryKeys.tree });
}

function removeDocQueries(queryClient: QueryClient, path: string) {
  queryClient.removeQueries({
    predicate: ({ queryKey }) =>
      queryKey[0] === queryKeys.docs[0] && typeof queryKey[1] === "string" && covers(path, queryKey[1]),
  });
}

export type EntryResult =
  | { status: "done"; path: string }
  // Why: flush가 CONFLICT이면 편집기의 SaveConflictDialog가 선택을 받는다. 트리는 문구를 표시하지 않는다.
  | { status: "conflict" }
  | { status: "failed"; message: string };

const FLUSH_FAILED = {
  rename: "저장하지 못해서 이름을 바꾸지 않았습니다",
  move: "저장하지 못해서 옮기지 않았습니다",
};

export function useEntryActions() {
  const queryClient = useQueryClient();
  const guard = useSaveGuard();
  const { path: openPath, replacePath, closeDoc } = useCurrentDoc();

  async function relocate(kind: "rename" | "move", node: TreeNode, run: () => Promise<string>): Promise<EntryResult> {
    // Why: 남은 입력을 이전 경로에 먼저 저장해야 새 경로에서 다시 읽은 내용이 입력과 같다.
    if (covers(node.path, openPath)) {
      const flushed = await guard.flush();
      if (!flushed.ok) {
        return flushed.error.code === "CONFLICT" ? { status: "conflict" } : { status: "failed", message: FLUSH_FAILED[kind] };
      }
    }
    let newPath: string;
    try {
      newPath = await run();
    } catch (e) {
      return { status: "failed", message: entryErrorText(toAppError(e)) };
    }
    if (newPath !== node.path) removeDocQueries(queryClient, node.path);
    replacePath(node.path, newPath);
    await invalidateTreeAndStatus(queryClient);
    return { status: "done", path: newPath };
  }

  async function remove(node: TreeNode): Promise<EntryResult> {
    const open = covers(node.path, openPath);
    // Why: 삭제가 실패하면 입력을 버리지 않도록 cancel 대신 pause로 멈추고 결과를 본 다음 정한다.
    if (open) await guard.pause();
    try {
      await deleteEntry(node.path);
    } catch (e) {
      if (open) guard.resume();
      return { status: "failed", message: entryErrorText(toAppError(e)) };
    }
    if (open) {
      guard.cancel();
      closeDoc();
    }
    removeDocQueries(queryClient, node.path);
    await invalidateTreeAndStatus(queryClient);
    return { status: "done", path: node.path };
  }

  return {
    rename: (node: TreeNode, newName: string) => relocate("rename", node, () => renameEntry(node.path, newName)),
    move: (node: TreeNode, targetFolderPath: string) => relocate("move", node, () => moveDoc(node.path, targetFolderPath)),
    remove,
  };
}
