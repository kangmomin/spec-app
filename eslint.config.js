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
    files: ["src/features/share/**/*.{ts,tsx}"],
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
