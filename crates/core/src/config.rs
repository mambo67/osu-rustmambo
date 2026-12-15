use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::CoreError;

/// Runtime configuration loaded from `config.toml` (or defaults).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub server_name: String,
    pub host: String,
    pub port: u16,
    pub domain: String,
    pub database_url: String,
    pub data_dir: String,
    pub registration_enabled: bool,
    pub auto_owner_first_user: bool,
    pub owner_username: Option<String>,
    /// Explicit CORS origins allowed to call the Web API in production.
    pub allowed_origins: Vec<String>,
    /// Proxy IPs trusted to supply `CF-Connecting-IP` / `X-Forwarded-For` (default: local cloudflared).
    pub trusted_proxies: Vec<String>,
    /// Optional community Discord invite URL shown only when configured.
    pub discord_url: Option<String>,
    /// Optional server announcements shown on the homepage.
    pub announcements: Vec<String>,
    pub bot_id: i32,
    pub bot_name: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            server_name: "osu!RustMambo".to_string(),
            host: "127.0.0.1".to_string(),
            port: 8080,
            domain: "localhost".to_string(),
            database_url: "sqlite://data/osu_aio.db".to_string(),
            data_dir: "data".to_string(),
            registration_enabled: true,
            auto_owner_first_user: false,
            owner_username: None,
            allowed_origins: Vec::new(),
            trusted_proxies: vec!["127.0.0.1".to_string(), "::1".to_string()],
            discord_url: None,
            announcements: Vec::new(),
            bot_id: 1,
            bot_name: "BanchoBot".to_string(),
        }
    }
}

impl ServerConfig {
    /// Loads configuration from `path` if it exists, otherwise returns sensible defaults.
    pub fn load_or_default(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        let path = path.as_ref();
        if path.exists() {
            let raw = std::fs::read_to_string(path)?;
            Ok(toml::from_str(&raw)?)
        } else {
            Ok(Self::default())
        }
    }

    /// Returns the `ip:port` bind address string.
    pub fn bind_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// Returns the public base URL used for in-game chart links.
    pub fn public_base_url(&self) -> String {
        if self.domain.eq_ignore_ascii_case("localhost") || self.domain == "127.0.0.1" {
            format!("http://{}:{}", self.domain, self.port)
        } else {
            format!("https://{}", self.domain)
        }
    }
}
