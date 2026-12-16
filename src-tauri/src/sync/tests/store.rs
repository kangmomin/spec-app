//! 로컬 저장(`.ydoc`·`.ylog`·`.meta.json`)과 `pending` 판정.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::time::Duration;

use spec_core::collab;

use super::*;
use crate::sync::SyncOptions;
use crate::sync::store::{LocalDoc, SyncSettings, SyncStore};

const MINE: u64 = 500;

fn base_state() -> Vec<u8> {
    collab::initial_state("\n가나다\n", None, Some(1)).unwrap()
}

fn local(state: Vec<u8>, acked_from: &[u8]) -> LocalDoc {
    LocalDoc { generation: "g1".into(), client_id: MINE, acked_sv: sv_of(acked_from), md_sv: sv_of(&state), state }
}

#[test]
fn ct09_pending_counts_only_my_client_clock_against_acked_sv() {
    let base = base_state();
    let (mine, _) = edit(&base, MINE, "내 변경");
    assert!(local(mine.clone(), &base).is_pending(), "내 편집이 saved sv보다 앞서면 pending");
    assert!(!local(mine.clone(), &mine).is_pending(), "saved sv가 내 편집을 덮으면 pending 아님");

    let (others, others_update) = edit(&base, OTHER_CLIENT, "남의 변경");
    assert!(!local(others.clone(), &base).is_pending(), "남의 update만 받은 문서는 pending 아님");

    // Why: 남의 변경만 저장된 sv로는 내 편집이 저장되었다고 볼 수 없다.
    let both = merged(&mine, &others_update);
    assert!(local(both, &others).is_pending());
}

#[test]
fn ct09_ylog_truncated_tail_is_dropped_on_load() {
    let dir = tempfile::tempdir().unwrap();
    let store = SyncStore::new(dir.path(), PROJECT_ID);
    let base = base_state();
    store.save_doc("SP-1", &local(base.clone(), &base)).expect("save_doc");
    let (s1, u1) = edit(&base, MINE, "하나");
    store.append_update("SP-1", &u1).expect("append 1");
    let (_, u2) = edit(&s1, MINE, "둘");
    store.append_update("SP-1", &u2).expect("append 2");

    let log = store.log_path("SP-1");
    let whole = fs::metadata(&log).expect(".ylog 파일").len();
    // Why: 쓰는 중에 꺼진 경우처럼 길이 칸만 있고 내용이 모자란 레코드를 끝에 둔다.
    OpenOptions::new().append(true).open(&log).unwrap().write_all(&[0, 0, 0, 40, 1, 2, 3, 4, 5]).unwrap();

    let loaded = store.load_doc("SP-1").expect("load_doc").expect("로컬 Y");
    let markdown = markdown_of(&loaded.state);
    assert!(markdown.contains("하나") && markdown.contains("둘"), "온전한 레코드는 모두 적용: {markdown}");
    assert_eq!(loaded.generation, "g1");
    assert_eq!(loaded.client_id, MINE);
    assert_eq!(fs::metadata(&log).unwrap().len(), whole, "끝의 불완전 레코드는 잘라 낸다");
}

#[test]
fn ct09_local_doc_round_trips_gen_client_and_svs() {
    let dir = tempfile::tempdir().unwrap();
    let store = SyncStore::new(dir.path(), PROJECT_ID);
    let base = base_state();
    let (state, _) = edit(&base, MINE, "변경");
    let doc = LocalDoc { generation: "g7".into(), client_id: MINE, state: state.clone(), acked_sv: sv_of(&base), md_sv: sv_of(&state) };
    store.save_doc("SP-1", &doc).expect("save_doc");
    let loaded = store.load_doc("SP-1").expect("load_doc").expect("로컬 Y");
    assert_eq!((loaded.generation.as_str(), loaded.client_id), ("g7", MINE));
    assert_eq!(loaded.acked_sv, doc.acked_sv, "재시작 뒤 pending을 복원하려면 ackedSv가 남아야 한다");
    assert_eq!(loaded.md_sv, doc.md_sv);
    assert_eq!(markdown_of(&loaded.state), markdown_of(&state));
    assert!(loaded.is_pending());

    store.delete_doc("SP-1").expect("delete_doc");
    assert_eq!(store.load_doc("SP-1").expect("load_doc"), None);
}

#[test]
fn ct09_doc_files_use_sha256_of_doc_id() {
    let key = SyncStore::doc_key("SP-1");
    assert_eq!(key, spec_core::docs::sha256_hex(b"SP-1"));
    let dir = tempfile::tempdir().unwrap();
    let store = SyncStore::new(dir.path(), PROJECT_ID);
    assert_eq!(store.log_path("SP-1"), store.project_dir().join("state").join(format!("{key}.ylog")));
}

#[test]
fn ct09_sync_setting_defaults_on_and_persists() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".spec")).unwrap();
    let store = SyncStore::new(dir.path(), PROJECT_ID);
    assert_eq!(store.read_settings().expect("설정 읽기"), SyncSettings { enabled: true }, "sync 기본은 켜짐");
    store.write_settings(&SyncSettings { enabled: false }).expect("설정 쓰기");
    assert_eq!(store.read_settings().expect("설정 읽기"), SyncSettings { enabled: false });
    assert!(store.settings_path().is_file());
}

#[test]
fn ct09_production_options_match_contract() {
    let o = SyncOptions::production();
    assert_eq!((o.reconnect_min, o.reconnect_max), (Duration::from_secs(2), Duration::from_secs(30)));
    assert_eq!(o.ping_interval, Duration::from_secs(30));
    assert_eq!(o.pending_display_after, Duration::from_secs(5));
    assert_eq!(o.record_wait, Duration::from_secs(3));
    assert_eq!(o.md_debounce, Duration::from_secs(1));
    assert_eq!((o.joins_per_sec, o.messages_per_sec), (4, 40));
    assert_eq!(o.log_sync_interval, Duration::from_millis(100));
    assert_eq!(o.log_compact_bytes, 4 * 1024 * 1024);
}
