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
