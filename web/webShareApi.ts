import { ShareError, type ShareApi } from "@/features/share/types";
import {
  createKey,
  createLink,
  getManifest,
  inviteMember,
  listKeys,
  listLinks,
  listMembers,
  removeMember,
  revokeKey,
  revokeLink,
} from "./api";

// Why: 세션이 끝나면(401) 공유·권한 화면에 남지 않고 로그인 화면으로 보낸다.
export function webShareApi(projectId: string, onUnauthenticated: () => void): ShareApi {
  async function call<T>(run: () => Promise<T>): Promise<T> {
    try {
      return await run();
    } catch (e) {
      if (e instanceof ShareError && e.code === "UNAUTHENTICATED") onUnauthenticated();
      throw e;
    }
  }
  return {
    listMembers: () => call(() => listMembers(projectId)),
    invite: (email, role, target) => call(() => inviteMember(projectId, email, role, target)),
    remove: (memberId) => call(() => removeMember(projectId, memberId)),
    listTargets: () => call(() => getManifest(projectId)),
    listLinks: () => call(() => listLinks(projectId)),
    createLink: (target, expires) => call(() => createLink(projectId, target, expires)),
    revokeLink: (linkId) => call(() => revokeLink(projectId, linkId)),
    listKeys: () => call(() => listKeys(projectId)),
    createKey: (name, scope, expires) => call(() => createKey(projectId, name, scope, expires)),
    revokeKey: (keyId) => call(() => revokeKey(projectId, keyId)),
  };
}
