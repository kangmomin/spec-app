//! 프로젝트 저장소(bare Git) 검사와 받기 데이터. 모두 blocking 함수라 부르는 쪽이 `spawn_blocking`으로 부른다.
//!
//! Phase 6.1(Red) 스텁: 시그니처만 있다. 구현은 Phase 6.2.

use std::io::Read;
use std::path::Path;

use git2::{Oid, Repository};
use spec_core::access::{Grant, Role};
use spec_core::project::Config;

/// 검사 실패. HTTP 응답 코드와 1:1로 대응한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// 409 `QUOTA` (크기·객체 상한)
    Quota(String),
    /// 413 `TOO_LARGE` (문서 1개 상한, message에 경로)
    TooLarge(String),
    /// 400 `INVALID_PROJECT` (빠진 객체, 트리 이름·mode, config, message에 경로)
    Invalid(String),
    /// 서버 쪽 입출력 실패
    Io(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackLimits {
    /// 객체 1개·delta 결과 1개의 상한 (`OBJECT_MAX_BYTES`)
    pub object_max_bytes: u64,
    /// 풀어 낸 크기 합계 상한 (2 × `PROJECT_MAX_BYTES`)
    pub total_max_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackStats {
    /// 실제로 센 객체 수(헤더 값이 아님)
    pub objects: u64,
    /// 풀어 낸 크기 합계(delta는 결과 크기)
    pub inflated_bytes: u64,
}

/// 올리기 처리 순서 5: pack을 끝까지 차례로 풀며 크기 상한을 검사하고 끝 SHA-1을 확인한다.
pub fn precheck_pack<R: Read>(_reader: R, _limits: PackLimits) -> Result<PackStats, StoreError> {
    todo!("Phase 6.2: pack 사전 검사")
}

/// 올리기 처리 순서 6: bare 저장소 `repo_dir`에 `pack_file`을 `git2::Indexer`(verify=true)로 넣는다.
/// 빠진 객체가 있으면 `Invalid`.
pub fn index_pack(_repo_dir: &Path, _pack_file: &Path) -> Result<(), StoreError> {
    todo!("Phase 6.2: Indexer(verify)")
}

/// 올리기 처리 순서 7: 트리 전체의 이름(`tree_rules`)과 mode(100644·100755·040000)를 검사한다.
pub fn check_tree(_repo: &Repository, _tree: Oid) -> Result<(), StoreError> {
    todo!("Phase 6.2: 트리 검사")
}

/// 올리기 처리 순서 8: `.spec/config.json` 내용을 파싱·검사한다.
pub fn parse_config(_bytes: &[u8]) -> Result<Config, StoreError> {
    todo!("Phase 6.2: config 검사")
}

/// 올리기 처리 순서 7~9: head가 commit인지, 트리, config, 문서 blob 크기(≤ `doc_max_bytes`)를 차례로 검사한다.
pub fn validate_head(_repo: &Repository, _head: Oid, _doc_max_bytes: u64) -> Result<Config, StoreError> {
    todo!("Phase 6.2: head 검사")
}

/// 받기 데이터: `remoteUrl=null`, `folderPrefixes`는 볼 수 있는 폴더만, `lastNumbers`는 그 접두어 + 프로젝트 접두어만.
pub fn filter_config(_config: &Config, _role: Option<Role>, _grants: &[Grant]) -> Config {
    todo!("Phase 6.2: config 필터")
}
