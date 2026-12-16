import { screen, waitFor, within } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import { act } from "react";
import { describe, expect, it } from "vitest";
import manifest from "../../../contract/http/manifest.json";
import type { Member, Role, ServerLink } from "@/lib/ipc";
import { appError, callsOf, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { ShareView } from "./ShareView";

const HEADING = "사람";
const WHOLE_PROJECT = "프로젝트 전체";
const REMOVE = "제거";
const LABEL: Record<Role, string> = { owner: "소유자", admin: "관리자", editor: "편집자", viewer: "열람자" };
const PENDING = "초대 대기";
const INVITE = "초대";
const EMAIL_FIELD = "이메일";
const ME = "(나)";

const project = { type: "project" as const, path: "" };

function member(id: string, email: string, role: Role, patch: Partial<Member> = {}): Member {
  return { id, email, name: null, role, target: project, pending: false, isMe: false, ...patch };
}

const owner = member("1", "owner@example.com", "owner", { name: "Owner" });
const admin = member("2", "admin@example.com", "admin");
const editor = member("3", "editor@example.com", "editor", { pending: true });
const folder = member("4", "folder@example.com", "editor", { target: { type: "folder", path: "결제" } });

function link(role: Role | null): ServerLink {
  return { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role, grants: [], state: "fresh" };
}

function renderSection(role: Role | null, members: Member[], overrides: Record<string, IpcHandler> = {}) {
  const ipc = mockCommands({
    ...serverHandlers(link(role)),
    list_members: () => members,
    get_server_manifest: () => manifest,
    invite_member: () => members,
    remove_member: () => members,
    ...overrides,
  });
  const user = userEvent.setup();
  renderWithClient(<ShareView />);
  return { ...ipc, user };
}

function rowOf(text: string): HTMLElement {
  const row = screen.getByText(text).closest<HTMLElement>("tr, li, [role='row'], [role='listitem']");
  if (!row) throw new Error(`멤버 행을 찾지 못했습니다: ${text}`);
  return row;
}

function isInactive(el: HTMLElement): boolean {
  return el.hasAttribute("disabled") || el.getAttribute("aria-disabled") === "true" || el.hasAttribute("data-disabled");
}

async function optionsOf(user: UserEvent, combobox: HTMLElement): Promise<string[]> {
  await user.click(combobox);
  const options = await screen.findAllByRole("option");
  return options.map((o) => o.textContent?.trim() ?? "");
}

async function waitBriefly() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 100)));
}

describe("ShareView 사람 절", () => {
  it("링크가 없으면 사람 절을 숨기고 목록을 읽지 않는다", async () => {
    const { calls } = mockCommandsForHidden(null);

    await waitBriefly();

    expect(screen.queryByRole("heading", { name: HEADING })).not.toBeInTheDocument();
    expect(callsOf(calls, "list_members")).toHaveLength(0);
  });

  it.each<Role | null>(["editor", "viewer", null])("내 역할이 admin보다 낮으면(%s) 숨긴다", async (role) => {
    const { calls } = renderSection(role, [owner]);

    await waitBriefly();

    expect(screen.queryByRole("heading", { name: HEADING })).not.toBeInTheDocument();
    expect(callsOf(calls, "list_members")).toHaveLength(0);
  });

  it("owner가 보면 행마다 이메일(나), 역할, 대상, 대기 표시를 보인다", async () => {
    renderSection("owner", [{ ...owner, isMe: true }, admin, editor, folder]);

    expect(await screen.findByRole("heading", { name: HEADING })).toBeInTheDocument();
    await screen.findByText(admin.email);
    const me = rowOf(ME);
    expect(me).toHaveTextContent(LABEL.owner);
    expect(me).toHaveTextContent(WHOLE_PROJECT);
    expect(within(rowOf(editor.email)).getByText(PENDING)).toBeInTheDocument();
    expect(rowOf(admin.email)).not.toHaveTextContent(PENDING);
    const folderRow = rowOf(folder.email);
    expect(folderRow).toHaveTextContent("폴더: 결제");
    expect(folderRow).toHaveTextContent(LABEL.editor);
  });

  it("owner 행은 역할 선택·제거가 없고, folder 행은 역할 선택과 제거가 있다", async () => {
    renderSection("owner", [{ ...owner, isMe: true }, folder]);

    await screen.findByText(folder.email);
    const me = rowOf(ME);
    expect(within(me).queryByRole("combobox")).not.toBeInTheDocument();
    expect(within(me).queryByRole("button", { name: REMOVE })).not.toBeInTheDocument();
    const folderRow = rowOf(folder.email);
    // Why: 폴더 행도 역할(편집자·열람자)을 바꿀 수 있게 되었다.
    expect(within(folderRow).getByRole("combobox")).toBeInTheDocument();
    expect(within(folderRow).getByRole("button", { name: REMOVE })).not.toHaveAttribute("aria-disabled");
  });

  it("owner가 보면 project 행 역할 선택지는 관리자·편집자·열람자이고 바꾸면 invite_member 결과로 바꾼다", async () => {
    const changed = [owner, { ...editor, role: "viewer" as const }];
    const { user, calls } = renderSection("owner", [owner, editor], { invite_member: () => changed });

    await screen.findByText(editor.email);
    const select = within(rowOf(editor.email)).getByRole("combobox");
    expect(await optionsOf(user, select)).toEqual([LABEL.admin, LABEL.editor, LABEL.viewer]);
    await user.click(screen.getByRole("option", { name: LABEL.viewer }));

    await waitFor(() => expect(callsOf(calls, "invite_member")).toHaveLength(1));
    expect(callsOf(calls, "invite_member")[0].args).toEqual({ email: editor.email, role: "viewer", target: project });
    await waitFor(() => expect(within(rowOf(editor.email)).getByRole("combobox")).toHaveTextContent(LABEL.viewer));
    expect(callsOf(calls, "refresh_server_link")).toHaveLength(0);
  });

  it("admin이 보면 선택지는 편집자·열람자이고 admin 행은 비활성이며 이유를 aria-describedby로 알린다", async () => {
    const me = member("5", "me@example.com", "admin", { isMe: true });
    const { user } = renderSection("admin", [owner, me, admin, editor]);

    await screen.findByText(admin.email);
    const adminRow = rowOf(admin.email);
    const adminSelect = within(adminRow).getByRole("combobox");
    expect(isInactive(adminSelect)).toBe(true);
    const reasonId = adminSelect.getAttribute("aria-describedby");
    expect(reasonId).toBeTruthy();
    expect(document.getElementById(reasonId!)?.textContent?.trim()).toBe("관리자는 소유자만 바꿀 수 있습니다");
    expect(isInactive(within(adminRow).getByRole("button", { name: REMOVE }))).toBe(true);

    expect(await optionsOf(user, within(rowOf(editor.email)).getByRole("combobox"))).toEqual([
      LABEL.editor,
      LABEL.viewer,
    ]);
  });

  it("제거를 누르면 remove_member를 부르고 반환 목록으로 바꾼다", async () => {
    const { user, calls } = renderSection("owner", [owner, folder], { remove_member: () => [owner] });

    await screen.findByText(folder.email);
    await user.click(within(rowOf(folder.email)).getByRole("button", { name: REMOVE }));

    await waitFor(() => expect(screen.queryByText(folder.email)).not.toBeInTheDocument());
    expect(callsOf(calls, "remove_member")).toEqual([{ cmd: "remove_member", args: { memberId: folder.id } }]);
    expect(callsOf(calls, "refresh_server_link")).toHaveLength(0);
  });

  it("바뀐 행이 나(isMe)이면 refresh_server_link를 부른다", async () => {
    const myFolder = member("6", "me@example.com", "editor", { isMe: true, target: { type: "folder", path: "결제" } });
    const me = member("5", "me-admin@example.com", "admin", { isMe: true });
    const { user, calls } = renderSection("admin", [owner, me, myFolder], { remove_member: () => [owner, me] });

    await screen.findByText(myFolder.email);
    const row = screen
      .getAllByText(ME)
      .map((el) => el.closest<HTMLElement>("tr, li, [role='row'], [role='listitem']"))
      .find((r) => r?.textContent?.includes("결제"));
    expect(row).toBeTruthy();
    await user.click(within(row!).getByRole("button", { name: REMOVE }));

    await waitFor(() => expect(callsOf(calls, "refresh_server_link")).toHaveLength(1));
  });

  it("초대는 이메일·역할·대상으로 invite_member를 부르고 반환 목록으로 바꾼다", async () => {
    const invited = member("7", "new@example.com", "viewer", { pending: true });
    const { user, calls } = renderSection("owner", [owner], { invite_member: () => [owner, invited] });

    await screen.findByText(owner.email);
    await user.type(screen.getByRole("textbox", { name: EMAIL_FIELD }), "new@example.com");
    const form = screen.getByRole("button", { name: INVITE }).closest("form") as HTMLElement;
    expect(await optionsOf(user, within(form).getByRole("combobox"))).toEqual([LABEL.admin, LABEL.editor, LABEL.viewer]);
    await user.click(screen.getByRole("option", { name: LABEL.viewer }));
    await user.click(screen.getByRole("button", { name: INVITE }));

    await waitFor(() => expect(callsOf(calls, "invite_member")).toHaveLength(1));
    expect(callsOf(calls, "invite_member")[0].args).toEqual({ email: "new@example.com", role: "viewer", target: project });
    expect(await screen.findByText(invited.email)).toBeInTheDocument();
  });

  it("이메일이 잘못되면(INVALID_INPUT) 이메일 입력란이 aria-invalid이고 이유를 알린다", async () => {
    const { user } = renderSection("owner", [owner], {
      invite_member: () => {
        throw appError("INVALID_INPUT", "이메일 형식이 맞지 않습니다");
      },
    });

    await screen.findByText(owner.email);
    const email = screen.getByRole("textbox", { name: EMAIL_FIELD });
    await user.type(email, "not-an-email");
    await user.click(screen.getByRole("button", { name: INVITE }));

    await waitFor(() => expect(email).toHaveAttribute("aria-invalid", "true"));
    expect(email).toHaveAccessibleDescription(expect.stringContaining("이메일 형식이 올바르지 않습니다"));
  });
});

function mockCommandsForHidden(value: ServerLink | null) {
  const ipc = mockCommands({ ...serverHandlers(value), list_members: () => [owner], get_server_manifest: () => manifest });
  renderWithClient(<ShareView />);
  return ipc;
}

describe("ShareView 서버 연결 정보", () => {
  it("읽지 못하면 권한 없음과 다른 문구와 다시 시도를 보이고, 다시 시도가 성공하면 제목으로 포커스를 옮긴다", async () => {
    let fail = true;
    const { calls } = mockCommands({
      ...serverHandlers(link("owner")),
      get_server_link: () => {
        if (fail) throw appError("SERVER_UNREACHABLE", "offline");
        return link("owner");
      },
      list_members: () => [owner],
      get_server_manifest: () => manifest,
    });
    const user = userEvent.setup();
    renderWithClient(<ShareView />);

    expect(await screen.findByRole("alert")).toHaveTextContent("서버 연결 정보를 읽지 못했습니다");
    expect(screen.queryByText("이 프로젝트의 사람을 관리할 권한이 없습니다")).not.toBeInTheDocument();

    fail = false;
    await user.click(screen.getByRole("button", { name: "다시 시도" }));

    await waitFor(() => expect(screen.getByRole("heading", { name: "공유·권한" })).toHaveFocus());
    expect(callsOf(calls, "get_server_link")).toHaveLength(2);
    expect(await screen.findByRole("heading", { name: HEADING })).toBeInTheDocument();
  });
});
