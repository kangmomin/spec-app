import { act, screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { ProjectInfo, Role, ServerLink, ServerLinkState } from "@/lib/ipc";
import { createQueryClient } from "@/lib/queryClient";
import { queryKeys } from "@/lib/queryKeys";
import { callsOf, mockCommands } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { useCanEdit, useRefreshServerLinkOnOpen } from "./useServerLink";

// 서버 링크 갱신은 기다리는 동안 프로젝트가 바뀌면 새 프로젝트의 링크를 덮지 않는다.

const PATH = "결제/환불.md";
const first: ProjectInfo = { path: "C:\\specs\\first", name: "첫 프로젝트", prefix: "FST", docsRoot: "docs" };
const second: ProjectInfo = { path: "C:\\specs\\second", name: "둘째 프로젝트", prefix: "SND", docsRoot: "docs" };

function link(role: Role | null, state: ServerLinkState = "fresh"): ServerLink {
  return { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role, grants: [], state };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

function Probe({ projectPath }: { projectPath: string }) {
  useRefreshServerLinkOnOpen(projectPath);
  return <p>{useCanEdit(PATH) ? "편집 가능" : "읽기 전용"}</p>;
}

function renderProbe(current: ServerLink) {
  const refresh = deferred<ServerLink>();
  const ipc = mockCommands({ get_server_link: () => current, refresh_server_link: () => refresh.promise });
  const queryClient = createQueryClient();
  queryClient.setQueryData(queryKeys.project, first);
  renderWithClient(<Probe projectPath={first.path} />, { queryClient });
  return { ...ipc, queryClient, refresh };
}

describe("useApplyServerLink", () => {
  it("refresh를 기다리는 동안 프로젝트가 바뀌면 늦게 온 결과를 넣지 않고 새 프로젝트의 편집 권한을 유지한다", async () => {
    const { calls, queryClient, refresh } = renderProbe(link("editor"));
    expect(await screen.findByText("편집 가능")).toBeInTheDocument();
    await waitFor(() => expect(callsOf(calls, "refresh_server_link")).toHaveLength(1));

    act(() => {
      queryClient.setQueryData(queryKeys.project, second);
      queryClient.setQueryData(queryKeys.serverLink, link("editor"));
    });
    await act(async () => {
      refresh.resolve(link("owner", "revoked"));
      await refresh.promise;
    });
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));

    expect(queryClient.getQueryData(queryKeys.serverLink)).toEqual(link("editor"));
    expect(screen.getByText("편집 가능")).toBeInTheDocument();
  });

  it("같은 프로젝트이면 refresh 결과를 넣는다", async () => {
    const { queryClient, refresh } = renderProbe(link("editor"));
    expect(await screen.findByText("편집 가능")).toBeInTheDocument();

    await act(async () => {
      refresh.resolve(link("owner", "revoked"));
      await refresh.promise;
    });

    expect(await screen.findByText("읽기 전용")).toBeInTheDocument();
    expect(queryClient.getQueryData(queryKeys.serverLink)).toEqual(link("owner", "revoked"));
  });
});
