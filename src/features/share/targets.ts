import type { LinkTarget, ServerManifest, ShareTarget, ShareTargetOption } from "./types";

export const PROJECT_LABEL = "프로젝트 전체";

function invalidChar(ch: string): boolean {
  const code = ch.codePointAt(0) ?? 0;
  return ch === "\\" || ch === ":" || code < 0x20 || (code >= 0x7f && code <= 0x9f);
}

// Why: 서버 경로 검사(RelPath::is_valid_segment)와 같게 둔다. 서버가 거부할 대상을 고르지 못하게 한다.
function validPath(path: string): boolean {
  return path.split("/").every((seg) => seg !== "" && !seg.startsWith(".") && ![...seg].some(invalidChar));
}

function docsRelative(path: string, docsRoot: string): string | null {
  if (docsRoot === ".") return path;
  const prefix = `${docsRoot}/`;
  return path.startsWith(prefix) ? path.slice(prefix.length) : null;
}

export function targetLabel(target: ShareTarget): string {
  if (target.type === "project") return PROJECT_LABEL;
  if (target.type === "folder") return `폴더: ${target.path}`;
  return `문서: ${target.path.replace(/\.md$/, "")}`;
}

export function targetKey(target: ShareTarget): string {
  return `${target.type}:${target.path}`;
}

export const PROJECT_TARGET: ShareTargetOption = { type: "project", path: "", label: PROJECT_LABEL };

export function shareTargets(manifest: ServerManifest): ShareTargetOption[] {
  const options: ShareTargetOption[] = [];
  for (const entry of manifest.entries) {
    if (entry.kind === "file") continue;
    const path = docsRelative(entry.path, manifest.config.docsRoot);
    if (!path || !validPath(path)) continue;
    const target: ShareTarget = { type: entry.kind === "dir" ? "folder" : "doc", path };
    options.push({ ...target, label: targetLabel(target) });
  }
  options.sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  return [PROJECT_TARGET, ...options];
}

export type LinkTargetOption = LinkTarget & { label: string };

// Why: 링크는 폴더·문서에만 만든다. 사람 절과 같은 대상 목록에서 프로젝트 전체를 뺀다.
export function linkTargets(options: ShareTargetOption[]): LinkTargetOption[] {
  return options.filter((o): o is LinkTargetOption => o.type !== "project");
}
