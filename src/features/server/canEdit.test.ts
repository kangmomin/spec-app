import { describe, expect, it } from "vitest";
import cases from "../../../contract/access-cases.json";
import type { Grant, Role, ServerLink, ServerLinkState } from "@/lib/ipc";
import { access, canEdit, type Access } from "./canEdit";

type Case = { name: string; role: Role | null; grants: Grant[]; path: string; expected: Access };

// Why: 서버·앱 Rust(spec_core::access)와 같은 사례 표를 읽어 판정이 어긋나지 않게 한다.
const table = cases as unknown as Case[];

function link(role: Role | null, grants: Grant[] = [], state: ServerLinkState = "fresh"): ServerLink {
  return { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role, grants, state };
}

const folderEditor: Grant = { type: "folder", path: "결제", relation: "editor" };

describe("access (CT-03 사례 표)", () => {
  it("CT-03 사례 표는 10개 이상이다", () => {
    expect(table.length).toBeGreaterThanOrEqual(10);
  });

  it.each(table)("CT-03 $name", ({ role, grants, path, expected }) => {
    expect(access(role, grants, path)).toBe(expected);
  });
});

describe("canEdit (CT-10 읽기 전용 규칙)", () => {
  it("CT-10 링크가 없는 프로젝트는 편집할 수 있다", () => {
    expect(canEdit(null, "결제/환불.md")).toBe(true);
  });

  it("CT-10 링크를 읽는 중이거나 읽지 못했으면(undefined) 편집할 수 없다", () => {
    expect(canEdit(undefined, "결제/환불.md")).toBe(false);
  });

  it("CT-10 revoked면 저장된 역할이 owner여도 편집할 수 없다", () => {
    expect(canEdit(link("owner", [], "revoked"), "결제/환불.md")).toBe(false);
  });

  it.each<{ name: string; value: ServerLink; path: string; expected: boolean }>([
    { name: "project viewer는 읽기만", value: link("viewer"), path: "결제/환불.md", expected: false },
    { name: "project editor는 편집", value: link("editor"), path: "결제/환불.md", expected: true },
    { name: "admin은 편집", value: link("admin"), path: "수강/a.md", expected: true },
    { name: "owner는 편집", value: link("owner"), path: "수강/a.md", expected: true },
    { name: "폴더 editor는 그 폴더 문서 편집", value: link(null, [folderEditor]), path: "결제/환불.md", expected: true },
    { name: "폴더 editor는 형제 폴더 문서 편집 불가", value: link(null, [folderEditor]), path: "수강/a.md", expected: false },
    { name: "project viewer + 폴더 editor = 그 폴더 편집", value: link("viewer", [folderEditor]), path: "결제/환불.md", expected: true },
    { name: "stale은 저장된 권한으로 판정(editor)", value: link("editor", [], "stale"), path: "a.md", expected: true },
    { name: "stale은 저장된 권한으로 판정(viewer)", value: link("viewer", [], "stale"), path: "a.md", expected: false },
  ])("CT-10 $name", ({ value, path, expected }) => {
    expect(canEdit(value, path)).toBe(expected);
  });
});
