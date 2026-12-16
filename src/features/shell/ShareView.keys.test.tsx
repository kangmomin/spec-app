import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import createRequest from "../../../contract/http/key_create_request.json";
import keyCreated from "../../../contract/http/key_created.json";
import keys from "../../../contract/http/keys.json";
import links from "../../../contract/http/links.json";
import manifest from "../../../contract/http/manifest.json";
import type { Member, Role, ServerLink } from "@/lib/ipc";
import { callsOf, mockCommands, serverHandlers } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { ShareView } from "./ShareView";

const owner: Member = {
  id: "1",
  email: "owner@example.com",
  name: null,
  role: "owner",
  target: { type: "project", path: "" },
  pending: false,
  isMe: true,
};

function link(role: Role | null): ServerLink {
  return { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role, grants: [], state: "fresh" };
}

function renderView(role: Role) {
  const ipc = mockCommands({
    ...serverHandlers(link(role)),
    list_members: () => [owner],
    get_server_manifest: () => manifest,
    list_share_links: () => links,
    list_share_keys: () => keys,
    create_share_key: () => keyCreated,
    revoke_share_key: () => keys.slice(1),
  });
  const user = userEvent.setup();
  renderWithClient(<ShareView />);
  return { ...ipc, user };
}

describe("ShareView access key 절", () => {
  it("owner이면 공유 링크 절 아래에 access key 절과 목록(contract keys.json)을 보인다", async () => {
    const { calls } = renderView("owner");

    const heading = await screen.findByRole("heading", { name: "access key (AI 도구)" });
    const links = screen.getByRole("heading", { name: "공유 링크" });
    expect(links.compareDocumentPosition(heading) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(await screen.findByText("검토용")).toBeInTheDocument();
    expect(callsOf(calls, "list_share_keys")).toHaveLength(1);
  });

  it("admin이면 access key 절을 그리지 않고 목록을 읽지 않는다", async () => {
    const { calls } = renderView("admin");

    await screen.findByRole("heading", { name: "사람" });
    await act(() => new Promise((resolve) => setTimeout(resolve, 100)));
    expect(screen.queryByRole("heading", { name: "access key (AI 도구)" })).not.toBeInTheDocument();
    expect(callsOf(calls, "list_share_keys")).toHaveLength(0);
  });

  it("만들기는 create_share_key에 계약 요청 본문(key_create_request.json)을 보내고 key를 보인다", async () => {
    const { calls, user } = renderView("owner");
    await screen.findByText("검토용");

    await user.click(screen.getByRole("button", { name: "key 만들기" }));
    const form = await screen.findByRole("dialog", { name: "access key 만들기" });
    await user.type(within(form).getByRole("textbox", { name: "이름" }), createRequest.name);
    await user.click(within(form).getByRole("radio", { name: "전체" }));
    await user.click(within(form).getByRole("radio", { name: "30일" }));
    await user.click(within(form).getByRole("button", { name: "만들기" }));

    const shown = await screen.findByRole("dialog", { name: "access key를 만들었습니다" });
    expect(callsOf(calls, "create_share_key").map((c) => c.args)).toEqual([createRequest]);
    expect(within(shown).getByRole("textbox", { name: "key" })).toHaveValue(keyCreated.secret);
    expect(within(shown).getByRole("textbox", { name: "주소" })).toHaveValue(keyCreated.mcpUrl);
  });

  it("삭제는 revoke_share_key(keyId)를 부른다", async () => {
    const { calls, user } = renderView("owner");
    const row = (await screen.findByText("검토용", { selector: "th" })).closest("tr") as HTMLElement;

    await user.click(within(row).getByRole("button", { name: "삭제" }));
    const confirm = await screen.findByRole("alertdialog", { name: "access key를 삭제하시겠습니까?" });
    await user.click(within(confirm).getByRole("button", { name: "삭제" }));

    await waitFor(() => expect(callsOf(calls, "revoke_share_key")).toEqual([{ cmd: "revoke_share_key", args: { keyId: "1" } }]));
  });
});
