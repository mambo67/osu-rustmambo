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
    #[serde(default)]
    pub require_invite: bool,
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
    /// Optional path to a file (permission 600) holding the Discord score
    /// feed webhook URL, so the secret never lives in `config.toml`.
    #[serde(default)]
    pub score_webhook_url_file: Option<String>,
    /// Minimum PP for a new PB to be posted to the Discord score feed
    /// (0 disables the PP trigger; new #1s are always posted).
    #[serde(default)]
    pub score_webhook_min_pp: f64,
    #[serde(default = "default_beatmap_mirrors")]
    pub beatmap_mirrors: Vec<String>,
    #[serde(default)]
    pub beatmap_download_mirror: Option<String>,
    #[serde(default)]
    pub metrics_token_file: Option<String>,
}
/// Parses a comma-separated `OSU_TRUSTED_PROXIES` value into trimmed, non-empty entries.
pub fn parse_trusted_proxies_env(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

pub fn default_beatmap_mirrors() -> Vec<String> {
    vec!["https://catboy.best".into(), "https://osu.direct".into()]
}
pub fn validate_mirror_url(url: &str) -> Option<String> {
    let u = url.trim().trim_end_matches('/');
    if !u.starts_with("https://") || u.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let rest = &u[8..];
    if rest.is_empty() || rest.contains('@') || rest.contains('?') || rest.contains('#') {
        return None;
    }
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() || !host.contains('.') {
        return None;
    }
    Some(u.to_string())
}

/// SSRF guard: only Discord webhook URLs are accepted for the score feed.
/// Callers must never log the URL itself.
pub fn is_valid_discord_webhook_url(url: &str) -> bool {
    let url = url.trim();
    (url.starts_with("https://discord.com/api/webhooks/")
        || url.starts_with("https://discordapp.com/api/webhooks/"))
        && url.len() > "https://discord.com/api/webhooks/".len()
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            server_name: "RustMambo".to_string(),
            host: "127.0.0.1".to_string(),
            port: 8080,
            domain: "localhost".to_string(),
            database_url: "sqlite://data/osu_aio.db".to_string(),
            data_dir: "data".to_string(),
            registration_enabled: true,
            require_invite: false,
            auto_owner_first_user: false,
            owner_username: None,
            allowed_origins: Vec::new(),
            trusted_proxies: vec!["127.0.0.1".to_string(), "::1".to_string()],
            discord_url: None,
            announcements: Vec::new(),
            bot_id: 1,
            bot_name: "BanchoBot".to_string(),
            score_webhook_url_file: None,
            score_webhook_min_pp: 0.0,
            beatmap_mirrors: default_beatmap_mirrors(),
            beatmap_download_mirror: None,
            metrics_token_file: None,
        }
    }
}

impl ServerConfig {
    /// Loads configuration from `path` if it exists, otherwise returns sensible defaults.
    pub fn load_or_default(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        let path = path.as_ref();
        let mut config: Self = if path.exists() {
            let raw = std::fs::read_to_string(path)?;
            toml::from_str(&raw)?
        } else {
            Self::default()
        };
        // Environment overrides (used by the Docker image to bind 0.0.0.0
        // inside the container while native installs stay on 127.0.0.1).
        if let Ok(host) = std::env::var("OSU_HOST") {
            if !host.trim().is_empty() {
                config.host = host;
            }
        }
        if let Ok(port) = std::env::var("OSU_PORT") {
            if let Ok(port) = port.parse::<u16>() {
                config.port = port;
            }
        }
        if let Ok(domain) = std::env::var("OSU_DOMAIN") {
            if !domain.trim().is_empty() {
                config.domain = domain;
            }
        }
        if let Ok(data_dir) = std::env::var("OSU_DATA_DIR") {
            if !data_dir.trim().is_empty() {
                config.data_dir = data_dir;
            }
        }
        // Comma-separated proxy IPs/CIDRs, e.g. the Docker network gateway.
        if let Ok(list) = std::env::var("OSU_TRUSTED_PROXIES") {
            let proxies = parse_trusted_proxies_env(&list);
            if !proxies.is_empty() {
                config.trusted_proxies = proxies;
            }
        }
        Ok(config)
    }

    pub fn valid_mirrors(&self) -> Vec<String> {
        let v: Vec<_> = self
            .beatmap_mirrors
            .iter()
            .filter_map(|m| validate_mirror_url(m))
            .collect();
        if v.is_empty() {
            default_beatmap_mirrors()
        } else {
            v
        }
    }
    pub fn download_mirror(&self) -> String {
        self.beatmap_download_mirror
            .as_deref()
            .and_then(validate_mirror_url)
            .unwrap_or_else(|| self.valid_mirrors()[0].clone())
    }
    pub fn metrics_token(&self) -> Option<String> {
        let p = self.metrics_token_file.as_ref()?;
        let t = std::fs::read_to_string(p).ok()?;
        let t = t.trim().to_string();
        if t.is_empty() {
            None
        } else {
            Some(t)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_url_validation_rejects_ssrf() {
        assert!(is_valid_discord_webhook_url(
            "https://discord.com/api/webhooks/123/abc"
        ));
        assert!(is_valid_discord_webhook_url(
            "https://discordapp.com/api/webhooks/123/abc"
        ));
        assert_eq!(
            validate_mirror_url("https://catboy.best/").as_deref(),
            Some("https://catboy.best")
        );
        for bad in [
            "http://x.example",
            "https://user@x.example",
            "https://x.example/?q=1",
            "https://",
            "https://nodot",
        ] {
            assert!(validate_mirror_url(bad).is_none(), "{bad}");
        }
        assert_eq!(
            ServerConfig::default().download_mirror(),
            "https://catboy.best"
        );
        for bad in [
            "http://discord.com/api/webhooks/123/abc",
            "https://discord.com.evil.example/api/webhooks/123/abc",
            "https://evil.example/api/webhooks/123/abc",
            "https://discord.com/api/webhooks/",
            "https://127.0.0.1/admin",
            "file:///etc/passwd",
            "",
        ] {
            assert!(!is_valid_discord_webhook_url(bad), "{bad}");
        }
    }

    #[test]
    fn parse_trusted_proxies_env_handles_whitespace_and_empties() {
        assert_eq!(
            parse_trusted_proxies_env("172.30.0.1, 10.0.0.0/8 , , ::1"),
            vec!["172.30.0.1", "10.0.0.0/8", "::1"]
        );
        assert!(parse_trusted_proxies_env(" , ").is_empty());
    }
}
