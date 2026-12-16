import { ShareError } from "./types";

export type ShareOp = "invite" | "change" | "remove" | "linkCreate" | "linkRevoke" | "keyList" | "keyCreate" | "keyRevoke";
type KeyOp = "keyList" | "keyCreate" | "keyRevoke";

const UNREACHABLE = "서버에 연결할 수 없습니다";
// Why: 서버의 이름 검사(1~40자, 제어 문자 금지)와 같은 규칙이다. 보내기 전 검사와 서버 거절이 같은 문구로 보인다.
export const KEY_NAME_MESSAGE = "이름은 1~40자로 쓰십시오. 줄바꿈·탭은 쓸 수 없습니다";

function isKeyOp(op: ShareOp): op is KeyOp {
  return op === "keyList" || op === "keyCreate" || op === "keyRevoke";
}

function keyErrorMessage(code: string, op: KeyOp): string | null {
  switch (code) {
    case "QUOTA":
      return "access key를 더 만들 수 없습니다. 쓰지 않는 key를 삭제하십시오";
    case "INVALID_INPUT":
      // Why: 공용 표의 이메일 문구가 key 절에 나오지 않게 한다.
      return op === "keyCreate" ? KEY_NAME_MESSAGE : "작업하지 못했습니다";
    case "NOT_FOUND":
      return op === "keyRevoke" ? "이미 삭제된 key입니다. 목록을 다시 읽었습니다" : "프로젝트를 찾을 수 없습니다";
    case "FORBIDDEN":
      return "access key는 소유자만 관리할 수 있습니다";
    default:
      return null;
  }
}

// Why: 링크 절에는 이메일·역할 문구가 맞지 않는다. 링크 전용 문구가 없는 코드(연결·로그인 등)만 공용 표를 쓴다.
function linkErrorMessage(code: string, op: "linkCreate" | "linkRevoke"): string | null {
  switch (code) {
    case "QUOTA":
      return "링크가 너무 많습니다. 쓰지 않는 링크를 취소하십시오";
    case "INVALID_INPUT":
      return "링크를 만들 수 없는 대상입니다";
    case "NOT_FOUND":
      return op === "linkCreate"
        ? "대상을 찾을 수 없습니다. 목록을 다시 읽었습니다"
        : "이미 취소된 링크입니다. 목록을 다시 읽었습니다";
    case "FORBIDDEN":
      return "링크는 소유자만 관리할 수 있습니다";
    default:
      return null;
  }
}

// Why: 앱과 웹이 같은 문구를 보인다. 서버 문구는 언어·표현이 화면과 달라서 쓰지 않는다.
export function shareErrorMessage(code: string, op: ShareOp): string {
  if (op === "linkCreate" || op === "linkRevoke") {
    const message = linkErrorMessage(code, op);
    if (message) return message;
  }
  if (isKeyOp(op)) {
    const message = keyErrorMessage(code, op);
    if (message) return message;
  }
  switch (code) {
    case "INVALID_INPUT":
      return "이메일 형식이 올바르지 않습니다";
    case "FORBIDDEN":
      return op === "invite" ? "관리자·소유자의 권한은 소유자만 바꿀 수 있습니다" : "이 작업을 할 권한이 없습니다";
    case "NOT_FOUND":
      return op === "invite"
        ? "대상을 찾을 수 없습니다. 목록을 다시 읽었습니다"
        : "이미 바뀐 항목입니다. 목록을 다시 읽었습니다";
    case "OWNER_REQUIRED":
      return "소유자는 바꿀 수 없습니다";
    case "RATE_LIMITED":
      return "요청이 너무 많습니다. 잠시 뒤 다시 시도하십시오";
    case "UNAVAILABLE":
    case "SERVER_UNREACHABLE":
      return UNREACHABLE;
    case "NOT_SIGNED_IN":
      return "서버 로그인이 끝났습니다. 다시 로그인하십시오";
    case "UNAUTHENTICATED":
      return "로그인이 필요합니다";
    default:
      return "작업하지 못했습니다";
  }
}

// Why: 목록 읽기 실패는 연결·로그인 문제일 때만 원인을 덧붙인다. 그 밖의 원인은 다시 시도 말고 할 일이 없다.
export function shareReadErrorDetail(code: string): string | null {
  return ["UNAVAILABLE", "SERVER_UNREACHABLE", "RATE_LIMITED", "NOT_SIGNED_IN"].includes(code)
    ? shareErrorMessage(code, "change")
    : null;
}

export function shareErrorCode(e: unknown): string {
  if (e instanceof ShareError) return e.code;
  if (typeof e === "object" && e !== null && "code" in e && typeof e.code === "string") return e.code;
  return "SERVER_UNREACHABLE";
}
