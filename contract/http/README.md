# HTTP 계약 예시

서버(`server/`)와 앱(`src-tauri/`), 웹(`web/`)이 같이 쓰는 응답 예시다. 양쪽 테스트가 이 파일을 읽어 형식이 같은지 확인한다. 값은 예시이며 비밀값이 아니다.

| 파일 | 끝점 | 상태 |
|------|------|------|
| `app_token_ok.json` | `POST /auth/app/token` | 200 |
| `me_ok.json` | `GET /api/me` | 200 |
| `error_invalid_code.json` | `POST /auth/app/token` | 400 |
| `error_unauthenticated.json` | `GET /api/me` | 401 |
| `error_rate_limited.json` | `/api/*`, `/auth/app/token` | 429 |

앱 loopback 콜백 쿼리: 성공 `code`, `state` / 실패 `error`(`cancelled`·`email`·`google`·`rate`), `state`.
