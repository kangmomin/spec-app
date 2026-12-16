import { afterEach, describe, expect, it, vi } from "vitest";
import badRequest from "../contract/http/error_bad_request.json";
import unauthenticated from "../contract/http/error_unauthenticated.json";
import manifest from "../contract/http/manifest.json";
import members from "../contract/http/members.json";
import inviteFolder from "../contract/http/members_invite_folder.json";
import projectsList from "../contract/http/projects_list.json";
import { ShareError } from "@/features/share/types";
import { getManifest, inviteMember, listMembers, removeMember } from "./api";
import { emptyResponse, jsonResponse, mockFetch, requestsTo } from "./test/fetchMock";
import { webShareApi } from "./webShareApi";

const ID = projectsList[0].id;
const BASE = `/api/projects/${ID}`;

afterEach(() => {
  vi.unstubAllGlobals();
});

async function rejection(promise: Promise<unknown>): Promise<ShareError> {
  try {
    await promise;
  } catch (e) {
    expect(e).toBeInstanceOf(ShareError);
    return e as ShareError;
  }
  throw new Error("거부되지 않았습니다");
}

describe("web 공유·권한 api (CT-05)", () => {
  it("CT-05 listMembers·getManifest는 응답(contract members.json·manifest.json)을 그대로 돌려준다", async () => {
    const fetchMock = mockFetch({
      [`GET ${BASE}/members`]: () => jsonResponse(200, members),
      [`GET ${BASE}/manifest`]: () => jsonResponse(200, manifest),
    });

    await expect(listMembers(ID)).resolves.toEqual(members);
    await expect(getManifest(ID)).resolves.toEqual(manifest);
    expect(requestsTo(fetchMock, `GET ${BASE}/members`)).toBe(1);
    expect(requestsTo(fetchMock, `GET ${BASE}/manifest`)).toBe(1);
  });

  it("CT-05 inviteMember는 폴더 대상 본문(contract members_invite_folder.json)을 JSON으로 POST한다", async () => {
    const fetchMock = mockFetch({ [`POST ${BASE}/members`]: () => jsonResponse(201, members) });

    await expect(
      inviteMember(ID, inviteFolder.email, inviteFolder.role as "editor", inviteFolder.target as { type: "folder"; path: string }),
    ).resolves.toEqual(members);

    const [, init] = fetchMock.mock.calls[0];
    expect(JSON.parse(String(init?.body))).toEqual(inviteFolder);
    expect(new Headers(init?.headers).get("Content-Type")).toBe("application/json");
    expect(init?.credentials).toBe("same-origin");
  });

  it("CT-05 removeMember는 DELETE /members/{memberId}를 보낸다", async () => {
    const fetchMock = mockFetch({ [`DELETE ${BASE}/members/2`]: () => jsonResponse(200, members.slice(0, 1)) });

    await expect(removeMember(ID, "2")).resolves.toEqual(members.slice(0, 1));
    expect(requestsTo(fetchMock, `DELETE ${BASE}/members/2`)).toBe(1);
  });

  it("CT-05 400 BAD_REQUEST(contract error_bad_request.json)는 INVALID_INPUT으로 바꾼다", async () => {
    mockFetch({ [`POST ${BASE}/members`]: () => jsonResponse(400, badRequest) });

    const error = await rejection(inviteMember(ID, "x", "editor", { type: "project", path: "" }));
    expect(error.code).toBe("INVALID_INPUT");
    expect(error.message).toBe(badRequest.message);
  });

  it("CT-05 그 밖의 오류 본문은 code를 그대로 쓰고 401은 UNAUTHENTICATED이다", async () => {
    mockFetch({
      [`DELETE ${BASE}/members/2`]: () => jsonResponse(409, { code: "OWNER_REQUIRED", message: "m" }),
      [`GET ${BASE}/members`]: () => jsonResponse(401, unauthenticated),
    });

    expect((await rejection(removeMember(ID, "2"))).code).toBe("OWNER_REQUIRED");
    expect((await rejection(listMembers(ID))).code).toBe("UNAUTHENTICATED");
  });

  it("CT-05 본문이 없거나 JSON이 아니거나 연결이 실패하면 SERVER_UNREACHABLE이다", async () => {
    mockFetch({
      [`GET ${BASE}/members`]: () => emptyResponse(502),
      [`GET ${BASE}/manifest`]: () => new Response("<html>bad gateway</html>", { status: 503 }),
      [`DELETE ${BASE}/members/2`]: () => {
        throw new TypeError("Failed to fetch");
      },
      [`POST ${BASE}/members`]: () => new Response("not json", { status: 200 }),
    });

    expect((await rejection(listMembers(ID))).code).toBe("SERVER_UNREACHABLE");
    expect((await rejection(getManifest(ID))).code).toBe("SERVER_UNREACHABLE");
    expect((await rejection(removeMember(ID, "2"))).code).toBe("SERVER_UNREACHABLE");
    expect((await rejection(inviteMember(ID, "a@b.c", "viewer", { type: "project", path: "" }))).code).toBe(
      "SERVER_UNREACHABLE",
    );
  });
});

describe("webShareApi (CT-05)", () => {
  it("CT-05 401이면 onUnauthenticated를 부르고 UNAUTHENTICATED를 던진다", async () => {
    mockFetch({ [`GET ${BASE}/members`]: () => jsonResponse(401, unauthenticated) });
    const onUnauthenticated = vi.fn();

    const error = await rejection(webShareApi(ID, onUnauthenticated).listMembers());

    expect(error.code).toBe("UNAUTHENTICATED");
    expect(onUnauthenticated).toHaveBeenCalledTimes(1);
  });

  it("CT-05 invite·remove·listTargets는 프로젝트 id로 api를 부른다", async () => {
    const fetchMock = mockFetch({
      [`POST ${BASE}/members`]: () => jsonResponse(200, members),
      [`DELETE ${BASE}/members/2`]: () => jsonResponse(200, members),
      [`GET ${BASE}/manifest`]: () => jsonResponse(200, manifest),
    });
    const api = webShareApi(ID, vi.fn());

    await api.invite("a@example.com", "viewer", { type: "doc", path: "결제/환불.md" });
    await api.remove("2");
    await expect(api.listTargets()).resolves.toEqual(manifest);

    expect(JSON.parse(String(fetchMock.mock.calls[0][1]?.body))).toEqual({
      email: "a@example.com",
      role: "viewer",
      target: { type: "doc", path: "결제/환불.md" },
    });
  });
});
