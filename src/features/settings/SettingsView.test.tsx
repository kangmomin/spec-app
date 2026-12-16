import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import type { Author, ProjectInfo, ServerLink } from "@/lib/ipc";
import { accountHandlers, callsOf, mockCommands, serverHandlers } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { SettingsView } from "./SettingsView";

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };

describe("SettingsView", () => {
  it("EC-21 작성자 정보가 없을 때 설정에서 이름과 이메일을 입력해 저장하면 set_author를 호출한다", async () => {
    let savedAuthor: Author | null = null;
    const { calls } = mockCommands({
      ...accountHandlers(),
      ...serverHandlers(),
      get_project: () => project,
      get_author: () => savedAuthor,
      set_author: ({ name, email }) => {
        savedAuthor = { name: name as string, email: email as string };
        return null;
      },
    });
    const user = userEvent.setup();
    renderWithClient(<SettingsView />);

    const name = await screen.findByRole("textbox", { name: "작성자 이름" });
    expect(name).toHaveValue("");
    await user.type(name, "김기획");
    await user.type(screen.getByRole("textbox", { name: "작성자 이메일" }), "planner@example.com");
    await user.click(screen.getByRole("button", { name: "저장" }));

    await waitFor(() => expect(callsOf(calls, "set_author")).toHaveLength(1));
    expect(callsOf(calls, "set_author")[0].args).toEqual({ name: "김기획", email: "planner@example.com" });
  });

  it("CT-04 서버 프로젝트의 admin 이상이어도 설정에는 사람 절이 없다(공유·권한 화면으로 옮김)", async () => {
    const link: ServerLink = {
      serverUrl: "https://spec.example.com",
      projectId: "Ab3dEf6hIj9kLm2nOp5qRs",
      role: "admin",
      grants: [],
      state: "fresh",
    };
    const { calls } = mockCommands({
      ...accountHandlers(),
      ...serverHandlers(link),
      get_project: () => project,
      get_author: () => null,
      list_members: () => [],
    });
    renderWithClient(<SettingsView />);

    expect(await screen.findByRole("heading", { name: "작성자" })).toBeInTheDocument();
    await waitFor(() => expect(callsOf(calls, "get_author")).toHaveLength(1));
    expect(screen.queryByRole("heading", { name: "서버 프로젝트 멤버" })).not.toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "사람" })).not.toBeInTheDocument();
    expect(callsOf(calls, "list_members")).toHaveLength(0);
  });
});
