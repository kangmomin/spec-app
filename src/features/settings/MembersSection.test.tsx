import { screen, waitFor, within } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import { act } from "react";
import { describe, expect, it } from "vitest";
import type { Member, Role, ServerLink } from "@/lib/ipc";
import { appError, callsOf, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { MembersSection } from "./MembersSection";

// CT-12 설정 `서버 프로젝트 멤버` 절.

const HEADING = "서버 프로젝트 멤버";
const WHOLE_PROJECT = "프로젝트 전체";
const REMOVE = "제거";
// [Assumption] Plan에 문구가 없는 항목: 역할 글자, 대기 표시, 초대 입력란·버튼 이름.
const LABEL: Record<Role, string> = { owner: "소유자", admin: "관리자", editor: "편집자", viewer: "열람자" };
const PENDING = /대기/;
const INVITE = "초대";
const EMAIL_FIELD = "이메일";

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
    invite_member: () => members,
    set_member_role: () => members,
    remove_member: () => members,
    ...overrides,
  });
  const user = userEvent.setup();
  renderWithClient(<MembersSection />);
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

describe("MembersSection (CT-12)", () => {
  it("CT-12 링크가 없으면 멤버 절을 숨기고 목록을 읽지 않는다", async () => {
    const { calls } = mockCommandsForHidden(null);

    await waitBriefly();

    expect(screen.queryByRole("heading", { name: HEADING })).not.toBeInTheDocument();
    expect(callsOf(calls, "list_members")).toHaveLength(0);
  });

  it.each<Role | null>(["editor", "viewer", null])("CT-12 내 역할이 admin보다 낮으면(%s) 숨긴다", async (role) => {
    const { calls } = renderSection(role, [owner]);

    await waitBriefly();

    expect(screen.queryByRole("heading", { name: HEADING })).not.toBeInTheDocument();
    expect(callsOf(calls, "list_members")).toHaveLength(0);
  });

  it("CT-12 owner가 보면 행마다 이메일(나), 역할, 대상, 대기 표시를 보인다", async () => {
    renderSection("owner", [{ ...owner, isMe: true }, admin, editor, folder]);

    expect(await screen.findByRole("heading", { name: HEADING })).toBeInTheDocument();
    const me = rowOf("나");
    expect(me).toHaveTextContent(LABEL.owner);
    expect(me).toHaveTextContent(WHOLE_PROJECT);
    expect(within(rowOf(editor.email)).getByText(PENDING)).toBeInTheDocument();
    expect(rowOf(admin.email)).not.toHaveTextContent(PENDING);
    const folderRow = rowOf(folder.email);
    expect(folderRow).toHaveTextContent("결제");
    expect(folderRow).toHaveTextContent(LABEL.editor);
  });

  it("CT-12 owner 행은 역할 선택·제거가 없고, folder·doc 행은 역할 글자와 제거만 있다", async () => {
    renderSection("owner", [{ ...owner, isMe: true }, folder]);

    await screen.findByRole("heading", { name: HEADING });
    const me = rowOf("나");
    expect(within(me).queryByRole("combobox")).not.toBeInTheDocument();
    expect(within(me).queryByRole("button", { name: REMOVE })).not.toBeInTheDocument();
    const folderRow = rowOf(folder.email);
    expect(within(folderRow).queryByRole("combobox")).not.toBeInTheDocument();
    expect(within(folderRow).getByRole("button", { name: REMOVE })).toBeEnabled();
  });

  it("CT-12 owner가 보면 project 행 역할 선택지는 관리자·편집자·열람자이고 바꾸면 set_member_role 결과로 바꾼다", async () => {
    const changed = [owner, { ...editor, role: "viewer" as const }];
    const { user, calls } = renderSection("owner", [owner, editor], { set_member_role: () => changed });

    await screen.findByRole("heading", { name: HEADING });
    const select = within(rowOf(editor.email)).getByRole("combobox");
    expect(await optionsOf(user, select)).toEqual([LABEL.admin, LABEL.editor, LABEL.viewer]);
    await user.click(screen.getByRole("option", { name: LABEL.viewer }));

    await waitFor(() => expect(callsOf(calls, "set_member_role")).toHaveLength(1));
    expect(callsOf(calls, "set_member_role")[0].args).toEqual({ memberId: editor.id, role: "viewer" });
    await waitFor(() => expect(within(rowOf(editor.email)).getByRole("combobox")).toHaveTextContent(LABEL.viewer));
    expect(callsOf(calls, "refresh_server_link")).toHaveLength(0);
  });

  it("CT-12 admin이 보면 선택지는 편집자·열람자이고 admin 행은 비활성이며 이유를 aria-describedby로 알린다", async () => {
    const me = member("5", "me@example.com", "admin", { isMe: true });
    const { user } = renderSection("admin", [owner, me, admin, editor]);

    await screen.findByRole("heading", { name: HEADING });
    const adminRow = rowOf(admin.email);
    const adminSelect = within(adminRow).getByRole("combobox");
    expect(isInactive(adminSelect)).toBe(true);
    const reasonId = adminSelect.getAttribute("aria-describedby");
    expect(reasonId).toBeTruthy();
    expect(document.getElementById(reasonId!)?.textContent?.trim()).toBeTruthy();
    expect(isInactive(within(adminRow).getByRole("button", { name: REMOVE }))).toBe(true);

    expect(await optionsOf(user, within(rowOf(editor.email)).getByRole("combobox"))).toEqual([
      LABEL.editor,
      LABEL.viewer,
    ]);
  });

  it("CT-12 제거를 누르면 remove_member를 부르고 반환 목록으로 바꾼다", async () => {
    const { user, calls } = renderSection("owner", [owner, folder], { remove_member: () => [owner] });

    await screen.findByRole("heading", { name: HEADING });
    await user.click(within(rowOf(folder.email)).getByRole("button", { name: REMOVE }));

    await waitFor(() => expect(screen.queryByText(folder.email)).not.toBeInTheDocument());
    expect(callsOf(calls, "remove_member")).toEqual([{ cmd: "remove_member", args: { memberId: folder.id } }]);
    expect(callsOf(calls, "refresh_server_link")).toHaveLength(0);
  });

  it("CT-12 바뀐 행이 나(isMe)이면 refresh_server_link를 부른다", async () => {
    const myFolder = member("6", "me@example.com", "editor", { isMe: true, target: { type: "folder", path: "결제" } });
    const me = member("5", "me-admin@example.com", "admin", { isMe: true });
    const { user, calls } = renderSection("admin", [owner, me, myFolder], { remove_member: () => [owner, me] });

    await screen.findByRole("heading", { name: HEADING });
    const row = screen
      .getAllByText("나")
      .map((el) => el.closest<HTMLElement>("tr, li, [role='row'], [role='listitem']"))
      .find((r) => r?.textContent?.includes("결제"));
    expect(row).toBeTruthy();
    await user.click(within(row!).getByRole("button", { name: REMOVE }));

    await waitFor(() => expect(callsOf(calls, "refresh_server_link")).toHaveLength(1));
  });

  it("CT-12 초대는 이메일·역할로 invite_member를 부르고 반환 목록으로 바꾼다", async () => {
    const invited = member("7", "new@example.com", "viewer", { pending: true });
    const { user, calls } = renderSection("owner", [owner], { invite_member: () => [owner, invited] });

    await screen.findByRole("heading", { name: HEADING });
    await user.type(screen.getByRole("textbox", { name: EMAIL_FIELD }), "new@example.com");
    const form = screen.getByRole("button", { name: INVITE }).closest("form") as HTMLElement;
    expect(await optionsOf(user, within(form).getByRole("combobox"))).toEqual([LABEL.admin, LABEL.editor, LABEL.viewer]);
    await user.click(screen.getByRole("option", { name: LABEL.viewer }));
    await user.click(screen.getByRole("button", { name: INVITE }));

    await waitFor(() => expect(callsOf(calls, "invite_member")).toHaveLength(1));
    expect(callsOf(calls, "invite_member")[0].args).toEqual({ email: "new@example.com", role: "viewer" });
    expect(await screen.findByText(invited.email)).toBeInTheDocument();
  });

  it("CT-12 이메일이 잘못되면(INVALID_INPUT) 이메일 입력란이 aria-invalid이고 이유를 알린다", async () => {
    const { user } = renderSection("owner", [owner], {
      invite_member: () => {
        throw appError("INVALID_INPUT", "이메일 형식이 맞지 않습니다");
      },
    });

    await screen.findByRole("heading", { name: HEADING });
    const email = screen.getByRole("textbox", { name: EMAIL_FIELD });
    await user.type(email, "not-an-email");
    await user.click(screen.getByRole("button", { name: INVITE }));

    await waitFor(() => expect(email).toHaveAttribute("aria-invalid", "true"));
    expect(email).toHaveAccessibleDescription(expect.stringContaining("이메일 형식이 맞지 않습니다"));
  });
});

function mockCommandsForHidden(value: ServerLink | null) {
  const ipc = mockCommands({ ...serverHandlers(value), list_members: () => [owner] });
  renderWithClient(<MembersSection />);
  return ipc;
}
