use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::clipboard::ClipboardProvider;
use crate::StorageBackend;

/// Format of configuration files supported by `tfa`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    Toml,
    Yaml,
    Json,
}

impl ConfigFormat {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "toml" => Some(ConfigFormat::Toml),
            "yaml" | "yml" => Some(ConfigFormat::Yaml),
            "json" => Some(ConfigFormat::Json),
            _ => None,
        }
    }
}

/// Configuration for master password protection.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum PasswordConfig {
    Bool(bool),
    Table {
        #[serde(default)]
        enabled: Option<bool>,
        timeout: Option<u64>,
    },
}

/// Configuration for automatic clipboard clearing timeout.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum ClipboardTimeoutConfig {
    Bool(bool),
    Seconds(u64),
    Table {
        #[serde(default)]
        enabled: Option<bool>,
        timeout: Option<u64>,
    },
}

/// Nested configuration for the local web dashboard.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebConfig {
    #[serde(alias = "bind")]
    pub host: Option<String>,
    pub port: Option<u16>,
    pub all_namespaces: Option<bool>,
}

/// Representation of values loaded from a configuration file.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigFile {
    pub storage: Option<StorageBackend>,
    pub clipboard: Option<ClipboardProvider>,
    #[serde(alias = "clipboard_command")]
    pub clip_command: Option<String>,
    #[serde(alias = "clear_clipboard")]
    pub clipboard_clear: Option<bool>,
    #[serde(alias = "clear_after")]
    pub clipboard_timeout: Option<ClipboardTimeoutConfig>,
    pub default_namespace: Option<String>,
    pub default_command: Option<String>,
    pub digits: Option<u8>,
    #[serde(alias = "step")]
    pub period: Option<u64>,
    pub algorithm: Option<String>,
    pub auto_copy: Option<bool>,
    pub light: Option<bool>,
    #[serde(alias = "password_enabled")]
    pub password: Option<PasswordConfig>,
    pub password_timeout: Option<u64>,
    #[serde(alias = "age_key_file")]
    pub age_key: Option<PathBuf>,
    #[serde(alias = "ssh_key_file", alias = "age_ssh_key")]
    pub ssh_key: Option<PathBuf>,
    #[serde(
        alias = "gpg_recipient",
        alias = "gpg_key",
        alias = "gpg_key_fingerprint"
    )]
    pub gpg_fingerprint: Option<String>,
    #[serde(alias = "separator")]
    pub rename_separator: Option<String>,
    #[serde(alias = "recipients")]
    pub age_recipients: Option<AgeRecipientsConfig>,
    #[serde(alias = "gpg_path")]
    pub gpg_bin: Option<String>,
    #[serde(alias = "web_bind")]
    pub web_host: Option<String>,
    pub web_port: Option<u16>,
    pub web_all_namespaces: Option<bool>,
    pub web: Option<WebConfig>,
    pub ntp_server: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgeRecipientsConfig {
    Single(String),
    List(Vec<String>),
}

impl AgeRecipientsConfig {
    pub fn to_recipients(&self) -> Vec<String> {
        match self {
            Self::Single(s) => s
                .split([',', '\n'])
                .map(|token| token.trim().to_string())
                .filter(|token| !token.is_empty())
                .collect(),
            Self::List(list) => list
                .iter()
                .flat_map(|s| s.split([',', '\n']))
                .map(|token| token.trim().to_string())
                .filter(|token| !token.is_empty())
                .collect(),
        }
    }
}

impl ConfigFile {
    /// Parse configuration file content given a format.
    pub fn parse(content: &str, format: ConfigFormat) -> Result<Self> {
        match format {
            ConfigFormat::Toml => {
                toml::from_str(content).context("Failed to parse TOML configuration")
            }
            ConfigFormat::Yaml => {
                serde_yaml_ng::from_str(content).context("Failed to parse YAML configuration")
            }
            ConfigFormat::Json => {
                serde_json::from_str(content).context("Failed to parse JSON configuration")
            }
        }
    }

    /// Load and parse a configuration file from a specified path.
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let content = fs::read_to_string(path)
            .with_context(|| format!("Failed to read configuration file '{}'", path.display()))?;

        let format = ConfigFormat::from_path(path).ok_or_else(|| {
            anyhow::anyhow!(
                "Unsupported configuration format for '{}'. Expected .toml, .yaml, .yml, or .json",
                path.display()
            )
        })?;

        Self::parse(&content, format)
    }

    /// Discover and load the default configuration file if present at standard paths.
    pub fn load_default() -> Result<Option<(PathBuf, Self)>> {
        for path in default_config_paths() {
            if path.is_file() {
                let cfg = Self::load_from_path(&path)?;
                return Ok(Some((path, cfg)));
            }
        }
        Ok(None)
    }

    /// Save configuration file back to disk in its corresponding format.
    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let format = ConfigFormat::from_path(path).ok_or_else(|| {
            anyhow::anyhow!(
                "Unsupported configuration format for '{}'. Expected .toml, .yaml, .yml, or .json",
                path.display()
            )
        })?;

        let text = match format {
            ConfigFormat::Toml => {
                toml::to_string_pretty(self).context("Failed serializing TOML")?
            }
            ConfigFormat::Yaml => {
                serde_yaml_ng::to_string(self).context("Failed serializing YAML")?
            }
            ConfigFormat::Json => {
                serde_json::to_string_pretty(self).context("Failed serializing JSON")?
            }
        };

        fs::write(path, text)?;
        Ok(())
    }

    /// Set default namespace in the configuration file and persist it.
    pub fn set_default_namespace_in_file(
        path: Option<&Path>,
        new_default: &str,
    ) -> Result<PathBuf> {
        let (target_path, mut config) = if let Some(p) = path {
            let cfg = if p.is_file() {
                Self::load_from_path(p)?
            } else {
                Self::default()
            };
            (p.to_path_buf(), cfg)
        } else if let Some((p, cfg)) = Self::load_default()? {
            (p, cfg)
        } else {
            let default_paths = default_config_paths();
            let first = default_paths.into_iter().next().ok_or_else(|| {
                anyhow::anyhow!("Unable to determine default config file location")
            })?;
            (first, Self::default())
        };

        config.default_namespace = Some(new_default.to_string());
        config.save_to_path(&target_path)?;
        Ok(target_path)
    }

    pub const DEFAULT_PASSWORD_TIMEOUT: u64 = 300;
    pub const DEFAULT_CLIPBOARD_TIMEOUT: u64 = 30;

    /// Effective clipboard clear timeout in seconds (`None` when disabled).
    pub fn effective_clipboard_timeout(&self) -> Option<u64> {
        if self.clipboard_clear == Some(false) {
            return None;
        }
        match &self.clipboard_timeout {
            Some(ClipboardTimeoutConfig::Bool(false)) => None,
            Some(ClipboardTimeoutConfig::Bool(true)) => Some(Self::DEFAULT_CLIPBOARD_TIMEOUT),
            Some(ClipboardTimeoutConfig::Seconds(0)) => None,
            Some(ClipboardTimeoutConfig::Seconds(s)) => Some(*s),
            Some(ClipboardTimeoutConfig::Table { enabled, timeout }) => {
                if *enabled == Some(false) {
                    None
                } else {
                    match timeout {
                        Some(0) => None,
                        Some(s) => Some(*s),
                        None => Some(Self::DEFAULT_CLIPBOARD_TIMEOUT),
                    }
                }
            }
            None => {
                if self.clipboard_clear == Some(true) {
                    Some(Self::DEFAULT_CLIPBOARD_TIMEOUT)
                } else {
                    None
                }
            }
        }
    }

    /// Whether master password protection is enabled in configuration.
    pub fn is_password_enabled(&self) -> bool {
        match &self.password {
            Some(PasswordConfig::Bool(b)) => *b,
            Some(PasswordConfig::Table { enabled, .. }) => enabled.unwrap_or(true),
            None => false,
        }
    }

    /// Timeout in seconds before password unlocks expire. Defaults to 300 seconds.
    pub fn password_timeout(&self) -> u64 {
        if let Some(t) = self.password_timeout {
            return t;
        }
        if let Some(PasswordConfig::Table {
            timeout: Some(t), ..
        }) = &self.password
        {
            return *t;
        }
        Self::DEFAULT_PASSWORD_TIMEOUT
    }

    /// Effective list of age encryption recipients configured in file.
    pub fn effective_age_recipients(&self) -> Option<Vec<String>> {
        self.age_recipients
            .as_ref()
            .map(|r| r.to_recipients())
            .filter(|v| !v.is_empty())
    }

    /// Effective web dashboard bind host from flat `web_host` or nested `[web].host`.
    pub fn effective_web_host(&self) -> Option<String> {
        self.web_host
            .as_deref()
            .or_else(|| self.web.as_ref().and_then(|w| w.host.as_deref()))
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty())
    }

    /// Effective web dashboard port from flat `web_port` or nested `[web].port`.
    pub fn effective_web_port(&self) -> Option<u16> {
        self.web_port
            .or_else(|| self.web.as_ref().and_then(|w| w.port))
    }

    /// Effective web dashboard all-namespaces default from flat or nested `[web]` config.
    pub fn effective_web_all_namespaces(&self) -> bool {
        self.web_all_namespaces
            .or_else(|| self.web.as_ref().and_then(|w| w.all_namespaces))
            .unwrap_or(false)
    }

    /// Set password protection status and optional timeout in the configuration file and persist it.
    pub fn set_password_config_in_file(
        path: Option<&Path>,
        enabled: bool,
        timeout: Option<u64>,
    ) -> Result<PathBuf> {
        let (target_path, mut config) = if let Some(p) = path {
            let cfg = if p.is_file() {
                Self::load_from_path(p)?
            } else {
                Self::default()
            };
            (p.to_path_buf(), cfg)
        } else if let Some((p, cfg)) = Self::load_default()? {
            (p, cfg)
        } else {
            let default_paths = default_config_paths();
            let first = default_paths.into_iter().next().ok_or_else(|| {
                anyhow::anyhow!("Unable to determine default config file location")
            })?;
            (first, Self::default())
        };

        config.password = Some(PasswordConfig::Bool(enabled));
        if let Some(t) = timeout {
            config.password_timeout = Some(t);
        }
        config.save_to_path(&target_path)?;
        Ok(target_path)
    }
}

/// Standard candidate locations for default configuration files.
pub fn default_config_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();

    // 1. Check XDG_CONFIG_HOME or HOME/.config
    let config_dir = if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            Some(PathBuf::from(xdg).join("tfa"))
        } else {
            None
        }
    } else {
        None
    };

    let config_dir = config_dir
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|h| !h.is_empty())
                .map(|h| PathBuf::from(h).join(".config").join("tfa"))
        })
        .or_else(|| {
            std::env::var("APPDATA")
                .ok()
                .filter(|a| !a.is_empty())
                .map(|a| PathBuf::from(a).join("tfa"))
        })
        .or_else(|| {
            std::env::var("USERPROFILE")
                .ok()
                .filter(|u| !u.is_empty())
                .map(|u| PathBuf::from(u).join(".config").join("tfa"))
        });

    if let Some(dir) = config_dir {
        paths.push(dir.join("config.toml"));
        paths.push(dir.join("config.yaml"));
        paths.push(dir.join("config.yml"));
        paths.push(dir.join("config.json"));
    }

    paths
}

/// Fully resolved configuration values after evaluating the precedence chain:
/// 1. Command Line Arguments
/// 2. Environment Variables
/// 3. Configuration File
/// 4. Hardcoded Defaults
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConfig {
    pub storage: StorageBackend,
    pub clipboard: ClipboardProvider,
    pub clip_command: Option<String>,
    pub namespace: String,
    pub default_command: String,
    pub digits: Option<u8>,
    pub period: Option<u64>,
    pub algorithm: Option<totp_rs::Algorithm>,
    pub auto_copy: bool,
    pub light: bool,
    pub password_enabled: bool,
    pub password_timeout: u64,
    pub clipboard_timeout: Option<u64>,
    pub gpg_fingerprint: Option<String>,
    pub rename_separator: String,
    pub age_recipients: Option<Vec<String>>,
    pub gpg_bin: String,
    pub web_host: String,
    pub web_port: u16,
    pub web_all_namespaces: bool,
    pub ntp_server: Option<String>,
}

impl Default for ResolvedConfig {
    fn default() -> Self {
        Self {
            storage: StorageBackend::Auto,
            clipboard: ClipboardProvider::System,
            clip_command: None,
            namespace: "default".to_string(),
            default_command: "list".to_string(),
            digits: None,
            period: None,
            algorithm: None,
            auto_copy: false,
            light: false,
            password_enabled: false,
            password_timeout: ConfigFile::DEFAULT_PASSWORD_TIMEOUT,
            clipboard_timeout: None,
            gpg_fingerprint: None,
            rename_separator: "-".to_string(),
            age_recipients: None,
            gpg_bin: "gpg".to_string(),
            web_host: crate::web::DEFAULT_WEB_HOST.to_string(),
            web_port: crate::web::DEFAULT_WEB_PORT,
            web_all_namespaces: false,
            ntp_server: None,
        }
    }
}

pub fn parse_clipboard_timeout_str(s: &str, fallback_secs: Option<u64>) -> Result<Option<u64>> {
    match s.trim().to_ascii_lowercase().as_str() {
        "0" | "false" | "no" | "off" | "none" | "disable" | "disabled" => Ok(None),
        "true" | "yes" | "on" | "enable" | "enabled" => Ok(Some(
            fallback_secs.unwrap_or(ConfigFile::DEFAULT_CLIPBOARD_TIMEOUT),
        )),
        other => {
            let secs = other
                .parse::<u64>()
                .with_context(|| format!("Invalid clipboard timeout '{other}'"))?;
            Ok(if secs == 0 { None } else { Some(secs) })
        }
    }
}

pub fn parse_algorithm_str(s: &str) -> Result<totp_rs::Algorithm> {
    match s.trim().to_ascii_lowercase().as_str() {
        "sha1" => Ok(totp_rs::Algorithm::SHA1),
        "sha256" => Ok(totp_rs::Algorithm::SHA256),
        "sha512" => Ok(totp_rs::Algorithm::SHA512),
        "steam" => Ok(totp_rs::Algorithm::Steam),
        other => anyhow::bail!(
            "Unsupported algorithm '{other}'. Expected sha1, sha256, sha512, or steam"
        ),
    }
}

/// Resolves configuration taking into account:
/// 1. Explicit CLI arguments (if passed)
/// 2. Environment variables (`TFA_STORAGE`, `TFA_CLIPBOARD`, `TFA_CLIP_COMMAND`, `TFA_NAMESPACE`, `TFA_DIGITS`, `TFA_PERIOD`, `TFA_ALGORITHM`, `TFA_AUTO_COPY`, `TFA_LIGHT`)
/// 3. Configuration file (either explicit path via `--config` / `TFA_CONFIG`, or discovered default in `~/.config/tfa/config.*`)
/// 4. Hardcoded defaults
pub fn resolve_configuration(
    cli_config_path: Option<&Path>,
    cli_storage: Option<StorageBackend>,
    cli_clipboard: Option<ClipboardProvider>,
    cli_clip_command: Option<String>,
    cli_namespace: Option<String>,
) -> Result<(ResolvedConfig, Option<ConfigFile>)> {
    // Determine config file path: explicit CLI / TFA_CONFIG or default discovery
    let config_file = if let Some(path) = cli_config_path {
        if path.is_file() {
            Some(ConfigFile::load_from_path(path)?)
        } else if path.exists() {
            anyhow::bail!(
                "Configuration path '{}' is not a regular file",
                path.display()
            );
        } else {
            None
        }
    } else if let Ok(env_path) = std::env::var("TFA_CONFIG") {
        if !env_path.trim().is_empty() {
            let p = Path::new(&env_path);
            if p.is_file() {
                Some(ConfigFile::load_from_path(p)?)
            } else if p.exists() {
                anyhow::bail!("Configuration path '{}' is not a regular file", p.display());
            } else {
                None
            }
        } else {
            ConfigFile::load_default()?.map(|(_, cfg)| cfg)
        }
    } else {
        ConfigFile::load_default()?.map(|(_, cfg)| cfg)
    };

    // 1. Storage precedence: CLI > Env > Config File > Default (Auto)
    let storage = if let Some(s) = cli_storage {
        s
    } else if let Ok(s_env) = std::env::var("TFA_STORAGE") {
        match s_env.to_lowercase().as_str() {
            "auto" => StorageBackend::Auto,
            "keyring" => StorageBackend::Keyring,
            "file" => StorageBackend::File,
            "age" => StorageBackend::Age,
            other => anyhow::bail!("Invalid storage backend '{other}' from TFA_STORAGE"),
        }
    } else if let Some(s) = config_file.as_ref().and_then(|c| c.storage) {
        s
    } else {
        StorageBackend::Auto
    };

    // 2. Clipboard precedence: CLI > Env > Config File > Default (System)
    let clipboard = if let Some(cp) = cli_clipboard {
        cp
    } else if let Ok(cp_env) = std::env::var("TFA_CLIPBOARD") {
        match cp_env.to_lowercase().as_str() {
            "system" => ClipboardProvider::System,
            "osc52" => ClipboardProvider::Osc52,
            other => anyhow::bail!("Invalid clipboard provider '{other}' from TFA_CLIPBOARD. Expected 'system' or 'osc52'"),
        }
    } else if let Some(cp) = config_file.as_ref().and_then(|c| c.clipboard) {
        cp
    } else {
        ClipboardProvider::System
    };

    // 3. Custom clip_command precedence: CLI > Env > Config File
    let clip_command = if let Some(cmd) = cli_clip_command {
        Some(cmd)
    } else if let Ok(cmd_env) = std::env::var("TFA_CLIP_COMMAND") {
        if !cmd_env.trim().is_empty() {
            Some(cmd_env)
        } else {
            None
        }
    } else {
        config_file.as_ref().and_then(|c| c.clip_command.clone())
    };

    // 4. Namespace precedence: CLI > Env > Config File (default_namespace) > Default ("default")
    let namespace = if let Some(ns) = cli_namespace {
        ns.trim().to_lowercase()
    } else if let Ok(ns_env) = std::env::var("TFA_NAMESPACE") {
        if !ns_env.trim().is_empty() {
            ns_env.trim().to_lowercase()
        } else {
            "default".to_string()
        }
    } else if let Some(ns_cfg) = config_file
        .as_ref()
        .and_then(|c| c.default_namespace.as_ref())
    {
        ns_cfg.trim().to_lowercase()
    } else {
        "default".to_string()
    };

    // 2. Digits precedence: Env > Config File
    let digits = if let Ok(d_env) = std::env::var("TFA_DIGITS") {
        Some(d_env.parse::<u8>().context("Invalid TFA_DIGITS value")?)
    } else {
        config_file.as_ref().and_then(|c| c.digits)
    };

    // 3. Period precedence: Env > Config File
    let period = if let Ok(p_env) = std::env::var("TFA_PERIOD") {
        Some(p_env.parse::<u64>().context("Invalid TFA_PERIOD value")?)
    } else if let Ok(s_env) = std::env::var("TFA_STEP") {
        Some(s_env.parse::<u64>().context("Invalid TFA_STEP value")?)
    } else {
        config_file.as_ref().and_then(|c| c.period)
    };

    // 4. Algorithm precedence: Env > Config File
    let algorithm = if let Ok(a_env) = std::env::var("TFA_ALGORITHM") {
        Some(parse_algorithm_str(&a_env)?)
    } else if let Some(a_cfg) = config_file.as_ref().and_then(|c| c.algorithm.as_ref()) {
        Some(parse_algorithm_str(a_cfg)?)
    } else {
        None
    };

    // 5. Auto-copy precedence: Env > Config File > Default (false)
    let auto_copy = if let Ok(ac_env) = std::env::var("TFA_AUTO_COPY") {
        match ac_env.to_lowercase().as_str() {
            "1" | "true" | "yes" => true,
            "0" | "false" | "no" => false,
            other => anyhow::bail!("Invalid boolean for TFA_AUTO_COPY: '{other}'"),
        }
    } else {
        config_file
            .as_ref()
            .and_then(|c| c.auto_copy)
            .unwrap_or_default()
    };

    // 6. Light precedence: Env > Config File > Default (false)
    let light = if let Ok(l_env) = std::env::var("TFA_LIGHT") {
        match l_env.to_lowercase().as_str() {
            "1" | "true" | "yes" => true,
            "0" | "false" | "no" => false,
            other => anyhow::bail!("Invalid boolean for TFA_LIGHT: '{other}'"),
        }
    } else {
        config_file
            .as_ref()
            .and_then(|c| c.light)
            .unwrap_or_default()
    };

    // 7. Password protection precedence: Env > Config File > Default (false)
    let password_enabled = if let Ok(p_env) = std::env::var("TFA_PASSWORD_ENABLED") {
        match p_env.to_lowercase().as_str() {
            "1" | "true" | "yes" => true,
            "0" | "false" | "no" => false,
            other => anyhow::bail!("Invalid boolean for TFA_PASSWORD_ENABLED: '{other}'"),
        }
    } else {
        config_file
            .as_ref()
            .map(|c| c.is_password_enabled())
            .unwrap_or(false)
    };

    // 8. Password timeout precedence: Env > Config File > Default (300)
    let password_timeout = if let Ok(pt_env) = std::env::var("TFA_PASSWORD_TIMEOUT") {
        pt_env
            .parse::<u64>()
            .context("Invalid TFA_PASSWORD_TIMEOUT value")?
    } else {
        config_file
            .as_ref()
            .map(|c| c.password_timeout())
            .unwrap_or(ConfigFile::DEFAULT_PASSWORD_TIMEOUT)
    };

    // 9. Clipboard timeout precedence: TFA_CLIPBOARD_CLEAR / TFA_CLIPBOARD_TIMEOUT > Config File > Default (None)
    let cfg_cb_timeout = config_file
        .as_ref()
        .and_then(|c| c.effective_clipboard_timeout());
    let mut clipboard_timeout = if let Ok(ct_env) = std::env::var("TFA_CLIPBOARD_TIMEOUT") {
        parse_clipboard_timeout_str(&ct_env, cfg_cb_timeout)?
    } else {
        cfg_cb_timeout
    };
    if let Ok(cc_env) = std::env::var("TFA_CLIPBOARD_CLEAR") {
        match cc_env.trim().to_ascii_lowercase().as_str() {
            "0" | "false" | "no" | "off" | "disable" | "disabled" => {
                clipboard_timeout = None;
            }
            "1" | "true" | "yes" | "on" | "enable" | "enabled" => {
                if clipboard_timeout.is_none() {
                    clipboard_timeout = Some(ConfigFile::DEFAULT_CLIPBOARD_TIMEOUT);
                }
            }
            other => anyhow::bail!("Invalid boolean for TFA_CLIPBOARD_CLEAR: '{other}'"),
        }
    }

    // 10. GPG key fingerprint precedence: Env > Config File
    let gpg_fingerprint = std::env::var("TFA_GPG_FINGERPRINT")
        .or_else(|_| std::env::var("TFA_GPG_RECIPIENT"))
        .or_else(|_| std::env::var("TFA_GPG_KEY"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            config_file
                .as_ref()
                .and_then(|c| c.gpg_fingerprint.as_ref())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });

    // Default command precedence: Env > Config File > Default ("list")
    let default_command = if let Ok(cmd_env) = std::env::var("TFA_DEFAULT_COMMAND") {
        if !cmd_env.trim().is_empty() {
            cmd_env.trim().to_lowercase()
        } else {
            "list".to_string()
        }
    } else if let Some(cmd_cfg) = config_file
        .as_ref()
        .and_then(|c| c.default_command.as_ref())
    {
        cmd_cfg.trim().to_lowercase()
    } else {
        "list".to_string()
    };

    // Rename separator precedence: Env > Config File > Default ("-")
    let rename_separator = if let Ok(s_env) = std::env::var("TFA_RENAME_SEPARATOR") {
        if !s_env.is_empty() {
            s_env
        } else {
            "-".to_string()
        }
    } else if let Some(s_cfg) = config_file
        .as_ref()
        .and_then(|c| c.rename_separator.as_ref())
    {
        if !s_cfg.is_empty() {
            s_cfg.clone()
        } else {
            "-".to_string()
        }
    } else {
        "-".to_string()
    };

    // Age recipients precedence: TFA_AGE_RECIPIENTS > Config File
    let age_recipients = if let Ok(recs_env) = std::env::var("TFA_AGE_RECIPIENTS") {
        let recs: Vec<String> = recs_env
            .split([',', '\n'])
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        if !recs.is_empty() {
            Some(recs)
        } else {
            None
        }
    } else {
        config_file
            .as_ref()
            .and_then(|c| c.effective_age_recipients())
    };

    // GPG binary precedence: TFA_GPG_BIN > Config File > Default ("gpg")
    let gpg_bin = std::env::var("TFA_GPG_BIN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            config_file
                .as_ref()
                .and_then(|c| c.gpg_bin.as_ref())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "gpg".to_string());

    // Web dashboard bind host precedence: TFA_WEB_HOST > Config File > Default ("127.0.0.1")
    let web_host = std::env::var("TFA_WEB_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| config_file.as_ref().and_then(|c| c.effective_web_host()))
        .unwrap_or_else(|| crate::web::DEFAULT_WEB_HOST.to_string());

    // Web dashboard port precedence: TFA_WEB_PORT > Config File > Default (4420)
    let web_port = if let Ok(p_env) = std::env::var("TFA_WEB_PORT") {
        let trimmed = p_env.trim();
        if trimmed.is_empty() {
            config_file
                .as_ref()
                .and_then(|c| c.effective_web_port())
                .unwrap_or(crate::web::DEFAULT_WEB_PORT)
        } else {
            trimmed
                .parse::<u16>()
                .context("Invalid TFA_WEB_PORT value")?
        }
    } else {
        config_file
            .as_ref()
            .and_then(|c| c.effective_web_port())
            .unwrap_or(crate::web::DEFAULT_WEB_PORT)
    };

    // Web dashboard all-namespaces default precedence: TFA_WEB_ALL_NAMESPACES > Config File > Default (false)
    let web_all_namespaces = if let Ok(wa_env) = std::env::var("TFA_WEB_ALL_NAMESPACES") {
        match wa_env.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" => true,
            "0" | "false" | "no" => false,
            other => anyhow::bail!("Invalid boolean for TFA_WEB_ALL_NAMESPACES: '{other}'"),
        }
    } else {
        config_file
            .as_ref()
            .map(|c| c.effective_web_all_namespaces())
            .unwrap_or(false)
    };

    // NTP server precedence: TFA_NTP_SERVER > Config File > None
    let ntp_server = std::env::var("TFA_NTP_SERVER")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            config_file
                .as_ref()
                .and_then(|c| c.ntp_server.as_ref())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });

    Ok((
        ResolvedConfig {
            storage,
            clipboard,
            clip_command,
            namespace,
            default_command,
            digits,
            period,
            algorithm,
            auto_copy,
            light,
            password_enabled,
            password_timeout,
            clipboard_timeout,
            gpg_fingerprint,
            rename_separator,
            age_recipients,
            gpg_bin,
            web_host,
            web_port,
            web_all_namespaces,
            ntp_server,
        },
        config_file,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_format_detection() {
        assert_eq!(
            ConfigFormat::from_path(Path::new("config.toml")),
            Some(ConfigFormat::Toml)
        );
        assert_eq!(
            ConfigFormat::from_path(Path::new("config.yaml")),
            Some(ConfigFormat::Yaml)
        );
        assert_eq!(
            ConfigFormat::from_path(Path::new("config.yml")),
            Some(ConfigFormat::Yaml)
        );
        assert_eq!(
            ConfigFormat::from_path(Path::new("config.json")),
            Some(ConfigFormat::Json)
        );
        assert_eq!(ConfigFormat::from_path(Path::new("config.ini")), None);
    }

    #[test]
    fn test_parse_toml_config() {
        let content = r#"
storage = "file"
digits = 8
period = 60
algorithm = "sha256"
auto_copy = true
light = true
ssh_key = "/home/user/.ssh/id_ed25519"
gpg_fingerprint = "0C0F36434657A3EDA0556C61B1D0FD0AD678DCC3"
rename_separator = "_"
age_recipients = ["age1recA", "age1recB"]
gpg_bin = "gpg2"
"#;
        let cfg = ConfigFile::parse(content, ConfigFormat::Toml).unwrap();
        assert_eq!(cfg.storage, Some(StorageBackend::File));
        assert_eq!(cfg.digits, Some(8));
        assert_eq!(cfg.period, Some(60));
        assert_eq!(cfg.algorithm.as_deref(), Some("sha256"));
        assert_eq!(cfg.auto_copy, Some(true));
        assert_eq!(cfg.light, Some(true));
        assert_eq!(
            cfg.ssh_key,
            Some(PathBuf::from("/home/user/.ssh/id_ed25519"))
        );
        assert_eq!(
            cfg.gpg_fingerprint.as_deref(),
            Some("0C0F36434657A3EDA0556C61B1D0FD0AD678DCC3")
        );
        assert_eq!(cfg.rename_separator.as_deref(), Some("_"));
        assert_eq!(
            cfg.effective_age_recipients(),
            Some(vec!["age1recA".to_string(), "age1recB".to_string()])
        );
        assert_eq!(cfg.gpg_bin.as_deref(), Some("gpg2"));

        let content_alias =
            "separator = \".\"\nrecipients = \"age1single\"\ngpg_path = \"/bin/gpg\"\n";
        let cfg_alias = ConfigFile::parse(content_alias, ConfigFormat::Toml).unwrap();
        assert_eq!(cfg_alias.rename_separator.as_deref(), Some("."));
        assert_eq!(
            cfg_alias.effective_age_recipients(),
            Some(vec!["age1single".to_string()])
        );
        assert_eq!(cfg_alias.gpg_bin.as_deref(), Some("/bin/gpg"));
    }

    #[test]
    fn test_parse_yaml_config() {
        let content = r#"
storage: keyring
digits: 6
step: 30
algorithm: steam
auto_copy: false
light: false
rename_separator: "_"
age_recipients:
  - age1yaml
gpg_bin: gpg
"#;
        let cfg = ConfigFile::parse(content, ConfigFormat::Yaml).unwrap();
        assert_eq!(cfg.storage, Some(StorageBackend::Keyring));
        assert_eq!(cfg.digits, Some(6));
        assert_eq!(cfg.period, Some(30)); // aliased from step
        assert_eq!(cfg.algorithm.as_deref(), Some("steam"));
        assert_eq!(cfg.auto_copy, Some(false));
        assert_eq!(cfg.light, Some(false));
        assert_eq!(cfg.rename_separator.as_deref(), Some("_"));
        assert_eq!(
            cfg.effective_age_recipients(),
            Some(vec!["age1yaml".to_string()])
        );
        assert_eq!(cfg.gpg_bin.as_deref(), Some("gpg"));
    }

    #[test]
    fn test_parse_json_config() {
        let content = r#"{
    "storage": "auto",
    "digits": 7,
    "period": 45,
    "algorithm": "sha512",
    "auto_copy": true,
    "light": false,
    "rename_separator": "_",
    "age_recipients": ["age1json"],
    "gpg_bin": "gpg"
}"#;
        let cfg = ConfigFile::parse(content, ConfigFormat::Json).unwrap();
        assert_eq!(cfg.storage, Some(StorageBackend::Auto));
        assert_eq!(cfg.digits, Some(7));
        assert_eq!(cfg.period, Some(45));
        assert_eq!(cfg.algorithm.as_deref(), Some("sha512"));
        assert_eq!(cfg.rename_separator.as_deref(), Some("_"));
        assert_eq!(cfg.auto_copy, Some(true));
        assert_eq!(cfg.light, Some(false));
        assert_eq!(
            cfg.effective_age_recipients(),
            Some(vec!["age1json".to_string()])
        );
        assert_eq!(cfg.gpg_bin.as_deref(), Some("gpg"));
    }

    #[test]
    fn test_resolve_precedence_cli_over_env_over_file() {
        let _guard = TEST_CONFIG_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        std::env::remove_var("TFA_STORAGE");
        let dir = tempfile::tempdir().unwrap();
        let config_file_path = dir.path().join("config.toml");
        fs::write(
            &config_file_path,
            r#"
storage = "keyring"
clip_command = "wl-copy"
default_namespace = "work"
digits = 8
period = 60
auto_copy = false
"#,
        )
        .unwrap();

        // 1. File loaded only
        let (resolved, _) =
            resolve_configuration(Some(&config_file_path), None, None, None, None).unwrap();
        assert_eq!(resolved.storage, StorageBackend::Keyring);
        assert_eq!(resolved.clip_command.as_deref(), Some("wl-copy"));
        assert_eq!(resolved.namespace, "work");
        assert_eq!(resolved.digits, Some(8));
        assert_eq!(resolved.period, Some(60));
        assert!(!resolved.auto_copy);

        // 2. CLI overrides file
        let (resolved_cli, _) = resolve_configuration(
            Some(&config_file_path),
            Some(StorageBackend::File),
            None,
            Some("xclip".to_string()),
            Some("personal".to_string()),
        )
        .unwrap();
        assert_eq!(resolved_cli.storage, StorageBackend::File);
        assert_eq!(resolved_cli.clip_command.as_deref(), Some("xclip"));
        assert_eq!(resolved_cli.namespace, "personal");
    }

    #[test]
    fn test_hierarchical_precedence_full_chain() {
        let _guard = TEST_CONFIG_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        // Test hierarchy: CLI > ENV > FILE > DEFAULT
        // We will isolate by temporary environment variables
        let dir = tempfile::tempdir().unwrap();
        let config_file_path = dir.path().join("config.json");
        fs::write(
            &config_file_path,
            r#"{
                "storage": "file",
                "clipboard": "system",
                "clip_command": "xsel",
                "default_namespace": "home",
                "digits": 6,
                "period": 30,
                "algorithm": "sha1",
                "auto_copy": false,
                "light": false,
                "gpg_recipient": "FILE_GPG_KEY"
            }"#,
        )
        .unwrap();

        // Level 3: Config file only (no env, no CLI)
        let (res_file, _) =
            resolve_configuration(Some(&config_file_path), None, None, None, None).unwrap();
        assert_eq!(res_file.storage, StorageBackend::File);
        assert_eq!(res_file.clipboard, ClipboardProvider::System);
        assert_eq!(res_file.clip_command.as_deref(), Some("xsel"));
        assert_eq!(res_file.namespace, "home");
        assert_eq!(res_file.digits, Some(6));
        assert_eq!(res_file.period, Some(30));
        assert_eq!(res_file.algorithm, Some(totp_rs::Algorithm::SHA1));
        assert!(!res_file.auto_copy);
        assert!(!res_file.light);
        assert_eq!(res_file.gpg_fingerprint.as_deref(), Some("FILE_GPG_KEY"));

        // Level 2: Environment variables override Config file
        std::env::set_var("TFA_STORAGE", "keyring");
        std::env::set_var("TFA_CLIPBOARD", "osc52");
        std::env::set_var("TFA_CLIP_COMMAND", "pbcopy");
        std::env::set_var("TFA_NAMESPACE", "ops");
        std::env::set_var("TFA_DIGITS", "8");
        std::env::set_var("TFA_PERIOD", "60");
        std::env::set_var("TFA_ALGORITHM", "sha256");
        std::env::set_var("TFA_AUTO_COPY", "true");
        std::env::set_var("TFA_LIGHT", "true");
        std::env::set_var("TFA_GPG_FINGERPRINT", "ENV_GPG_KEY");

        let (res_env, _) =
            resolve_configuration(Some(&config_file_path), None, None, None, None).unwrap();
        assert_eq!(res_env.storage, StorageBackend::Keyring);
        assert_eq!(res_env.clipboard, ClipboardProvider::Osc52);
        assert_eq!(res_env.clip_command.as_deref(), Some("pbcopy"));
        assert_eq!(res_env.namespace, "ops");
        assert_eq!(res_env.digits, Some(8));
        assert_eq!(res_env.period, Some(60));
        assert_eq!(res_env.algorithm, Some(totp_rs::Algorithm::SHA256));
        assert!(res_env.auto_copy);
        assert!(res_env.light);
        assert_eq!(res_env.gpg_fingerprint.as_deref(), Some("ENV_GPG_KEY"));

        // Level 1: CLI arguments override Environment variables
        let (res_cli, _) = resolve_configuration(
            Some(&config_file_path),
            Some(StorageBackend::File),
            Some(ClipboardProvider::System),
            Some("custom-pipe".to_string()),
            Some("dev".to_string()),
        )
        .unwrap();
        assert_eq!(res_cli.storage, StorageBackend::File);
        assert_eq!(res_cli.clipboard, ClipboardProvider::System);
        assert_eq!(res_cli.clip_command.as_deref(), Some("custom-pipe"));
        assert_eq!(res_cli.namespace, "dev");

        // Clean up environment variables
        std::env::remove_var("TFA_STORAGE");
        std::env::remove_var("TFA_CLIPBOARD");
        std::env::remove_var("TFA_CLIP_COMMAND");
        std::env::remove_var("TFA_NAMESPACE");
        std::env::remove_var("TFA_DIGITS");
        std::env::remove_var("TFA_PERIOD");
        std::env::remove_var("TFA_ALGORITHM");
        std::env::remove_var("TFA_AUTO_COPY");
        std::env::remove_var("TFA_LIGHT");
        std::env::remove_var("TFA_GPG_FINGERPRINT");
    }

    #[test]
    fn test_set_default_namespace_persists_to_file() {
        let dir = tempfile::tempdir().unwrap();
        let config_file_path = dir.path().join("config.toml");

        let saved_path =
            ConfigFile::set_default_namespace_in_file(Some(&config_file_path), "production")
                .unwrap();
        assert_eq!(saved_path, config_file_path);

        let reloaded = ConfigFile::load_from_path(&config_file_path).unwrap();
        assert_eq!(reloaded.default_namespace.as_deref(), Some("production"));
    }

    #[test]
    fn test_parse_password_config_options() {
        // 1. Boolean format: password = true
        let toml_bool = "password = true\npassword_timeout = 600\n";
        let cfg = ConfigFile::parse(toml_bool, ConfigFormat::Toml).unwrap();
        assert!(cfg.is_password_enabled());
        assert_eq!(cfg.password_timeout(), 600);

        // 2. Table format: [password] enabled = true, timeout = 120
        let toml_table = "[password]\nenabled = true\ntimeout = 120\n";
        let cfg2 = ConfigFile::parse(toml_table, ConfigFormat::Toml).unwrap();
        assert!(cfg2.is_password_enabled());
        assert_eq!(cfg2.password_timeout(), 120);

        // 3. Disabled format
        let toml_disabled = "password = false\n";
        let cfg3 = ConfigFile::parse(toml_disabled, ConfigFormat::Toml).unwrap();
        assert!(!cfg3.is_password_enabled());
        assert_eq!(
            cfg3.password_timeout(),
            ConfigFile::DEFAULT_PASSWORD_TIMEOUT
        );

        // 4. YAML nested format
        let yaml_nested = "password:\n  enabled: true\n  timeout: 120\n";
        let cfg4 = ConfigFile::parse(yaml_nested, ConfigFormat::Yaml).unwrap();
        assert!(cfg4.is_password_enabled());
        assert_eq!(cfg4.password_timeout(), 120);
    }

    #[test]
    fn test_set_password_config_persists_to_file() {
        let dir = tempfile::tempdir().unwrap();
        let config_file_path = dir.path().join("config.toml");

        let saved =
            ConfigFile::set_password_config_in_file(Some(&config_file_path), true, Some(450))
                .unwrap();
        assert_eq!(saved, config_file_path);

        let reloaded = ConfigFile::load_from_path(&config_file_path).unwrap();
        assert!(reloaded.is_password_enabled());
        assert_eq!(reloaded.password_timeout(), 450);

        // Disable password
        ConfigFile::set_password_config_in_file(Some(&config_file_path), false, None).unwrap();
        let reloaded_disabled = ConfigFile::load_from_path(&config_file_path).unwrap();
        assert!(!reloaded_disabled.is_password_enabled());
    }

    static TEST_CONFIG_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn test_config_unsupported_format_errors() {
        let dir = tempfile::tempdir().unwrap();
        let bad_path = dir.path().join("config.unknown");
        fs::write(&bad_path, "foo = bar").unwrap();

        assert!(ConfigFile::load_from_path(&bad_path).is_err());
        assert!(ConfigFile::default().save_to_path(&bad_path).is_err());
    }

    #[test]
    fn test_config_save_and_reload_yaml_and_json() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ConfigFile {
            default_namespace: Some("my_ns".to_string()),
            digits: Some(8),
            ..Default::default()
        };

        // Save & reload YAML
        let yaml_path = dir.path().join("config.yaml");
        cfg.save_to_path(&yaml_path).unwrap();
        let reloaded_yaml = ConfigFile::load_from_path(&yaml_path).unwrap();
        assert_eq!(reloaded_yaml.default_namespace.as_deref(), Some("my_ns"));
        assert_eq!(reloaded_yaml.digits, Some(8));

        // Save & reload JSON
        let json_path = dir.path().join("config.json");
        cfg.save_to_path(&json_path).unwrap();
        let reloaded_json = ConfigFile::load_from_path(&json_path).unwrap();
        assert_eq!(reloaded_json.default_namespace.as_deref(), Some("my_ns"));
        assert_eq!(reloaded_json.digits, Some(8));
    }

    #[test]
    fn test_resolved_config_default_and_algorithms() {
        let def = ResolvedConfig::default();
        assert_eq!(def.storage, StorageBackend::Auto);
        assert_eq!(def.clipboard, ClipboardProvider::System);
        assert_eq!(def.namespace, "default");
        assert_eq!(def.password_timeout, ConfigFile::DEFAULT_PASSWORD_TIMEOUT);
        assert_eq!(def.rename_separator, "-");

        assert_eq!(
            parse_algorithm_str("sha1").unwrap(),
            totp_rs::Algorithm::SHA1
        );
        assert_eq!(
            parse_algorithm_str("sha256").unwrap(),
            totp_rs::Algorithm::SHA256
        );
        assert_eq!(
            parse_algorithm_str("sha512").unwrap(),
            totp_rs::Algorithm::SHA512
        );
        assert_eq!(
            parse_algorithm_str("steam").unwrap(),
            totp_rs::Algorithm::Steam
        );
        assert!(parse_algorithm_str("invalid_algo").is_err());
    }

    #[test]
    fn test_resolve_configuration_env_edge_cases() {
        let _guard = TEST_CONFIG_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();

        // 1. Invalid storage
        std::env::set_var("TFA_STORAGE", "invalid_storage");
        assert!(resolve_configuration(None, None, None, None, None).is_err());
        std::env::set_var("TFA_STORAGE", "file");
        let (res_storage, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert_eq!(res_storage.storage, StorageBackend::File);
        std::env::remove_var("TFA_STORAGE");

        // 2. Invalid clipboard
        std::env::set_var("TFA_CLIPBOARD", "invalid_cb");
        assert!(resolve_configuration(None, None, None, None, None).is_err());
        std::env::remove_var("TFA_CLIPBOARD");

        // 3. Auto-copy false and invalid
        std::env::set_var("TFA_AUTO_COPY", "false");
        let (res_ac, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert!(!res_ac.auto_copy);
        std::env::set_var("TFA_AUTO_COPY", "not_a_bool");
        assert!(resolve_configuration(None, None, None, None, None).is_err());
        std::env::remove_var("TFA_AUTO_COPY");

        // 4. Light false and invalid
        std::env::set_var("TFA_LIGHT", "0");
        let (res_light, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert!(!res_light.light);
        std::env::set_var("TFA_LIGHT", "invalid");
        assert!(resolve_configuration(None, None, None, None, None).is_err());
        std::env::remove_var("TFA_LIGHT");

        // 5. Password enabled and invalid
        std::env::set_var("TFA_PASSWORD_ENABLED", "1");
        let (res_pw, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert!(res_pw.password_enabled);
        std::env::set_var("TFA_PASSWORD_ENABLED", "0");
        let (res_pw0, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert!(!res_pw0.password_enabled);
        std::env::set_var("TFA_PASSWORD_ENABLED", "invalid");
        assert!(resolve_configuration(None, None, None, None, None).is_err());
        std::env::remove_var("TFA_PASSWORD_ENABLED");

        // 6. Password timeout
        std::env::set_var("TFA_PASSWORD_TIMEOUT", "450");
        let (res_pt, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert_eq!(res_pt.password_timeout, 450);
        std::env::set_var("TFA_PASSWORD_TIMEOUT", "invalid_num");
        assert!(resolve_configuration(None, None, None, None, None).is_err());
        std::env::remove_var("TFA_PASSWORD_TIMEOUT");

        // 7. TFA_STEP
        std::env::set_var("TFA_STEP", "45");
        let (res_step, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert_eq!(res_step.period, Some(45));
        std::env::remove_var("TFA_STEP");

        // 8. Config path pointing to directory (not regular file)
        assert!(resolve_configuration(Some(dir.path()), None, None, None, None).is_err());
        std::env::set_var("TFA_CONFIG", dir.path().to_str().unwrap());
        assert!(resolve_configuration(None, None, None, None, None).is_err());
        std::env::remove_var("TFA_CONFIG");
        // 9. Rename separator precedence: Env > Config File > Default ("-")
        let (res_default, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert_eq!(res_default.rename_separator, "-");

        let dir_sep = tempfile::tempdir().unwrap();
        let cfg_sep_path = dir_sep.path().join("config.toml");
        fs::write(&cfg_sep_path, "rename_separator = \"_\"\n").unwrap();
        let (res_cfg, _) =
            resolve_configuration(Some(&cfg_sep_path), None, None, None, None).unwrap();
        assert_eq!(res_cfg.rename_separator, "_");

        std::env::set_var("TFA_RENAME_SEPARATOR", ".");
        let (res_env, _) =
            resolve_configuration(Some(&cfg_sep_path), None, None, None, None).unwrap();
        assert_eq!(res_env.rename_separator, ".");
        std::env::remove_var("TFA_RENAME_SEPARATOR");

        // 10. age_recipients precedence: Env > Config File
        let dir_rec = tempfile::tempdir().unwrap();
        let cfg_rec_path = dir_rec.path().join("config.toml");
        fs::write(
            &cfg_rec_path,
            "age_recipients = [\"age1keyA\", \"age1keyB\"]\n",
        )
        .unwrap();
        let (res_cfg_rec, _) =
            resolve_configuration(Some(&cfg_rec_path), None, None, None, None).unwrap();
        assert_eq!(
            res_cfg_rec.age_recipients.as_deref(),
            Some(&["age1keyA".to_string(), "age1keyB".to_string()][..])
        );

        std::env::set_var("TFA_AGE_RECIPIENTS", "age1override1, age1override2");
        let (res_env_rec, _) =
            resolve_configuration(Some(&cfg_rec_path), None, None, None, None).unwrap();
        assert_eq!(
            res_env_rec.age_recipients.as_deref(),
            Some(&["age1override1".to_string(), "age1override2".to_string()][..])
        );
        std::env::remove_var("TFA_AGE_RECIPIENTS");

        // 11. gpg_bin precedence: Env > Config File > Default ("gpg")
        let (res_def_gpg, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert_eq!(res_def_gpg.gpg_bin, "gpg");

        let dir_gpg = tempfile::tempdir().unwrap();
        let cfg_gpg_path = dir_gpg.path().join("config.toml");
        fs::write(&cfg_gpg_path, "gpg_bin = \"/usr/local/bin/gpg2\"\n").unwrap();
        let (res_cfg_gpg, _) =
            resolve_configuration(Some(&cfg_gpg_path), None, None, None, None).unwrap();
        assert_eq!(res_cfg_gpg.gpg_bin, "/usr/local/bin/gpg2");

        std::env::set_var("TFA_GPG_BIN", "gpg-custom");
        let (res_env_gpg, _) =
            resolve_configuration(Some(&cfg_gpg_path), None, None, None, None).unwrap();
        assert_eq!(res_env_gpg.gpg_bin, "gpg-custom");
        std::env::remove_var("TFA_GPG_BIN");
    }

    #[test]
    fn test_set_default_namespace_no_path_creates_default() {
        let _guard = TEST_CONFIG_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_CONFIG_HOME", dir.path().to_str().unwrap());

        let saved_path = ConfigFile::set_default_namespace_in_file(None, "new_default").unwrap();
        assert!(saved_path.is_file());
        let reloaded = ConfigFile::load_from_path(&saved_path).unwrap();
        assert_eq!(reloaded.default_namespace.as_deref(), Some("new_default"));

        std::env::remove_var("XDG_CONFIG_HOME");
    }

    #[test]
    fn test_set_password_config_no_path_creates_default() {
        let _guard = TEST_CONFIG_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_CONFIG_HOME", dir.path().to_str().unwrap());

        let saved_path = ConfigFile::set_password_config_in_file(None, true, Some(180)).unwrap();
        assert!(saved_path.is_file());
        let reloaded = ConfigFile::load_from_path(&saved_path).unwrap();
        assert!(reloaded.is_password_enabled());
        assert_eq!(reloaded.password_timeout(), 180);

        std::env::remove_var("XDG_CONFIG_HOME");
    }

    #[test]
    fn test_clipboard_timeout_config_and_env_resolution() {
        let _guard = TEST_CONFIG_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_CONFIG_HOME", dir.path().to_str().unwrap());
        std::env::remove_var("TFA_CLIPBOARD_TIMEOUT");
        std::env::remove_var("TFA_CLIPBOARD_CLEAR");

        // 1. Default is None (disabled)
        let (res_default, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert_eq!(res_default.clipboard_timeout, None);

        // 2. Integer seconds in TOML enables timeout
        let cfg_num = ConfigFile::parse("clipboard_timeout = 20\n", ConfigFormat::Toml).unwrap();
        assert_eq!(cfg_num.effective_clipboard_timeout(), Some(20));

        // 3. Zero or false disables timeout
        let cfg_zero = ConfigFile::parse("clipboard_timeout = 0\n", ConfigFormat::Toml).unwrap();
        assert_eq!(cfg_zero.effective_clipboard_timeout(), None);
        let cfg_false =
            ConfigFile::parse("clipboard_timeout = false\n", ConfigFormat::Toml).unwrap();
        assert_eq!(cfg_false.effective_clipboard_timeout(), None);

        // 4. Boolean true uses DEFAULT_CLIPBOARD_TIMEOUT (30s)
        let cfg_true = ConfigFile::parse("clipboard_timeout = true\n", ConfigFormat::Toml).unwrap();
        assert_eq!(
            cfg_true.effective_clipboard_timeout(),
            Some(ConfigFile::DEFAULT_CLIPBOARD_TIMEOUT)
        );

        // 5. Nested table [clipboard_timeout] enabled = true / false
        let cfg_table_on = ConfigFile::parse(
            "[clipboard_timeout]\nenabled = true\ntimeout = 45\n",
            ConfigFormat::Toml,
        )
        .unwrap();
        assert_eq!(cfg_table_on.effective_clipboard_timeout(), Some(45));

        let cfg_table_off = ConfigFile::parse(
            "[clipboard_timeout]\nenabled = false\ntimeout = 45\n",
            ConfigFormat::Toml,
        )
        .unwrap();
        assert_eq!(cfg_table_off.effective_clipboard_timeout(), None);

        // 6. Flat clipboard_clear = false disables even when clipboard_timeout = 20
        let cfg_clear_off = ConfigFile::parse(
            "clipboard_clear = false\nclipboard_timeout = 20\n",
            ConfigFormat::Toml,
        )
        .unwrap();
        assert_eq!(cfg_clear_off.effective_clipboard_timeout(), None);

        // 7. Environment variables TFA_CLIPBOARD_TIMEOUT and TFA_CLIPBOARD_CLEAR
        std::env::set_var("TFA_CLIPBOARD_TIMEOUT", "15");
        let (res_env15, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert_eq!(res_env15.clipboard_timeout, Some(15));

        std::env::set_var("TFA_CLIPBOARD_CLEAR", "false");
        let (res_env_off, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert_eq!(res_env_off.clipboard_timeout, None);
        std::env::remove_var("TFA_CLIPBOARD_CLEAR");

        std::env::set_var("TFA_CLIPBOARD_TIMEOUT", "false");
        let (res_env_false, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert_eq!(res_env_false.clipboard_timeout, None);

        std::env::set_var("TFA_CLIPBOARD_TIMEOUT", "true");
        let (res_env_true, _) = resolve_configuration(None, None, None, None, None).unwrap();
        assert_eq!(
            res_env_true.clipboard_timeout,
            Some(ConfigFile::DEFAULT_CLIPBOARD_TIMEOUT)
        );

        std::env::remove_var("TFA_CLIPBOARD_TIMEOUT");
        std::env::remove_var("XDG_CONFIG_HOME");
    }

    #[test]
    fn test_example_config_file_validity() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let example_path = manifest_dir.join("assets/config.example.toml");
        assert!(
            example_path.is_file(),
            "assets/config.example.toml must exist"
        );

        // 1. Fully commented example file must load and parse cleanly into default ConfigFile
        let raw_cfg = ConfigFile::load_from_path(&example_path)
            .expect("assets/config.example.toml must parse without errors as-is");
        assert_eq!(
            raw_cfg,
            ConfigFile::default(),
            "Commented-out example config should deserialize to empty/default ConfigFile"
        );

        // 2. Uncomment all primary settings and verify they deserialize into valid ConfigFile
        let content =
            std::fs::read_to_string(&example_path).expect("failed to read example config");
        let mut uncommented_lines = Vec::new();
        for line in content.lines() {
            if let Some(rest) = line.strip_prefix("# ") {
                if !rest.starts_with(' ') && !rest.starts_with('#') {
                    if let Some((key, _val)) = rest.split_once('=') {
                        let k = key.trim();
                        if !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
                            uncommented_lines.push(rest.trim());
                        }
                    }
                }
            }
        }
        let uncommented_toml = uncommented_lines.join("\n");
        let parsed_uncommented = ConfigFile::parse(&uncommented_toml, ConfigFormat::Toml).expect(
            "uncommented settings from assets/config.example.toml must parse as valid TOML",
        );

        // Verify key fields are present
        assert_eq!(parsed_uncommented.storage, Some(StorageBackend::Auto));
        assert_eq!(
            parsed_uncommented.clipboard,
            Some(ClipboardProvider::System)
        );
        assert!(parsed_uncommented.clip_command.is_some());
        assert_eq!(parsed_uncommented.clipboard_clear, Some(false));
        assert!(parsed_uncommented.clipboard_timeout.is_some());
        assert_eq!(
            parsed_uncommented.default_namespace.as_deref(),
            Some("default")
        );
        assert_eq!(parsed_uncommented.default_command.as_deref(), Some("list"));
        assert_eq!(parsed_uncommented.digits, Some(6));
        assert_eq!(parsed_uncommented.period, Some(30));
        assert_eq!(parsed_uncommented.algorithm.as_deref(), Some("sha1"));
        assert_eq!(parsed_uncommented.auto_copy, Some(false));
        assert_eq!(parsed_uncommented.light, Some(false));
        assert!(parsed_uncommented.password.is_some());
        assert_eq!(parsed_uncommented.password_timeout, Some(300));
        assert!(parsed_uncommented.age_key.is_some());
        assert!(parsed_uncommented.ssh_key.is_some());
        assert!(parsed_uncommented.gpg_fingerprint.is_some());
        assert!(parsed_uncommented.effective_age_recipients().is_some());
        assert_eq!(parsed_uncommented.gpg_bin.as_deref(), Some("gpg"));
        assert_eq!(parsed_uncommented.rename_separator.as_deref(), Some("-"));
        assert_eq!(parsed_uncommented.web_host.as_deref(), Some("127.0.0.1"));
        assert_eq!(parsed_uncommented.web_port, Some(4420));
        assert_eq!(parsed_uncommented.web_all_namespaces, Some(false));
        assert_eq!(
            parsed_uncommented.ntp_server.as_deref(),
            Some("pool.ntp.org")
        );

        // 3. Verify nested table alternative syntax parses cleanly into ConfigFile
        let in_nested_section = content
            .split("# Nested Table Syntax Alternative")
            .nth(1)
            .expect("nested syntax section should exist");
        let mut nested_lines = Vec::new();
        for line in in_nested_section.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix('#') {
                let rest_trimmed = rest.trim();
                if rest_trimmed.starts_with('[') || rest_trimmed.contains('=') {
                    nested_lines.push(rest_trimmed);
                }
            }
        }
        assert!(
            !nested_lines.is_empty(),
            "nested table syntax alternative should have settings"
        );
        let nested_toml = nested_lines.join("\n");
        let parsed_nested = ConfigFile::parse(&nested_toml, ConfigFormat::Toml)
            .expect("nested alternative table examples must parse as valid TOML");
        assert!(parsed_nested.password.is_some());
        assert!(parsed_nested.clipboard_timeout.is_some());
        assert_eq!(
            parsed_nested.effective_web_host().as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(parsed_nested.effective_web_port(), Some(4420));
        assert_eq!(
            parsed_nested.web.as_ref().and_then(|w| w.all_namespaces),
            Some(false)
        );
        assert!(!parsed_nested.effective_web_all_namespaces());
    }

    #[test]
    fn test_web_config_parsing_flat_and_nested() {
        // Flat TOML with web_bind alias
        let flat_toml = r#"
            web_bind = "0.0.0.0"
            web_port = 8080
            web_all_namespaces = true
            ntp_server = "time.internal"
        "#;
        let cfg = ConfigFile::parse(flat_toml, ConfigFormat::Toml).unwrap();
        assert_eq!(cfg.effective_web_host().as_deref(), Some("0.0.0.0"));
        assert_eq!(cfg.effective_web_port(), Some(8080));
        assert!(cfg.effective_web_all_namespaces());
        assert_eq!(cfg.ntp_server.as_deref(), Some("time.internal"));

        // Nested TOML with [web] table and bind alias
        let nested_toml = r#"
            [web]
            bind = "192.168.1.10"
            port = 9090
            all_namespaces = true
        "#;
        let cfg = ConfigFile::parse(nested_toml, ConfigFormat::Toml).unwrap();
        assert_eq!(cfg.effective_web_host().as_deref(), Some("192.168.1.10"));
        assert_eq!(cfg.effective_web_port(), Some(9090));
        assert!(cfg.effective_web_all_namespaces());

        // Flat and nested YAML
        let flat_yaml =
            "web_host: 0.0.0.0\nweb_port: 7070\nweb_all_namespaces: true\nntp_server: ntp.local\n";
        let cfg = ConfigFile::parse(flat_yaml, ConfigFormat::Yaml).unwrap();
        assert_eq!(cfg.effective_web_host().as_deref(), Some("0.0.0.0"));
        assert_eq!(cfg.effective_web_port(), Some(7070));
        assert!(cfg.effective_web_all_namespaces());
        assert_eq!(cfg.ntp_server.as_deref(), Some("ntp.local"));

        let nested_yaml = "web:\n  host: 10.0.0.5\n  port: 7171\n  all_namespaces: true\n";
        let cfg = ConfigFile::parse(nested_yaml, ConfigFormat::Yaml).unwrap();
        assert_eq!(cfg.effective_web_host().as_deref(), Some("10.0.0.5"));
        assert_eq!(cfg.effective_web_port(), Some(7171));
        assert!(cfg.effective_web_all_namespaces());

        // Flat and nested JSON
        let flat_json = r#"{"web_host":"0.0.0.0","web_port":6060,"web_all_namespaces":true,"ntp_server":"time.cloudflare.com"}"#;
        let cfg = ConfigFile::parse(flat_json, ConfigFormat::Json).unwrap();
        assert_eq!(cfg.effective_web_host().as_deref(), Some("0.0.0.0"));
        assert_eq!(cfg.effective_web_port(), Some(6060));
        assert!(cfg.effective_web_all_namespaces());
        assert_eq!(cfg.ntp_server.as_deref(), Some("time.cloudflare.com"));

        let nested_json = r#"{"web":{"host":"127.0.0.1","port":6161,"all_namespaces":false}}"#;
        let cfg = ConfigFile::parse(nested_json, ConfigFormat::Json).unwrap();
        assert_eq!(cfg.effective_web_host().as_deref(), Some("127.0.0.1"));
        assert_eq!(cfg.effective_web_port(), Some(6161));
        assert!(!cfg.effective_web_all_namespaces());
    }

    #[test]
    fn test_web_config_resolution_and_env_precedence() {
        let _guard = TEST_CONFIG_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let prev_host = std::env::var_os("TFA_WEB_HOST");
        let prev_port = std::env::var_os("TFA_WEB_PORT");
        let prev_all = std::env::var_os("TFA_WEB_ALL_NAMESPACES");
        let prev_ntp = std::env::var_os("TFA_NTP_SERVER");

        let temp_dir = tempfile::tempdir().unwrap();
        let cfg_path = temp_dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "web_host = \"0.0.0.0\"\nweb_port = 8080\nweb_all_namespaces = true\nntp_server = \"ntp.internal\"\n",
        )
        .unwrap();

        std::env::remove_var("TFA_WEB_HOST");
        std::env::remove_var("TFA_WEB_PORT");
        std::env::remove_var("TFA_WEB_ALL_NAMESPACES");
        std::env::remove_var("TFA_NTP_SERVER");

        let (resolved, _) = resolve_configuration(Some(&cfg_path), None, None, None, None).unwrap();
        assert_eq!(resolved.web_host, "0.0.0.0");
        assert_eq!(resolved.web_port, 8080);
        assert!(resolved.web_all_namespaces);
        assert_eq!(resolved.ntp_server.as_deref(), Some("ntp.internal"));

        std::env::set_var("TFA_WEB_HOST", "192.168.1.25");
        std::env::set_var("TFA_WEB_PORT", "9090");
        std::env::set_var("TFA_WEB_ALL_NAMESPACES", "false");
        std::env::set_var("TFA_NTP_SERVER", "time.google.com");
        let (resolved_env, _) =
            resolve_configuration(Some(&cfg_path), None, None, None, None).unwrap();
        assert_eq!(resolved_env.web_host, "192.168.1.25");
        assert_eq!(resolved_env.web_port, 9090);
        assert!(!resolved_env.web_all_namespaces);
        assert_eq!(resolved_env.ntp_server.as_deref(), Some("time.google.com"));

        std::env::set_var("TFA_WEB_PORT", "not_a_port");
        let err = resolve_configuration(Some(&cfg_path), None, None, None, None).unwrap_err();
        assert!(err.to_string().contains("Invalid TFA_WEB_PORT value"));
        std::env::set_var("TFA_WEB_PORT", "9090");

        std::env::set_var("TFA_WEB_ALL_NAMESPACES", "maybe");
        let err_bool = resolve_configuration(Some(&cfg_path), None, None, None, None).unwrap_err();
        assert!(err_bool
            .to_string()
            .contains("Invalid boolean for TFA_WEB_ALL_NAMESPACES"));

        match prev_host {
            Some(v) => std::env::set_var("TFA_WEB_HOST", v),
            None => std::env::remove_var("TFA_WEB_HOST"),
        }
        match prev_port {
            Some(v) => std::env::set_var("TFA_WEB_PORT", v),
            None => std::env::remove_var("TFA_WEB_PORT"),
        }
        match prev_all {
            Some(v) => std::env::set_var("TFA_WEB_ALL_NAMESPACES", v),
            None => std::env::remove_var("TFA_WEB_ALL_NAMESPACES"),
        }
        match prev_ntp {
            Some(v) => std::env::set_var("TFA_NTP_SERVER", v),
            None => std::env::remove_var("TFA_NTP_SERVER"),
        }
    }
}
