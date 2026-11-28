//! Accounts in `~/.config/nezufumi/accounts.toml`. No secrets here: passwords live in the
//! Secret Service (`secret.rs`).

use std::path::PathBuf;

use melib::AccountSettings;
use melib::smtp::SmtpServerConf;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    #[default]
    Tls,
    StartTls,
    None,
}

impl Security {
    pub const ALL: [Security; 3] = [Security::Tls, Security::StartTls, Security::None];
    pub fn label(self) -> &'static str {
        match self {
            Security::Tls => "SSL/TLS",
            Security::StartTls => "STARTTLS",
            Security::None => "None (unsafe)",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Imap,
    /// A local Maildir folder (used by the tests, also handy for local mail).
    Maildir,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Account {
    /// Stable slug: keys the keyring entry and the engine state. Never shown.
    pub id: String,
    /// Shown in the sidebar ("Gmail", "Work").
    pub name: String,
    pub kind: Kind,
    /// "Your Name" in the From header.
    pub display_name: String,
    pub email: String,
    pub username: String,
    pub imap_host: String,
    pub imap_port: u16,
    pub imap_security: Security,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_security: Security,
    pub maildir_path: String,
    pub signature: String,
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct File {
    #[serde(default, rename = "account")]
    accounts: Vec<Account>,
}

pub struct Preset {
    pub name: &'static str,
    pub imap: (&'static str, u16, Security),
    pub smtp: (&'static str, u16, Security),
    pub note: &'static str,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        name: "Gmail",
        imap: ("imap.gmail.com", 993, Security::Tls),
        smtp: ("smtp.gmail.com", 587, Security::StartTls),
        note: "Use an app password: Google Account → Security → 2-Step Verification → App passwords.",
    },
    Preset {
        name: "Yandex",
        imap: ("imap.yandex.com", 993, Security::Tls),
        smtp: ("smtp.yandex.com", 465, Security::Tls),
        note: "Enable IMAP in Yandex Mail settings and use an app password.",
    },
    Preset {
        name: "Fastmail",
        imap: ("imap.fastmail.com", 993, Security::Tls),
        smtp: ("smtp.fastmail.com", 465, Security::Tls),
        note: "Use an app password from Settings → Privacy & Security.",
    },
    Preset {
        name: "iCloud",
        imap: ("imap.mail.me.com", 993, Security::Tls),
        smtp: ("smtp.mail.me.com", 587, Security::StartTls),
        note: "Use an app-specific password from account.apple.com.",
    },
    Preset {
        name: "Proton Bridge",
        imap: ("127.0.0.1", 1143, Security::StartTls),
        smtp: ("127.0.0.1", 1025, Security::StartTls),
        note: "Proton Mail Bridge must be running; use the password it shows.",
    },
    Preset {
        name: "Other",
        imap: ("", 993, Security::Tls),
        smtp: ("", 587, Security::StartTls),
        note: "Ask your provider for the IMAP and SMTP server names.",
    },
];

pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("nezufumi")
}

fn accounts_path() -> PathBuf {
    std::env::var_os("NEZUFUMI_ACCOUNTS").map(PathBuf::from).unwrap_or_else(|| config_dir().join("accounts.toml"))
}

pub fn load() -> Result<Vec<Account>, String> {
    let path = accounts_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str::<File>(&text).map(|f| f.accounts).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn save(accounts: &[Account]) -> Result<(), String> {
    let path = accounts_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = toml::to_string_pretty(&File { accounts: accounts.to_vec() }).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// Lowercase ASCII slug, unique among `taken`.
pub fn slug(name: &str, taken: &[String]) -> String {
    let mut base: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if base.is_empty() {
        base = "account".into();
    }
    let mut candidate = base.clone();
    let mut n = 2;
    while taken.contains(&candidate) {
        candidate = format!("{base}-{n}");
        n += 1;
    }
    candidate
}

impl Account {
    pub fn from_address(&self) -> String {
        if self.display_name.trim().is_empty() {
            self.email.clone()
        } else {
            format!("{} <{}>", self.display_name.trim(), self.email.trim())
        }
    }

    fn login(&self) -> &str {
        if self.username.trim().is_empty() { self.email.trim() } else { self.username.trim() }
    }

    /// melib settings for the mail store (IMAP or Maildir).
    pub fn melib_settings(&self) -> Result<AccountSettings, String> {
        let mut v = json!({
            "name": self.id,
            "identity": self.email,
            "display_name": if self.display_name.is_empty() { None } else { Some(&self.display_name) },
        });
        let o = v.as_object_mut().unwrap();
        match self.kind {
            Kind::Maildir => {
                o.insert("format".into(), "maildir".into());
                o.insert("root_mailbox".into(), self.maildir_path.clone().into());
                o.insert("manual_refresh".into(), true.into());
            }
            Kind::Imap => {
                o.insert("format".into(), "imap".into());
                o.insert("root_mailbox".into(), "INBOX".into());
                o.insert("server_hostname".into(), self.imap_host.trim().into());
                o.insert("server_username".into(), self.login().into());
                o.insert("server_password".into(), json!({ "command": crate::secret::lookup_command(&self.id) }));
                o.insert("server_port".into(), self.imap_port.into());
                o.insert("use_tls".into(), (self.imap_security != Security::None).into());
                o.insert("use_starttls".into(), (self.imap_security == Security::StartTls).into());
                o.insert("timeout".into(), 30.into());
            }
        }
        serde_json::from_value(v).map_err(|e| format!("account settings: {e}"))
    }

    /// melib SMTP settings, or `None` for accounts that cannot send.
    pub fn smtp_settings(&self) -> Result<Option<SmtpServerConf>, String> {
        if self.kind != Kind::Imap || self.smtp_host.trim().is_empty() {
            return Ok(None);
        }
        let security = match self.smtp_security {
            Security::Tls => json!({ "type": "tls" }),
            Security::StartTls => json!({ "type": "starttls" }),
            Security::None => json!({ "type": "none" }),
        };
        let v = json!({
            "hostname": self.smtp_host.trim(),
            "port": self.smtp_port,
            "envelope_from": self.email.trim(),
            "auth": {
                "type": "auto",
                "username": self.login(),
                "password": { "command": crate::secret::lookup_command(&self.id) },
            },
            "security": security,
        });
        serde_json::from_value(v).map(Some).map_err(|e| format!("SMTP settings: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_unique_and_safe() {
        assert_eq!(slug("My Gmail!", &[]), "my-gmail");
        assert_eq!(slug("Gmail", &["gmail".into()]), "gmail-2");
        assert_eq!(slug("日本語", &[]), "account");
    }

    #[test]
    fn gmail_settings_build() {
        let p = &PRESETS[0];
        let a = Account {
            id: "gmail".into(),
            name: "Gmail".into(),
            email: "someone@example.com".into(),
            imap_host: p.imap.0.into(),
            imap_port: p.imap.1,
            imap_security: p.imap.2,
            smtp_host: p.smtp.0.into(),
            smtp_port: p.smtp.1,
            smtp_security: p.smtp.2,
            ..Default::default()
        };
        let s = a.melib_settings().unwrap();
        assert_eq!(s.format, "imap");
        assert!(a.smtp_settings().unwrap().is_some());
        let text = toml::to_string_pretty(&File { accounts: vec![a.clone()] }).unwrap();
        assert_eq!(toml::from_str::<File>(&text).unwrap().accounts, vec![a]);
    }
}
