export const EDITOR_ATTRIBUTES = { "aria-label": "문서 본문", role: "textbox", "aria-multiline": "true" };
export const EDITOR_PROPS = { attributes: EDITOR_ATTRIBUTES };

// Why: 편집할 수 없는 본문도 키보드로 읽을 수 있어야 한다(RawDocView와 같음).
export function readOnlyProps(noticeId: string) {
  return { attributes: { ...EDITOR_ATTRIBUTES, "aria-readonly": "true", "aria-describedby": noticeId, tabindex: "0" } };
}
