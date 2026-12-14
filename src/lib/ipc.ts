import { invoke } from "@tauri-apps/api/core";

// Rust serde 구조체와 같은 필드 이름을 쓴다. 없는 값은 null이고 필드를 생략하지 않는다.

export type DocStatus = "draft" | "review" | "approved" | "undecided";

export const DOC_STATUSES: readonly DocStatus[] = ["draft", "review", "approved", "undecided"];

export type ProjectInfo = { path: string; name: string; prefix: string; docsRoot: string };

export type DocMeta = {
  id: string;
  title: string;
  status: DocStatus;
  version: string;
  features: string[];
  related: string[];
  qa: string[];
};

export type DocFile = {
  path: string;
  meta: DocMeta | null;
  /** metaError가 null이면 front matter를 뺀 본문, 아니면 파일 원문 전체 */
  body: string;
  metaError: string | null;
  /** 파일 바이트의 SHA-256. writeDoc의 baseHash로 돌려보낸다 */
  hash: string;
};

export type TreeNode = {
  kind: "folder" | "doc";
  name: string;
  path: string;
  prefix: string | null;
  id: string | null;
  title: string | null;
  metaError: boolean;
  children: TreeNode[] | null;
};

export type StatusInfo = { changedDocs: string[]; hasChanges: boolean };
export type RecordInfo = { commitId: string; fileCount: number };
export type Author = { name: string; email: string };
export type CreatedDoc = { path: string; meta: DocMeta };
export type WriteResult = { hash: string; written: boolean };

export type ErrorCode =
  | "NOT_A_PROJECT"
  | "CONFIG_INVALID"
  | "PATH_NOT_EMPTY"
  | "PREFIX_INVALID"
  | "PREFIX_DUPLICATE"
  | "NAME_INVALID"
  | "PATH_EXISTS"
  | "NOT_FOUND"
  | "PATH_OUTSIDE_PROJECT"
  | "FRONTMATTER_INVALID"
  | "CONFLICT"
  | "NO_CHANGES"
  | "REASON_EMPTY"
  | "AUTHOR_MISSING"
  | "AUTHOR_INVALID"
  | "IO";

export type AppError = { code: ErrorCode; message: string };

/** invoke가 던진 값을 AppError로 바꾼다. 모르는 형태는 IO로 본다 */
export function toAppError(e: unknown): AppError {
  if (typeof e === "object" && e !== null && "code" in e && "message" in e) {
    return e as AppError;
  }
  return { code: "IO", message: e instanceof Error ? e.message : String(e) };
}

export const getProject = () => invoke<ProjectInfo | null>("get_project");
export const createProject = (path: string, name: string, prefix: string, author: Author | null) =>
  invoke<ProjectInfo>("create_project", { path, name, prefix, author });
export const openProject = (path: string) => invoke<ProjectInfo>("open_project", { path });

export const getTree = () => invoke<TreeNode[]>("get_tree");
export const createFolder = (parentPath: string, name: string, prefix: string) =>
  invoke<TreeNode>("create_folder", { parentPath, name, prefix });
export const createDoc = (folderPath: string, title: string) =>
  invoke<CreatedDoc>("create_doc", { folderPath, title });
export const readDoc = (path: string) => invoke<DocFile>("read_doc", { path });
export const writeDoc = (path: string, meta: DocMeta, body: string, baseHash: string) =>
  invoke<WriteResult>("write_doc", { path, meta, body, baseHash });
export const renameEntry = (path: string, newName: string) =>
  invoke<string>("rename_entry", { path, newName });
export const moveDoc = (path: string, targetFolderPath: string) =>
  invoke<string>("move_doc", { path, targetFolderPath });
export const deleteEntry = (path: string) => invoke<void>("delete_entry", { path });

export const getStatus = () => invoke<StatusInfo>("get_status");
export const recordChanges = (reason: string) => invoke<RecordInfo>("record_changes", { reason });
export const getAuthor = () => invoke<Author | null>("get_author");
export const setAuthor = (name: string, email: string) => invoke<void>("set_author", { name, email });
