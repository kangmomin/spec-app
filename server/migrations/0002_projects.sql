CREATE TABLE projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    created_by BIGINT NOT NULL REFERENCES users (id),
    idempotency_key TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    size_bytes BIGINT NOT NULL,
    UNIQUE (created_by, idempotency_key)
);

-- 권한 tuple (OpenFGA 형식의 부분 구현). subject는 가입한 사람(user) 또는 초대 대기 이메일 중 1개.
CREATE TABLE tuples (
    id BIGSERIAL PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    object_type TEXT NOT NULL,
    object_path TEXT NOT NULL,
    relation TEXT NOT NULL,
    subject_user_id BIGINT REFERENCES users (id) ON DELETE CASCADE,
    subject_email TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (num_nonnulls(subject_user_id, subject_email) = 1),
    CHECK (
        (object_type = 'project' AND object_path = '' AND relation IN ('owner', 'admin', 'editor', 'viewer'))
        OR (object_type IN ('folder', 'doc') AND object_path <> '' AND relation IN ('editor', 'viewer'))
    )
);

CREATE UNIQUE INDEX tuples_user_target_uq
    ON tuples (project_id, object_type, object_path, subject_user_id)
    WHERE subject_user_id IS NOT NULL;
CREATE UNIQUE INDEX tuples_email_target_uq
    ON tuples (project_id, object_type, object_path, subject_email)
    WHERE subject_email IS NOT NULL;
CREATE UNIQUE INDEX tuples_one_owner_uq ON tuples (project_id) WHERE relation = 'owner';
CREATE INDEX tuples_subject_user_idx ON tuples (subject_user_id);
CREATE INDEX tuples_subject_email_idx ON tuples (subject_email);
