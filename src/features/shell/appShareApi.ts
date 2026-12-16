import { ShareError, type ShareApi } from "@/features/share/types";
import {
  createShareKey,
  createShareLink,
  getServerManifest,
  inviteMember,
  listMembers,
  listShareKeys,
  listShareLinks,
  removeMember,
  revokeShareKey,
  revokeShareLink,
  toAppError,
} from "@/lib/ipc";

async function call<T>(run: () => Promise<T>): Promise<T> {
  try {
    return await run();
  } catch (e) {
    const error = toAppError(e);
    throw new ShareError(error.code, error.message);
  }
}

// Why: 프로젝트 id는 Rust가 링크 파일에서 읽는다. 화면이 다른 프로젝트 id를 보내지 못하게 한다.
export const appShareApi: ShareApi = {
  listMembers: () => call(listMembers),
  invite: (email, role, target) => call(() => inviteMember(email, role, target)),
  remove: (memberId) => call(() => removeMember(memberId)),
  listTargets: () => call(getServerManifest),
  listLinks: () => call(listShareLinks),
  createLink: (target, expires) => call(() => createShareLink(target, expires)),
  revokeLink: (linkId) => call(() => revokeShareLink(linkId)),
  listKeys: () => call(listShareKeys),
  createKey: (name, scope, expires) => call(() => createShareKey(name, scope, expires)),
  revokeKey: (keyId) => call(() => revokeShareKey(keyId)),
};
