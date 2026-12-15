// Why: 프로젝트를 바꾸면 셸을 새로 그려서 대화 상자와 누른 버튼이 사라진다. 새 셸이 그려진 뒤 주 영역에 포커스를 준다.
let requested = false;

export function requestMainFocus() {
  requested = true;
}

export function takeMainFocusRequest(): boolean {
  const value = requested;
  requested = false;
  return value;
}
