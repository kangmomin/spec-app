-- 실시간 편집 상태(문서마다 yrs 상태 1개)와 기록 상태. 메모리 방이 있으면 방이 출처이고 이 행은 그 사본이다.
CREATE TABLE doc_states (
    project_id TEXT NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    doc_id TEXT NOT NULL,
    gen UUID NOT NULL,
    state BYTEA NOT NULL,
    edit_seq BIGINT NOT NULL DEFAULT 0,
    recorded_seq BIGINT NOT NULL DEFAULT 0,
    -- [[user_id, last_seq], ...]
    editors JSONB NOT NULL DEFAULT '[]'::jsonb,
    last_editor_id BIGINT,
    last_edit_at TIMESTAMPTZ,
    record_error_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, doc_id)
);

CREATE INDEX doc_states_dirty_idx ON doc_states (project_id) WHERE edit_seq > recorded_seq;

-- 트리 조작·기록의 DB COMMIT 표시. 표시 파일(spec-op.json)과 짝을 이뤄 중단된 쓰기를 복구한다.
CREATE TABLE tree_op_log (
    project_id TEXT NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    op_id UUID PRIMARY KEY,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
