import { act, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import createRequest from "../../../contract/http/link_create_request.json";
import linkCreated from "../../../contract/http/link_created.json";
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
    create_share_link: () => linkCreated,
    revoke_share_link: () => links.slice(1),
    list_share_keys: () => [],
  });
  const user = userEvent.setup();
  renderWithClient(<ShareView />);
  return { ...ipc, user };
}

describe("ShareView 공유 링크 절", () => {
  it("owner이면 사람 절 아래에 공유 링크 절과 목록(contract links.json)을 보인다", async () => {
    const { calls } = renderView("owner");

    const heading = await screen.findByRole("heading", { name: "공유 링크" });
    const people = screen.getByRole("heading", { name: "사람" });
    expect(people.compareDocumentPosition(heading) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(await screen.findByText("문서: 회원/로그인")).toBeInTheDocument();
    expect(callsOf(calls, "list_share_links")).toHaveLength(1);
    // Why: 사람 절과 같은 대상 쿼리를 쓴다. manifest는 1번만 읽는다.
    expect(callsOf(calls, "get_server_manifest")).toHaveLength(1);
  });

  it("admin이면 공유 링크 절을 그리지 않고 목록을 읽지 않는다", async () => {
    const { calls } = renderView("admin");

    await screen.findByRole("heading", { name: "사람" });
    await act(() => new Promise((resolve) => setTimeout(resolve, 100)));
    expect(screen.queryByRole("heading", { name: "공유 링크" })).not.toBeInTheDocument();
    expect(callsOf(calls, "list_share_links")).toHaveLength(0);
  });

  it("링크 만들기는 create_share_link에 계약 요청 본문(link_create_request.json)을 보내고 URL을 보인다", async () => {
    const { calls, user } = renderView("owner");
    await screen.findByText("문서: 회원/로그인");
    const target = screen.getByRole("combobox", { name: "링크 대상" });
    await waitFor(() => expect(target).toHaveTextContent("문서: 개요"));
    await user.click(target);
    await user.click(await screen.findByRole("option", { name: "폴더: 결제" }));
    await waitFor(() => expect(target).toHaveTextContent("폴더: 결제"));

    await user.click(screen.getByRole("button", { name: "링크 만들기" }));

    await waitFor(() => expect(callsOf(calls, "create_share_link")).toHaveLength(1));
    expect(callsOf(calls, "create_share_link")[0].args).toEqual(createRequest);
    expect(await screen.findByRole("textbox", { name: "링크 주소" })).toHaveValue(linkCreated.url);
  });

  it("취소는 revoke_share_link(linkId)를 부른다", async () => {
    const { calls, user } = renderView("owner");
    const row = (await screen.findByText("폴더: 결제", { selector: "th" })).closest("tr") as HTMLElement;

    await user.click(row.querySelector("button") as HTMLElement);

    await waitFor(() => expect(callsOf(calls, "revoke_share_link")).toEqual([{ cmd: "revoke_share_link", args: { linkId: "1" } }]));
  });
});
