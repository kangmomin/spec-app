import { afterEach, describe, expect, it, vi } from "vitest";
import unauthenticated from "../contract/http/error_unauthenticated.json";
import meOk from "../contract/http/me_ok.json";
import projectsList from "../contract/http/projects_list.json";
import { getMe, listProjects, logout } from "./api";
import { emptyResponse, jsonResponse, mockFetch, requestsTo } from "./test/fetchMock";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("web api", () => {
  it("CT-04 getMe는 /api/me 200 본문(contract me_ok.json)을 그대로 돌려준다", async () => {
    const fetchMock = mockFetch({ "GET /api/me": () => jsonResponse(200, meOk) });

    await expect(getMe()).resolves.toEqual(meOk);
    expect(requestsTo(fetchMock, "GET /api/me")).toBe(1);
  });

  it("CT-04 getMe는 401이면 로그아웃 상태(null)를 돌려준다", async () => {
    mockFetch({ "GET /api/me": () => jsonResponse(401, unauthenticated) });

    await expect(getMe()).resolves.toBeNull();
  });

  it("getMe는 그 밖의 응답 실패와 연결 실패를 거부한다", async () => {
    const failing = mockFetch({ "GET /api/me": () => emptyResponse(500) });
    await expect(getMe()).rejects.toBeDefined();
    expect(requestsTo(failing, "GET /api/me")).toBe(1);

    const offline = mockFetch({
      "GET /api/me": () => {
        throw new TypeError("Failed to fetch");
      },
    });
    await expect(getMe()).rejects.toBeDefined();
    expect(requestsTo(offline, "GET /api/me")).toBe(1);
  });

  it("logout은 POST /auth/logout을 보내고 204면 끝난다", async () => {
    const fetchMock = mockFetch({ "POST /auth/logout": () => emptyResponse(204) });

    await expect(logout()).resolves.toBeUndefined();
    expect(requestsTo(fetchMock, "POST /auth/logout")).toBe(1);
  });

  it("logout은 서버가 거부하면 거부한다", async () => {
    const fetchMock = mockFetch({
      "POST /auth/logout": () => jsonResponse(403, { code: "FORBIDDEN", message: "허용하지 않는 요청입니다" }),
    });

    await expect(logout()).rejects.toBeDefined();
    expect(requestsTo(fetchMock, "POST /auth/logout")).toBe(1);
  });

  it("CT-13 listProjects는 GET /api/projects 200 본문(contract projects_list.json)을 그대로 돌려준다", async () => {
    const fetchMock = mockFetch({ "GET /api/projects": () => jsonResponse(200, projectsList) });

    await expect(listProjects()).resolves.toEqual(projectsList);
    expect(requestsTo(fetchMock, "GET /api/projects")).toBe(1);
  });

  it("CT-13 listProjects는 401이면 로그아웃 상태(null)를 돌려준다", async () => {
    mockFetch({ "GET /api/projects": () => jsonResponse(401, unauthenticated) });

    await expect(listProjects()).resolves.toBeNull();
  });

  it("CT-13 listProjects는 그 밖의 응답 실패와 연결 실패를 거부한다", async () => {
    mockFetch({ "GET /api/projects": () => emptyResponse(500) });
    await expect(listProjects()).rejects.toBeDefined();

    mockFetch({
      "GET /api/projects": () => {
        throw new TypeError("Failed to fetch");
      },
    });
    await expect(listProjects()).rejects.toBeDefined();
  });
});
