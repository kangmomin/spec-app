# HTTP 계약 예시

서버(`server/`)와 앱(`src-tauri/`), 웹(`web/`)이 같이 쓰는 응답 예시다. 양쪽 테스트가 이 파일을 읽어 형식이 같은지 확인한다. 값은 예시이며 비밀값이 아니다.

| 파일 | 끝점 | 상태 |
|------|------|------|
| `app_token_ok.json` | `POST /auth/app/token` | 200 |
| `me_ok.json` | `GET /api/me` | 200 |
| `error_invalid_code.json` | `POST /auth/app/token` | 400 |
| `error_unauthenticated.json` | `GET /api/me` | 401 |
| `error_rate_limited.json` | `/api/*`, `/auth/app/token` | 429 |
| `projects_list.json` | `GET /api/projects` | 200 |
| `project_created.json` | `POST /api/projects` | 201 |
| `project_check_existing.json` | `POST /api/projects/check` (같은 `Idempotency-Key`의 프로젝트가 있음) | 200 |
| `access.json` | `GET /api/projects/{id}/access` | 200 |
| `files.json` | `GET /api/projects/{id}/files` | 200 |
| `members.json` | `GET·POST·DELETE /api/projects/{id}/members` | 200 / 201 |
| `members_invite_folder.json` | `POST /api/projects/{id}/members` 요청 본문 (폴더 대상) | - |
| `error_bad_request.json` | `POST /api/projects/{id}/members` 등 형식 오류 | 400 |
| `error_quota.json` | `POST /api/projects/check`, `POST /api/projects` | 409 |

앱 loopback 콜백 쿼리: 성공 `code`, `state` / 실패 `error`(`cancelled`·`email`·`google`·`rate`), `state`.

## 프로젝트 올리기·받기 헤더

| 요청 | 헤더 | 규칙 |
|------|------|------|
| `POST /api/projects/check` | `Idempotency-Key` | 22~64자 base64url. 본문 `{"sizeBytes": n}`. 같은 사용자·같은 키의 프로젝트가 있으면 200(`project_check_existing.json`), 없으면 204 또는 409 `QUOTA` |
| `POST /api/projects` | `Content-Type: application/octet-stream` | 본문 = Git pack(이력 전체) |
| `POST /api/projects` | `X-Spec-Head` | 40자 hex. 올린 `main`의 commit |
| `POST /api/projects` | `Idempotency-Key` | `check`와 같은 값. 같은 키의 프로젝트가 있으면 본문을 읽지 않고 201로 그 프로젝트를 돌려준다 |
| `GET /api/projects/{id}/pack` 응답 | `X-Spec-Head` | 40자 hex. pack의 head commit. `Content-Type: application/octet-stream` |

- `files.json`의 `path`는 저장소 기준 경로다(`docs/…`, `.gitignore` 등). `contentBase64`는 표준 base64다.
- 권한 판정 사례 표: `contract/access-cases.json` (서버·앱 Rust `spec_core::access`, 화면 `canEdit` 테스트가 같이 읽는다).

## 실시간 sync HTTP 사례

| 파일 | 끝점 |
|------|------|
| `manifest.json` | `GET /api/projects/{id}/manifest` — HEAD 기준, 볼 수 있는 것만. 경로는 저장소 기준 |
| `files_batch.json` | `POST /api/projects/{id}/files/batch` — 볼 수 없거나 없는 경로는 뺀다 |
| `tree_op.json` | `POST /api/projects/{id}/tree/ops` — 본문 `{"op":"createDoc",...}`, 경로는 문서 폴더 기준 |
| `status.json` | `GET /api/projects/{id}/status` |
| `record_created.json`, `record_skipped.json` | `POST /api/projects/{id}/records` 201 — 빈 `skipped`는 뺀다 |
| `link_create_request.json` | `POST /api/projects/{id}/links` 요청 본문(`expires`: `7d`·`30d`·`never`) |
| `link_created.json` | 같은 요청 201 — `url`의 토큰 원문은 이 응답에서만 |
| `links.json` | `GET /api/projects/{id}/links` 200, `DELETE …/links/{linkId}` 200 — 만든 순, 시각은 RFC 3339 UTC |
| `share_link.json` | `GET /api/s/{token}` 200(로그인 없음) — `path`는 링크 대상 기준 상대 경로, `target.name`은 대상의 마지막 이름 |
| `share_link_doc.json` | `GET /api/s/{token}/docs/{docId}` 200 — `body`는 front matter를 뺀 Markdown, `version`은 없으면 null |
| `tree.json` | `GET /api/projects/{id}/tree` 200(세션, 멤버) — 볼 수 있는 문서만, `path`는 문서 폴더 기준, 경로 사전순, `status`는 `draft`·`review`·`approved`·`undecided` |
| `key_create_request.json` | `POST /api/projects/{id}/keys` 요청 본문(`scope`: `read`·`full`, `expires`: `7d`·`30d`·`never`) |
| `key_created.json` | 같은 요청 201 — `secret`(`spk_` + 43자)과 `mcpUrl`은 이 응답에서만 |
| `keys.json` | `GET /api/projects/{id}/keys` 200, `DELETE …/keys/{keyId}` 200 — 만든 순, 시각은 RFC 3339 UTC, `lastUsedAt`은 없으면 null |

## 오류 코드

- 트리 조작·기록 오류: `NAME_INVALID`(400), `PREFIX_INVALID`(400), `REASON_EMPTY`(400), `PATH_EXISTS`(409), `PATH_NOT_EMPTY`(409), `PREFIX_DUPLICATE`(409), `NO_CHANGES`(409), `UNSUPPORTED`(409), `INTERNAL`(500). 글자 표: `spec_core::collab::codes`.
- 앱은 서버 `code`가 앱 `ErrorCode`에도 있으면 그 값을 쓴다. 404는 본문이 `{"code":"NOT_FOUND"}`일 때만 `NOT_FOUND`이고, 그 밖의 404는 `SERVER_UNREACHABLE`이다(권한 회수로 쓰지 않는다).

## 실시간 편집 사례

| 파일 | 내용 | 만드는 법 |
|------|------|-----------|
| `contract/collab/cases.json` | Markdown → 편집기 문서 → 정규 Markdown, 지원 여부(기준: 편집기 TS 변환기) | `node scripts/gen-collab-cases.mjs` |
| `contract/collab/y-updates.json` | Rust가 만든 Y 상태(v1 update, hex) — 편집기가 고치지 않고 여는지 확인 | `cargo test --manifest-path src-tauri/core/Cargo.toml --lib collab::tests::write_y_updates -- --ignored` |
| `contract/ws/frames.json` | WebSocket·앱 channel 프레임(길이 big-endian), 종류 번호, 크기 상한 | `cargo test --manifest-path src-tauri/core/Cargo.toml --lib collab::frame::tests::write_frame_cases -- --ignored` |
| `contract/mcp/tools.json` | MCP 도구 이름·읽기 여부·입력 스키마(서버 `/mcp/{projectId}`가 앱과 같은 도구를 쓰는지 확인) | `cargo test --manifest-path src-tauri/Cargo.toml --lib mcp::tests::write_tools_contract -- --ignored` |
