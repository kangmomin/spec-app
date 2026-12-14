use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use spec_core::{AppError, ErrorCode, fsio};

pub const MCP_FILE: &str = "mcp.json";
pub const DEFAULT_PORT: u16 = 47600;
pub const MIN_PORT: u16 = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpConfig {
    pub enabled: bool,
    pub port: u16,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self { enabled: false, port: DEFAULT_PORT }
    }
}

// Why: 설정을 읽지 못해도 앱 시작을 막지 않는다. 깨진 설정으로 서버를 켜지 않도록 기본값(꺼짐)을 쓴다.
pub fn load(config_dir: &Path) -> McpConfig {
    fs::read(config_dir.join(MCP_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<McpConfig>(&bytes).ok())
        .filter(|c| c.port >= MIN_PORT)
        .unwrap_or_default()
}

pub fn save(config_dir: &Path, config: &McpConfig) -> Result<(), AppError> {
    fs::create_dir_all(config_dir)?;
    let json = serde_json::to_vec_pretty(config).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
    fsio::write_atomic(&config_dir.join(MCP_FILE), &json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn mcp_config_missing_file_returns_default_off_47600() {
        let dir = tempfile::tempdir().unwrap();

        assert_eq!(load(&dir.path().join("없는 폴더")), McpConfig { enabled: false, port: 47600 });
        assert_eq!(load(dir.path()), McpConfig::default());
    }

    #[test]
    fn mcp_config_save_then_load_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("app-config");
        let wanted = McpConfig { enabled: true, port: 50123 };

        save(&config_dir, &wanted).unwrap();

        assert_eq!(load(&config_dir), wanted);
        let json: serde_json::Value = serde_json::from_slice(&fs::read(config_dir.join(MCP_FILE)).unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({ "enabled": true, "port": 50123 }));
        assert!(!config_dir.join("mcp.json.spec-tmp").exists());
    }

    #[test]
    fn mcp_config_broken_file_returns_default() {
        let dir = tempfile::tempdir().unwrap();
        for text in ["{ broken", "[]", r#"{"enabled":"yes","port":47601}"#, r#"{"enabled":true,"port":80}"#, r#"{"enabled":true,"port":70000}"#] {
            fs::write(dir.path().join(MCP_FILE), text).unwrap();
            assert_eq!(load(dir.path()), McpConfig::default(), "{text}");
        }
    }

    #[test]
    fn mcp_config_missing_field_uses_default_value() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(MCP_FILE), r#"{"enabled":true}"#).unwrap();

        assert_eq!(load(dir.path()), McpConfig { enabled: true, port: DEFAULT_PORT });
    }
}
