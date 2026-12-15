import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import type { Member, Role, ServerLink } from "@/lib/ipc";
import { appError, callsOf, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { MembersSection } from "./MembersSection";

// CT-12 멤버 변경의 진행·결과 알림, 동시 변경 막기, 포커스 이동.

const HEADING = "서버 프로젝트 멤버";
const project = { type: "project" as const, path: "" };

function member(id: string, email: string, role: Role, patch: Partial<Member> = {}): Member {
  return { id, email, name: null, role, target: project, pending: false, isMe: false, ...patch };
}

const owner = member("1", "owner@example.com", "owner", { isMe: true });
const editor = member("3", "editor@example.com", "editor");
const folderA = member("4", "a@example.com", "editor", { target: { type: "folder", path: "결제" } });
const folderB = member("5", "b@example.com", "viewer", { target: { type: "folder", path: "수강" } });

function link(role: Role | null): ServerLink {
  return { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role, grants: [], state: "fresh" };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

function renderSection(members: Member[], overrides: Record<string, IpcHandler> = {}) {
  const ipc = mockCommands({
    ...serverHandlers(link("owner")),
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
  const row = screen.getByText(text).closest<HTMLElement>("tr");
  if (!row) throw new Error(`멤버 행을 찾지 못했습니다: ${text}`);
  return row;
}

function statusOf(): HTMLElement {
  const section = screen.getByRole("region", { name: HEADING });
  return within(section).getByRole("status");
}

describe("MembersSection 변경 (CT-12)", () => {
  it("CT-12 목록을 읽는 중이면 role=status로 알린다", async () => {
    renderSection([owner], { list_members: () => new Promise(() => {}) });

    expect(await screen.findByRole("status")).toHaveTextContent("서버 프로젝트 멤버를 읽는 중입니다");
  });

  it("CT-12 변경이 성공한 뒤 내 권한 확인(refresh_server_link)이 실패해도 변경 실패로 알리지 않는다", async () => {
    const mine = member("6", "me@example.com", "editor", { isMe: true, target: { type: "folder", path: "결제" } });
    const { user, calls } = renderSection([owner, mine], {
      remove_member: () => [owner],
      refresh_server_link: () => {
        throw appError("SERVER_UNREACHABLE", "서버에 연결할 수 없습니다");
      },
    });
    await screen.findByRole("heading", { name: HEADING });

    await user.click(within(rowOf("결제")).getByRole("button", { name: "제거" }));

    await waitFor(() => expect(callsOf(calls, "refresh_server_link")).toHaveLength(1));
    await waitFor(() => expect(statusOf()).toHaveTextContent("me@example.com을(를) 제거했습니다"));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("CT-12 역할 변경이 진행 중이면 제거·초대를 보내지 않고 진행·완료를 status로 알린다", async () => {
    const change = deferred<Member[]>();
    const { user, calls } = renderSection([owner, editor, folderA], { set_member_role: () => change.promise });
    await screen.findByRole("heading", { name: HEADING });

    await user.click(within(rowOf(editor.email)).getByRole("combobox"));
    await user.click(await screen.findByRole("option", { name: "열람자" }));
    await waitFor(() => expect(statusOf()).toHaveTextContent("역할을 바꾸는 중입니다"));

    const remove = within(rowOf(folderA.email)).getByRole("button", { name: "제거" });
    expect(remove).toHaveAttribute("aria-disabled", "true");
    await user.click(remove);
    await user.type(screen.getByRole("textbox", { name: "이메일" }), "new@example.com");
    await user.click(screen.getByRole("button", { name: "초대" }));
    expect(callsOf(calls, "remove_member")).toHaveLength(0);
    expect(callsOf(calls, "invite_member")).toHaveLength(0);

    await act(async () => {
      change.resolve([owner, { ...editor, role: "viewer" }, folderA]);
    });
    await waitFor(() => expect(statusOf()).toHaveTextContent("editor@example.com의 역할을 열람자(으)로 바꿨습니다"));
  });

  it("CT-12 제거하면 다음 행의 제거 버튼에 포커스하고, 다음 행이 없으면 절 제목에 포커스한다", async () => {
    let rows = [owner, folderA, folderB];
    const { user } = renderSection(rows, {
      remove_member: ({ memberId }) => {
        rows = rows.filter((m) => m.id !== memberId);
        return rows;
      },
    });
    await screen.findByRole("heading", { name: HEADING });

    await user.click(within(rowOf(folderA.email)).getByRole("button", { name: "제거" }));
    await waitFor(() => expect(within(rowOf(folderB.email)).getByRole("button", { name: "제거" })).toHaveFocus());
    expect(statusOf()).toHaveTextContent("a@example.com을(를) 제거했습니다");

    await user.click(within(rowOf(folderB.email)).getByRole("button", { name: "제거" }));
    await waitFor(() => expect(screen.getByRole("heading", { name: HEADING })).toHaveFocus());
  });

  it("CT-12 제거 버튼은 행의 사람을 설명으로 갖는다", async () => {
    renderSection([owner, folderA]);
    await screen.findByRole("heading", { name: HEADING });

    expect(within(rowOf(folderA.email)).getByRole("button", { name: "제거" })).toHaveAccessibleDescription(folderA.email);
  });

  it("CT-12 다시 시도가 성공하면 절 제목에 포커스한다", async () => {
    let fail = true;
    const { user } = renderSection([owner], {
      list_members: () => {
        if (fail) throw appError("SERVER_UNREACHABLE", "서버에 연결할 수 없습니다");
        return [owner, editor];
      },
    });
    await screen.findByRole("alert");
    fail = false;

    await user.click(screen.getByRole("button", { name: "다시 시도" }));

    await waitFor(() => expect(screen.getByRole("heading", { name: HEADING })).toHaveFocus());
    expect(screen.getByText(editor.email)).toBeInTheDocument();
  });
});
