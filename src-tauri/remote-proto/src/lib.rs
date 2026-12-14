mod connection;
mod frame;
mod key;
mod net;

pub use connection::{CONNECTION_PREFIX, ConnectionInfo, ConnectionStringError};
pub use frame::{AuthRequest, AuthResponse, FrameError, read_frame, write_frame};
pub use key::{AccessKey, KeyHash, random_bytes};
pub use net::Network;

use serde::{Deserialize, Serialize};

pub const ALPN: &[u8] = b"spec-app/mcp/1";
pub const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;
// Why: 응답은 연결 문자열의 공개 키로 확인한 앱이 보낸다. 큰 문서도 받되 메모리 사용에는 상한을 둔다.
pub const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_AUTH_BYTES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Read,
    Full,
}

// Why: 연결 프로그램이 끊긴 이유를 사용자에게 알맞은 문구로 보여 주도록 앱이 QUIC 종료 코드로 알린다.
pub mod close {
    pub const AUTH_FAILED: u32 = 1;
    pub const BLOCKED: u32 = 2;
    pub const KEY_REVOKED: u32 = 3;
    pub const PROTOCOL: u32 = 4;
    pub const TOO_LARGE: u32 = 5;
    pub const IDLE: u32 = 6;
    pub const BUSY: u32 = 7;
}

// Why: 비밀 값을 담은 타입이 Debug를 구현하지 않는지 테스트에서 컴파일 시점에 확인한다.
#[doc(hidden)]
#[macro_export]
macro_rules! implements_debug {
    ($t:ty) => {{
        #[allow(dead_code)]
        trait NotDebug {
            const DEBUG: bool = false;
        }
        impl<T: ?Sized> NotDebug for T {}
        struct Probe<T: ?Sized>(::std::marker::PhantomData<T>);
        #[allow(dead_code)]
        impl<T: ?Sized + ::std::fmt::Debug> Probe<T> {
            const DEBUG: bool = true;
        }
        <Probe<$t>>::DEBUG
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_types_do_not_implement_debug() {
        assert!(implements_debug!(Scope), "검사 방법 자체가 동작해야 한다");
        assert!(!implements_debug!(AccessKey));
        assert!(!implements_debug!(ConnectionInfo));
        assert!(!implements_debug!(AuthRequest));
    }
}
