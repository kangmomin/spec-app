import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import unauthenticated from "../contract/http/error_unauthenticated.json";
import meOk from "../contract/http/me_ok.json";
import projectsList from "../contract/http/projects_list.json";
import { ProjectsPage } from "./ProjectsPage";
import { emptyResponse, jsonResponse, mockFetch, requestsTo } from "./test/fetchMock";

const CHECKING = "계정을 확인하는 중입니다";
const EMPTY = "프로젝트를 올리거나 초대를 기다리십시오";
const LOAD_FAILED = "계정 정보를 불러오지 못했습니다";
const LOGOUT_FAILED = "로그아웃하지 못했습니다";

afterEach(() => {
  vi.unstubAllGlobals();
});

function renderPage() {
  const navigate = vi.fn();
  const user = userEvent.setup();
  render(<ProjectsPage navigate={navigate} />);
  return { navigate, user };
}

describe("ProjectsPage", () => {
  it("CT-09 계정을 확인하는 동안 role=status로 확인 중 문구를 표시한다", async () => {
    mockFetch({ "GET /api/me": () => new Promise<Response>(() => {}) });

    renderPage();

    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent(CHECKING));
  });

  it("CT-09 /api/me가 200이면 이메일과 빈 상태 문구를 표시한다", async () => {
    mockFetch({
      "GET /api/me": () => jsonResponse(200, meOk),
      "GET /api/projects": () => jsonResponse(200, []),
    });

    const { navigate } = renderPage();

    expect(await screen.findByText(meOk.email)).toBeInTheDocument();
    expect(screen.getByText(EMPTY)).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 1, name: "프로젝트" })).toBeInTheDocument();
    expect(navigate).not.toHaveBeenCalled();
  });

  it("CT-09 /api/me가 401이면 /login으로 보낸다", async () => {
    mockFetch({ "GET /api/me": () => jsonResponse(401, unauthenticated) });

    const { navigate } = renderPage();

    await waitFor(() => expect(navigate).toHaveBeenCalledWith("/login"));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("CT-09 /api/me가 실패하면 alert와 다시 시도 버튼을 표시하고 다시 시도하면 다시 읽는다", async () => {
    let fail = true;
    const fetchMock = mockFetch({
      "GET /api/me": () => (fail ? emptyResponse(500) : jsonResponse(200, meOk)),
      "GET /api/projects": () => jsonResponse(200, []),
    });
    const { user, navigate } = renderPage();

    expect(await screen.findByRole("alert")).toHaveTextContent(LOAD_FAILED);
    fail = false;
    await user.click(screen.getByRole("button", { name: "다시 시도" }));

    expect(await screen.findByText(meOk.email)).toBeInTheDocument();
    expect(requestsTo(fetchMock, "GET /api/me")).toBe(2);
    expect(navigate).not.toHaveBeenCalled();
  });

  it("로그아웃하면 POST /auth/logout을 보내고 /login으로 보낸다", async () => {
    const fetchMock = mockFetch({
      "GET /api/me": () => jsonResponse(200, meOk),
      "GET /api/projects": () => jsonResponse(200, []),
      "POST /auth/logout": () => emptyResponse(204),
    });
    const { user, navigate } = renderPage();

    await user.click(await screen.findByRole("button", { name: "로그아웃" }));

    await waitFor(() => expect(navigate).toHaveBeenCalledWith("/login"));
    expect(requestsTo(fetchMock, "POST /auth/logout")).toBe(1);
  });

  it("CT-09 로그아웃이 실패하면 alert를 표시하고 화면에 남는다", async () => {
    mockFetch({
      "GET /api/me": () => jsonResponse(200, meOk),
      "GET /api/projects": () => jsonResponse(200, []),
      "POST /auth/logout": () => emptyResponse(500),
    });
    const { user, navigate } = renderPage();

    await user.click(await screen.findByRole("button", { name: "로그아웃" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(LOGOUT_FAILED);
    expect(screen.getByText(meOk.email)).toBeInTheDocument();
    expect(navigate).not.toHaveBeenCalled();
  });

  it("CT-13 프로젝트 목록의 이름과 역할을 표시하고 role이 null이면 '일부 문서'로 표시한다", async () => {
    const fetchMock = mockFetch({
      "GET /api/me": () => jsonResponse(200, meOk),
      "GET /api/projects": () => jsonResponse(200, projectsList),
    });

    renderPage();

    expect(await screen.findByText(projectsList[0].name)).toBeInTheDocument();
    expect(screen.getByText(projectsList[1].name)).toBeInTheDocument();
    // 역할 글자는 앱과 같게 소유자·관리자·편집자·열람자를 쓴다.
    expect(screen.getByText("소유자")).toBeInTheDocument();
    expect(screen.getByText("일부 문서")).toBeInTheDocument();
    expect(screen.queryByText(EMPTY)).not.toBeInTheDocument();
    expect(requestsTo(fetchMock, "GET /api/projects")).toBe(1);
  });

  it("CT-13 목록이 비면 빈 상태 문구를 표시한다", async () => {
    const fetchMock = mockFetch({
      "GET /api/me": () => jsonResponse(200, meOk),
      "GET /api/projects": () => jsonResponse(200, []),
    });

    renderPage();

    expect(await screen.findByText(EMPTY)).toBeInTheDocument();
    await waitFor(() => expect(requestsTo(fetchMock, "GET /api/projects")).toBe(1));
  });

  it("CT-13 목록을 읽지 못하면 alert와 다시 시도를 표시하고 다시 시도하면 다시 읽는다", async () => {
    let fail = true;
    const fetchMock = mockFetch({
      "GET /api/me": () => jsonResponse(200, meOk),
      "GET /api/projects": () => (fail ? emptyResponse(500) : jsonResponse(200, projectsList)),
    });
    const { user, navigate } = renderPage();

    expect(await screen.findByRole("alert")).toBeInTheDocument();
    fail = false;
    await user.click(screen.getByRole("button", { name: "다시 시도" }));

    expect(await screen.findByText(projectsList[0].name)).toBeInTheDocument();
    expect(requestsTo(fetchMock, "GET /api/projects")).toBe(2);
    expect(navigate).not.toHaveBeenCalled();
  });

  it("CT-13 /api/projects가 401이면 /login으로 보낸다", async () => {
    mockFetch({
      "GET /api/me": () => jsonResponse(200, meOk),
      "GET /api/projects": () => jsonResponse(401, unauthenticated),
    });

    const { navigate } = renderPage();

    await waitFor(() => expect(navigate).toHaveBeenCalledWith("/login"));
  });
});

describe("ProjectsPage 공유·권한 링크 (CT-05)", () => {
  function routes(list: unknown) {
    return {
      "GET /api/me": () => jsonResponse(200, meOk),
      "GET /api/projects": () => jsonResponse(200, list),
    };
  }

  it("CT-05 owner·admin 행에만 /p/{id}/share 링크가 있다", async () => {
    const list = [
      ...projectsList,
      { id: "Mn4bVc7xZa1sDf3gHj5kLq", name: "관리 문서", role: "admin", access: "full" },
      { id: "Po9iUy8tRe7wQa6sDf5gHj", name: "읽기 문서", role: "viewer", access: "full" },
    ];
    mockFetch(routes(list));

    renderPage();

    await screen.findByText(projectsList[0].name);
    const links = screen.getAllByRole("link", { name: "공유·권한" });
    expect(links.map((a) => a.getAttribute("href"))).toEqual([
      `/p/${projectsList[0].id}/share`,
      "/p/Mn4bVc7xZa1sDf3gHj5kLq/share",
    ]);
    expect(links[0]).toHaveAccessibleDescription(projectsList[0].name);
  });

  it("CT-05 일반 왼쪽 클릭은 화면 안에서 이동한다", async () => {
    mockFetch(routes(projectsList));
    const { navigate, user } = renderPage();

    await user.click(await screen.findByRole("link", { name: "공유·권한" }));

    expect(navigate).toHaveBeenCalledWith(`/p/${projectsList[0].id}/share`);
  });

  it.each([
    ["Ctrl", { ctrlKey: true }],
    ["Cmd", { metaKey: true }],
    ["Shift", { shiftKey: true }],
    ["가운데 버튼", { button: 1 }],
  ])("CT-05 %s 클릭은 브라우저 기본 동작에 맡긴다", async (_, init) => {
    mockFetch(routes(projectsList));
    const { navigate } = renderPage();
    const link = await screen.findByRole("link", { name: "공유·권한" });
    let prevented: boolean | null = null;
    // Why: React 처리기 뒤에 기본 동작이 막혔는지 기록하고, jsdom이 실제로 이동하지 않게 막는다.
    const record = (event: Event) => {
      prevented = event.defaultPrevented;
      event.preventDefault();
    };
    window.addEventListener("click", record);
    window.addEventListener("auxclick", record);
    try {
      fireEvent.click(link, init);
      if ("button" in init) fireEvent(link, new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 1 }));
    } finally {
      window.removeEventListener("click", record);
      window.removeEventListener("auxclick", record);
    }

    expect(prevented).toBe(false);
    expect(navigate).not.toHaveBeenCalled();
  });
});
