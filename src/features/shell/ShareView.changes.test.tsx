import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import manifest from "../../../contract/http/manifest.json";
import type { Member, Role, ServerLink } from "@/lib/ipc";
import { appError, callsOf, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { ShareView } from "./ShareView";

const HEADING = "사람";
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
    get_server_manifest: () => manifest,
    invite_member: () => members,
    remove_member: () => members,
    list_share_links: () => [],
    list_share_keys: () => [],
    ...overrides,
  });
  const user = userEvent.setup();
  renderWithClient(<ShareView />);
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

function alertOf(): HTMLElement {
  const section = screen.getByRole("region", { name: HEADING });
  return within(section).getByRole("alert");
}

describe("ShareView 사람 변경", () => {
  it("목록을 읽는 중이면 role=status로 알린다", async () => {
    renderSection([owner], { list_members: () => new Promise(() => {}) });

    // Why: owner 화면에는 공유 링크 절의 status도 있다. 사람 절의 status를 본다.
    await waitFor(() => expect(statusOf()).toHaveTextContent("사람 목록을 읽는 중입니다"));
  });

  it("변경이 성공한 뒤 내 권한 확인(refresh_server_link)이 실패해도 변경 실패로 알리지 않는다", async () => {
    const mine = member("6", "me@example.com", "editor", { isMe: true, target: { type: "folder", path: "결제" } });
    const { user, calls } = renderSection([owner, mine], {
      remove_member: () => [owner],
      refresh_server_link: () => {
        throw appError("SERVER_UNREACHABLE", "서버에 연결할 수 없습니다");
      },
    });
    await screen.findByText(mine.email);

    await user.click(within(rowOf("폴더: 결제")).getByRole("button", { name: "제거" }));

    await waitFor(() => expect(callsOf(calls, "refresh_server_link")).toHaveLength(1));
    await waitFor(() => expect(statusOf()).toHaveTextContent("me@example.com을(를) 제거했습니다"));
    // Why: 오류 영역은 항상 그려 둔다. 오류로 알리지 않았다는 것은 영역이 비어 있다는 뜻이다.
    expect(alertOf()).toBeEmptyDOMElement();
  });

  it("역할 변경이 진행 중이면 제거·초대를 보내지 않고 진행·완료를 status로 알린다", async () => {
    const change = deferred<Member[]>();
    const { user, calls } = renderSection([owner, editor, folderA], { invite_member: () => change.promise });
    await screen.findByText(editor.email);

    await user.click(within(rowOf(editor.email)).getByRole("combobox"));
    await user.click(await screen.findByRole("option", { name: "열람자" }));
    await waitFor(() => expect(statusOf()).toHaveTextContent("역할을 바꾸는 중입니다"));

    const remove = within(rowOf(folderA.email)).getByRole("button", { name: "제거" });
    expect(remove).toHaveAttribute("aria-disabled", "true");
    await user.click(remove);
    await user.type(screen.getByRole("textbox", { name: "이메일" }), "new@example.com");
    await user.click(screen.getByRole("button", { name: "초대" }));
    expect(callsOf(calls, "remove_member")).toHaveLength(0);
    expect(callsOf(calls, "invite_member")).toHaveLength(1);

    await act(async () => {
      change.resolve([owner, { ...editor, role: "viewer" }, folderA]);
    });
    await waitFor(() => expect(statusOf()).toHaveTextContent("editor@example.com의 역할을 열람자(으)로 바꿨습니다"));
  });

  it("제거하면 다음 행의 제거 버튼에 포커스하고, 다음 행이 없으면 이메일 칸에 포커스한다", async () => {
    let rows = [owner, folderA, folderB];
    const { user } = renderSection(rows, {
      remove_member: ({ memberId }) => {
        rows = rows.filter((m) => m.id !== memberId);
        return rows;
      },
    });
    await screen.findByText(folderA.email);

    await user.click(within(rowOf(folderA.email)).getByRole("button", { name: "제거" }));
    await waitFor(() => expect(within(rowOf(folderB.email)).getByRole("button", { name: "제거" })).toHaveFocus());
    expect(statusOf()).toHaveTextContent("a@example.com을(를) 제거했습니다");

    await user.click(within(rowOf(folderB.email)).getByRole("button", { name: "제거" }));
    // Why: 남은 행에 제거 버튼이 없으면 다음 작업(초대)을 시작하는 이메일 칸으로 옮긴다.
    await waitFor(() => expect(screen.getByRole("textbox", { name: "이메일" })).toHaveFocus());
  });

  it("제거 버튼은 행의 사람을 설명으로 갖는다", async () => {
    renderSection([owner, folderA]);
    await screen.findByText(folderA.email);

    expect(within(rowOf(folderA.email)).getByRole("button", { name: "제거" })).toHaveAccessibleDescription(folderA.email);
  });

  it("다시 시도가 성공하면 절 제목에 포커스한다", async () => {
    let fail = true;
    const { user } = renderSection([owner], {
      list_members: () => {
        if (fail) throw appError("SERVER_UNREACHABLE", "서버에 연결할 수 없습니다");
        return [owner, editor];
      },
    });
    await waitFor(() => expect(alertOf()).toHaveTextContent("사람 목록을 읽지 못했습니다"));
    fail = false;

    await user.click(screen.getByRole("button", { name: "다시 시도" }));

    await waitFor(() => expect(screen.getByRole("heading", { name: HEADING })).toHaveFocus());
    expect(screen.getByText(editor.email)).toBeInTheDocument();
  });
});
