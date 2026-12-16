import { describe, expect, it } from "vitest";
import type { Member, Role } from "@/lib/ipc";
import manifestCase from "../../../contract/http/manifest.json";
import { shareErrorMessage } from "./messages";
import { allowedRoles, rowLock } from "./roles";
import { shareTargets, targetLabel } from "./targets";
import type { ServerManifest } from "./types";

function manifest(docsRoot: string, entries: ServerManifest["entries"]): ServerManifest {
  return { head: "h", config: { docsRoot }, entries };
}

const dir = (path: string) => ({ path, kind: "dir" as const });
const doc = (path: string) => ({ path, kind: "doc" as const, docId: "X-1" });
const file = (path: string) => ({ path, kind: "file" as const });

describe("shareTargets", () => {
  it("CT-01 docsRoot 'docs'면 접두어를 떼고 프로젝트 → 경로 사전순으로 정렬하고 label을 붙인다", () => {
    const result = shareTargets(
      manifest("docs", [
        dir("docs"),
        doc("docs/결제/환불.md"),
        file(".gitattributes"),
        dir("docs/결제"),
        doc("docs/개요.md"),
        file("docs/결제/image.png"),
      ]),
    );

    expect(result).toEqual([
      { type: "project", path: "", label: "프로젝트 전체" },
      { type: "doc", path: "개요.md", label: "문서: 개요" },
      { type: "folder", path: "결제", label: "폴더: 결제" },
      { type: "doc", path: "결제/환불.md", label: "문서: 결제/환불" },
    ]);
  });

  it("CT-01 계약 manifest.json을 읽는다", () => {
    expect(shareTargets(manifestCase as ServerManifest).map((t) => t.label)).toEqual([
      "프로젝트 전체",
      "문서: 개요",
      "폴더: 결제",
      "문서: 결제/환불",
    ]);
  });

  it("CT-01 docsRoot '.'이면 경로를 그대로 쓴다", () => {
    const result = shareTargets(manifest(".", [dir("결제"), doc("결제/환불.md"), file("README.txt")]));

    expect(result.map(({ type, path }) => ({ type, path }))).toEqual([
      { type: "project", path: "" },
      { type: "folder", path: "결제" },
      { type: "doc", path: "결제/환불.md" },
    ]);
  });

  it("CT-01 접두어 밖·docsRoot 자체·'.' 시작 요소·'\\'·':'·제어 문자 경로를 뺀다", () => {
    const result = shareTargets(
      manifest("docs", [
        dir("docs"),
        dir("docsx"),
        doc("docsx/a.md"),
        dir("other"),
        doc("other/b.md"),
        dir(".github"),
        doc(".github/c.md"),
        dir("docs/.assets"),
        doc("docs/.assets/d.md"),
        doc("docs/결제/.hidden.md"),
        doc("docs/a\\b.md"),
        doc("docs/c:d.md"),
        doc("docs/e\u0001f.md"),
        doc("docs/g\u007fh.md"),
        dir("docs/결제"),
      ]),
    );

    expect(result.map((t) => t.path)).toEqual(["", "결제"]);
  });

  it("CT-01 docsRoot '.'이어도 '.spec'·'.github'는 뺀다", () => {
    const result = shareTargets(manifest(".", [dir(".spec"), file(".spec/config.json"), dir(".github"), dir("결제")]));

    expect(result.map((t) => t.path)).toEqual(["", "결제"]);
  });
});

describe("targetLabel", () => {
  it("CT-01 행 표시용 label은 대상 종류에 따라 다르다", () => {
    expect(targetLabel({ type: "project", path: "" })).toBe("프로젝트 전체");
    expect(targetLabel({ type: "folder", path: "결제" })).toBe("폴더: 결제");
    expect(targetLabel({ type: "doc", path: "결제/환불.md" })).toBe("문서: 결제/환불");
  });
});

describe("allowedRoles", () => {
  it.each<["owner" | "admin", Member["target"]["type"], Role[]]>([
    ["owner", "project", ["admin", "editor", "viewer"]],
    ["owner", "folder", ["editor", "viewer"]],
    ["owner", "doc", ["editor", "viewer"]],
    ["admin", "project", ["editor", "viewer"]],
    ["admin", "folder", ["editor", "viewer"]],
    ["admin", "doc", ["editor", "viewer"]],
  ])("CT-01 %s가 %s 대상에 줄 수 있는 역할", (myRole, type, expected) => {
    expect(allowedRoles(myRole, type)).toEqual(expected);
  });
});

function member(id: string, email: string, role: Role, patch: Partial<Member> = {}): Member {
  return { id, email, name: null, role, target: { type: "project", path: "" }, pending: false, isMe: false, ...patch };
}

describe("rowLock", () => {
  const owner = member("1", "owner@example.com", "owner");
  const me = member("2", "me@example.com", "admin", { isMe: true });
  const myFolder = member("3", "me@example.com", "editor", { isMe: true, target: { type: "folder", path: "결제" } });
  const otherAdmin = member("4", "admin@example.com", "admin");
  const otherAdminFolder = member("5", "Admin@Example.com", "viewer", { target: { type: "folder", path: "결제" } });
  const editor = member("6", "editor@example.com", "editor");
  const editorDoc = member("7", "editor@example.com", "viewer", { target: { type: "doc", path: "결제/환불.md" } });
  const members = [owner, me, myFolder, otherAdmin, otherAdminFolder, editor, editorDoc];

  it("CT-01 owner 행은 누가 보든 잠긴다", () => {
    expect(rowLock("owner", owner, members)).toBe("소유자는 바꿀 수 없습니다");
    expect(rowLock("admin", owner, members)).toBe("소유자는 바꿀 수 없습니다");
  });

  it("CT-01 admin이 보면 다른 관리자의 project·folder 행과 내 행이 잠긴다", () => {
    const reason = "관리자는 소유자만 바꿀 수 있습니다";
    expect(rowLock("admin", otherAdmin, members)).toBe(reason);
    expect(rowLock("admin", otherAdminFolder, members)).toBe(reason);
    expect(rowLock("admin", me, members)).toBe(reason);
    expect(rowLock("admin", myFolder, members)).toBe(reason);
  });

  it("CT-01 admin이 보면 편집자의 project·doc 행은 잠기지 않는다", () => {
    expect(rowLock("admin", editor, members)).toBeNull();
    expect(rowLock("admin", editorDoc, members)).toBeNull();
  });

  it("CT-01 owner가 보면 admin 행은 바꿀 수 있다", () => {
    expect(rowLock("owner", otherAdmin, members)).toBeNull();
    expect(rowLock("owner", otherAdminFolder, members)).toBeNull();
    expect(rowLock("owner", me, members)).toBeNull();
  });

  it("같은 이메일의 project 행이 여러 개면 가장 높은 역할로 판정한다", () => {
    const low = member("8", "two@example.com", "viewer");
    const high = member("9", "TWO@example.com", "admin");
    const folderRow = member("10", "two@example.com", "editor", { target: { type: "folder", path: "결제" } });
    const rows = [owner, low, high, folderRow];
    const reason = "관리자는 소유자만 바꿀 수 있습니다";
    expect(rowLock("admin", low, rows)).toBe(reason);
    expect(rowLock("admin", folderRow, rows)).toBe(reason);
    expect(rowLock("admin", folderRow, [owner, folderRow, low, high])).toBe(reason);
  });
});

describe("shareErrorMessage", () => {
  it.each<[string, "invite" | "change" | "remove", string]>([
    ["INVALID_INPUT", "invite", "이메일 형식이 올바르지 않습니다"],
    ["FORBIDDEN", "invite", "관리자·소유자의 권한은 소유자만 바꿀 수 있습니다"],
    ["FORBIDDEN", "change", "이 작업을 할 권한이 없습니다"],
    ["FORBIDDEN", "remove", "이 작업을 할 권한이 없습니다"],
    ["NOT_FOUND", "invite", "대상을 찾을 수 없습니다. 목록을 다시 읽었습니다"],
    ["NOT_FOUND", "change", "이미 바뀐 항목입니다. 목록을 다시 읽었습니다"],
    ["NOT_FOUND", "remove", "이미 바뀐 항목입니다. 목록을 다시 읽었습니다"],
    ["OWNER_REQUIRED", "remove", "소유자는 바꿀 수 없습니다"],
    ["RATE_LIMITED", "invite", "요청이 너무 많습니다. 잠시 뒤 다시 시도하십시오"],
    ["UNAVAILABLE", "invite", "서버에 연결할 수 없습니다"],
    ["SERVER_UNREACHABLE", "change", "서버에 연결할 수 없습니다"],
    ["NOT_SIGNED_IN", "remove", "서버 로그인이 끝났습니다. 다시 로그인하십시오"],
    ["IO", "invite", "작업하지 못했습니다"],
    ["SOMETHING_NEW", "change", "작업하지 못했습니다"],
  ])("CT-01 %s(%s) → %s", (code, op, text) => {
    expect(shareErrorMessage(code, op)).toBe(text);
  });
});
