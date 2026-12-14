use std::net::{Ipv4Addr, SocketAddr};

use iroh::endpoint::{Builder, PortmapperConfig, presets};
use iroh::{Endpoint, NetReportConfig, RelayMode, RelayUrl};

#[derive(Clone)]
pub enum Network {
    // Why: 다른 네트워크의 PC를 찾고(n0 DNS 주소 조회·게시) 직접 연결이 안 되면 중계 서버를 거치게 한다.
    N0 { relay: Option<RelayUrl> },
    // Why: 테스트에서 외부 서버 없이 127.0.0.1의 직접 주소로만 연결한다.
    Local,
}

impl Network {
    pub fn builder(&self) -> Builder {
        let builder = match self {
            Self::N0 { relay } => {
                let builder = Endpoint::builder(presets::N0);
                match relay {
                    Some(url) => builder.relay_mode(RelayMode::custom([url.clone()])),
                    None => builder,
                }
            }
            Self::Local => Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .clear_address_lookup()
                .clear_ip_transports()
                .bind_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
                .expect("127.0.0.1:0은 올바른 주소이다")
                .net_report_config(NetReportConfig::minimal()),
        };
        // Why: UPnP 탐색은 방화벽 창을 띄우고 공유기 설정을 바꿀 수 있다. 직접 연결이 안 되면 중계 서버를 쓴다.
        builder.portmapper_config(PortmapperConfig::Disabled)
    }
}
