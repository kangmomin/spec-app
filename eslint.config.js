import js from "@eslint/js";
import reactHooks from "eslint-plugin-react-hooks";
import globals from "globals";
import tseslint from "typescript-eslint";

export default tseslint.config(
  { ignores: ["dist", "dist-web", "src-tauri", "server", "node_modules", "playwright-report", "test-results"] },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    files: ["**/*.{ts,tsx}"],
    languageOptions: { globals: { ...globals.browser, ...globals.node } },
    plugins: { "react-hooks": reactHooks },
    rules: {
      "react-hooks/rules-of-hooks": "error",
      "react-hooks/exhaustive-deps": "warn",
    },
  },
  {
    // Why: 웹은 브라우저에서 서버와만 통신한다. 앱 전용 IPC가 웹 번들에 들어가면 실행 중 오류가 난다.
    files: ["web/**/*.{ts,tsx}"],
    rules: {
      "no-restricted-imports": [
        "error",
        { paths: ["@/lib/ipc"], patterns: ["@tauri-apps/*"] },
      ],
    },
  },
  {
    // Why: 공유·권한 화면은 앱과 웹이 같이 쓴다. 앱 전용 런타임이 들어가면 웹 번들이 깨진다. 타입만은 허용한다.
    // Why: 웹 링크 화면이 쓰는 읽기 전용 본문·Markdown 변환기·상태 상수·값 칸도 같은 이유로 막는다.
    // Why: 웹 문서 화면이 쓰는 협업 본문·속성 칸·함께 보는 사람·프레임·도구 모음·협업 확장도 같다.
    files: [
      "src/features/share/**/*.{ts,tsx}",
      "src/features/editor/ReadOnlyDoc.tsx",
      "src/features/editor/editorProps.ts",
      "src/features/editor/EditorToolbar.tsx",
      "src/features/collab/CollabBody.tsx",
      "src/features/collab/Presence.tsx",
      "src/features/collab/frame.ts",
      "src/features/properties/PropertiesFields.tsx",
      "src/lib/markdown.ts",
      "src/lib/editorExtensions.ts",
      "src/lib/collabExtensions.ts",
      "src/lib/docStatus.ts",
      "src/components/SecretField.tsx",
      "src/components/ui/**/*.{ts,tsx}",
    ],
    rules: {
      "@typescript-eslint/no-restricted-imports": [
        "error",
        {
          paths: [{ name: "@/lib/ipc", allowTypeImports: true }],
          patterns: [
            { group: ["@tauri-apps/*"], allowTypeImports: true },
            { group: ["@/features/server/*"], allowTypeImports: true },
          ],
        },
      ],
    },
  },
);
