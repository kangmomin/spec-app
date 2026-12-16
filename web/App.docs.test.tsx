import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as Y from "yjs";
import meOk from "../contract/http/me_ok.json";
import projectsList from "../contract/http/projects_list.json";
import tree from "../contract/http/tree.json";
import { renderWithClient } from "@/test/render";
import { App } from "./App";
import { docParam, docsProjectId, loginSearch, pathOf, safeNext, titleOf } from "./routes";
import { FakeWebSocket, frameOf } from "./test/fakeWebSocket";
import { jsonResponse, mockFetch } from "./test/fetchMock";

const PROJECT = projectsList[0].id;
const DOCS = `/p/${PROJECT}` as const;

beforeEach(() => {
  FakeWebSocket.reset();
  vi.stubGlobal("WebSocket", FakeWebSocket);
});

afterEach(() => {
  vi.unstubAllGlobals();
  window.history.replaceState(null, "", "/");
  document.title = "";
});

function routes() {
  return mockFetch({
    "GET /api/me": () => jsonResponse(200, meOk),
    "GET /api/projects": () => jsonResponse(200, projectsList),
    [`GET /api/projects/${PROJECT}/tree`]: () => jsonResponse(200, tree),
  });
}

function renderAt(url: string) {
  window.history.replaceState(null, "", url);
  const user = userEvent.setup();
  renderWithClient(<App />);
  return { user };
}

describe("웹 문서 주소", () => {
  it("/p/{22자}는 문서 화면이고 /share와 구분한다", () => {
    expect(pathOf(DOCS)).toBe(DOCS);
    expect(docsProjectId(DOCS)).toBe(PROJECT);
    expect(docsProjectId(`${DOCS}/share`)).toBeNull();
    expect(pathOf("/p/short")).toBe("/projects");
    expect(titleOf(DOCS)).toContain("문서");
  });

  it("?doc은 docId 형식만 받는다", () => {
    expect(docParam("?doc=PAY-001")).toBe("PAY-001");
    expect(docParam("?doc=../x")).toBeNull();
    expect(docParam("")).toBeNull();
  });

  it("로그인 뒤 돌아갈 주소는 서버와 같은 규칙만 받는다", () => {
    expect(safeNext("/projects")).toBe("/projects");
    expect(safeNext(`${DOCS}?doc=PAY-001`)).toBe(`${DOCS}?doc=PAY-001`);
    expect(safeNext(`${DOCS}/share`)).toBe(`${DOCS}/share`);
    for (const bad of ["//evil.example", "https://evil.example", "/s/abc", "/auth/google/start", `${DOCS}?doc=../x`, "/p/x"]) {
      expect(safeNext(bad)).toBeNull();
    }
    expect(loginSearch(`${DOCS}?doc=PAY-001`)).toBe(`?next=${encodeURIComponent(`${DOCS}?doc=PAY-001`)}`);
    expect(loginSearch("//evil")).toBe("");
  });
});

describe("App 문서 화면", () => {
  it("/p/{id}를 열면 문서 화면을 나눠 받아 보이고, 폭 제한을 풀고, ?doc을 지우지 않는다", async () => {
    routes();
    renderAt(`${DOCS}?doc=PAY-001`);

    expect(await screen.findByRole("navigation", { name: "문서" })).toBeInTheDocument();
    expect(window.location.search).toBe("?doc=PAY-001");
    expect(screen.getByRole("main").className).not.toMatch(/max-w-/);
  });

  it("프로젝트 목록의 열기 링크로 문서 화면에 가고, 뒤로 가기로 목록에 돌아온다", async () => {
    routes();
    const { user } = renderAt("/projects");

    const open = await screen.findAllByRole("link", { name: "열기" });
    expect(open.map((a) => a.getAttribute("href"))).toEqual(projectsList.map((p) => `/p/${p.id}`));
    expect(open[0]).toHaveAccessibleDescription(projectsList[0].name);
    await user.click(open[0]);

    expect(await screen.findByRole("navigation", { name: "문서" })).toBeInTheDocument();
    expect(window.location.pathname).toBe(DOCS);
    act(() => window.history.back());
    expect(await screen.findByRole("heading", { level: 1, name: "프로젝트" })).toBeInTheDocument();
  });

  it("보내지 않은 변경이 있으면 뒤로 가기로 다른 화면에 가기 전에 묻는다", async () => {
    routes();
    const { user } = renderAt(`${DOCS}?doc=PAY-001`);
    const socket = await waitFor(() => FakeWebSocket.latest());
    act(() => socket.open());
    const join = await waitFor(() => {
      const found = socket.frames().find((f) => f.kind === "join");
      if (!found) throw new Error("join 없음");
      return found;
    });
    const server = new Y.Doc();
    server.getMap("meta").set("version", "1.0");
    act(() =>
      socket.receive(
        frameOf("joined", "PAY-001", { gen: "g", editable: true, title: "결제 흐름" }, Y.encodeStateAsUpdate(server, join.sv), Y.encodeStateVector(server)),
      ),
    );
    const version = await screen.findByRole("textbox", { name: "적용 버전" });
    await user.type(version, "1");

    act(() => {
      window.history.pushState(null, "", "/projects");
      window.dispatchEvent(new PopStateEvent("popstate"));
    });
    const dialog = await screen.findByRole("alertdialog");
    expect(window.location.pathname).toBe(DOCS);
    expect(window.location.search).toBe("?doc=PAY-001");

    await user.click(within(dialog).getByRole("button", { name: "이동" }));
    expect(await screen.findByRole("heading", { level: 1, name: "프로젝트" })).toBeInTheDocument();
    expect(window.location.pathname).toBe("/projects");
  });
});
