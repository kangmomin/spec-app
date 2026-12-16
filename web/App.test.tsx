import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import unauthenticated from "../contract/http/error_unauthenticated.json";
import manifest from "../contract/http/manifest.json";
import meOk from "../contract/http/me_ok.json";
import members from "../contract/http/members.json";
import projectsList from "../contract/http/projects_list.json";
import { renderWithClient } from "@/test/render";
import { App } from "./App";
import { jsonResponse, mockFetch } from "./test/fetchMock";

afterEach(() => {
  vi.unstubAllGlobals();
  window.history.replaceState(null, "", "/");
  document.title = "";
});

function renderAt(path: string) {
  window.history.replaceState(null, "", path);
  render(<App />);
}

describe("web App 라우팅", () => {
  it("/login이면 로그인 화면을 보이고 제목을 바꾼다", async () => {
    const fetchMock = mockFetch({});

    renderAt("/login");

    expect(await screen.findByRole("heading", { level: 1, name: "로그인" })).toBeInTheDocument();
    await waitFor(() => expect(document.title).toContain("로그인"));
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("/projects이면 프로젝트 화면을 보이고 제목을 바꾼다", async () => {
    mockFetch({ "GET /api/me": () => jsonResponse(200, meOk), "GET /api/projects": () => jsonResponse(200, []) });

    renderAt("/projects");

    expect(await screen.findByRole("heading", { level: 1, name: "프로젝트" })).toBeInTheDocument();
    await waitFor(() => expect(document.title).toContain("프로젝트"));
  });

  it.each(["/", "/unknown/path"])("그 밖의 경로(%s)는 /projects로 바꾼다", async (path) => {
    mockFetch({ "GET /api/me": () => jsonResponse(200, meOk), "GET /api/projects": () => jsonResponse(200, []) });

    renderAt(path);

    expect(await screen.findByRole("heading", { level: 1, name: "프로젝트" })).toBeInTheDocument();
    expect(window.location.pathname).toBe("/projects");
  });

  it("CT-09 /projects에서 401이면 /login으로 바뀌고 제목을 바꾸고 제목 heading으로 포커스를 옮긴다", async () => {
    mockFetch({ "GET /api/me": () => jsonResponse(401, unauthenticated) });

    renderAt("/projects");

    const heading = await screen.findByRole("heading", { level: 1, name: "로그인" });
    expect(window.location.pathname).toBe("/login");
    await waitFor(() => expect(document.title).toContain("로그인"));
    await waitFor(() => expect(heading).toHaveFocus());
  });
});

describe("web App 공유·권한 라우팅 (CT-05)", () => {
  const ID = projectsList[0].id;
  const SHARE_PATH = `/p/${ID}/share`;

  function shareRoutes() {
    return {
      "GET /api/me": () => jsonResponse(200, meOk),
      "GET /api/projects": () => jsonResponse(200, projectsList),
      [`GET /api/projects/${ID}/members`]: () => jsonResponse(200, members),
      [`GET /api/projects/${ID}/manifest`]: () => jsonResponse(200, manifest),
    };
  }

  function renderShareAt(path: string) {
    window.history.replaceState(null, "", path);
    renderWithClient(<App />);
  }

  it("CT-05 /p/{22자 id}/share이면 공유·권한 화면을 보이고 제목을 바꾼다", async () => {
    mockFetch(shareRoutes());

    renderShareAt(SHARE_PATH);

    expect(await screen.findByRole("heading", { level: 1, name: "공유·권한" })).toBeInTheDocument();
    expect(await screen.findByText("invited@example.com")).toBeInTheDocument();
    expect(window.location.pathname).toBe(SHARE_PATH);
    await waitFor(() => expect(document.title).toBe("공유·권한 — spec-app"));
  });

  it.each(["/p/short/share", `/p/${ID}x/share`, `/p/${ID.slice(0, 21)}!/share`, `/p/${ID}/share/extra`])(
    "CT-05 잘못된 id 경로(%s)는 /projects로 바꾼다",
    async (path) => {
      mockFetch(shareRoutes());

      renderShareAt(path);

      expect(await screen.findByRole("heading", { level: 1, name: "프로젝트" })).toBeInTheDocument();
      expect(window.location.pathname).toBe("/projects");
    },
  );

  it("CT-05 목록의 공유·권한 링크는 주소를 push하고 뒤로 가기로 목록에 돌아온다", async () => {
    mockFetch(shareRoutes());
    const user = userEvent.setup();
    renderShareAt("/projects");
    const before = window.history.length;

    await user.click(await screen.findByRole("link", { name: "공유·권한" }));

    const heading = await screen.findByRole("heading", { level: 1, name: "공유·권한" });
    expect(window.location.pathname).toBe(SHARE_PATH);
    expect(window.history.length).toBe(before + 1);
    await waitFor(() => expect(heading).toHaveFocus());

    act(() => window.history.back());

    expect(await screen.findByRole("heading", { level: 1, name: "프로젝트" })).toBeInTheDocument();
    expect(window.location.pathname).toBe("/projects");
    await waitFor(() => expect(document.title).toContain("프로젝트"));
  });

  it("CT-05 공유·권한 화면에서 401이면 /login으로 바꿔치기한다(push 아님)", async () => {
    mockFetch({ "GET /api/projects": () => jsonResponse(401, unauthenticated) });
    renderShareAt(SHARE_PATH);
    const before = window.history.length;

    expect(await screen.findByRole("heading", { level: 1, name: "로그인" })).toBeInTheDocument();
    expect(window.location.pathname).toBe("/login");
    expect(window.history.length).toBe(before);
  });
});
