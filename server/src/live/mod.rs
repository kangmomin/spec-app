//! 실시간 공동 편집: 연결·문서 방 레지스트리(`hub`), 문서 방(`room`), WebSocket 끝점(`socket`).

pub mod hub;
pub mod room;
pub mod socket;

pub use hub::Hub;
