//! Account passwords in the Secret Service (KWallet's `ksecretd` here), through the
//! `secret-tool` command. The password goes to the tool over stdin: never on a command line,
//! never in a file of ours, never logged. melib reads it back by running `lookup_command`.

use std::io::Write;
use std::process::{Command, Stdio};

const SERVICE: &str = "nezufumi";

fn attrs(account_id: &str) -> [&str; 4] {
    ["service", SERVICE, "account", account_id]
}

pub fn store(account_id: &str, label: &str, password: &str) -> Result<(), String> {
    let mut child = Command::new("secret-tool")
        .arg("store")
        .arg(format!("--label=Nezufumi: {label}"))
        .args(attrs(account_id))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run secret-tool (install libsecret): {e}"))?;
    child.stdin.take().ok_or("no stdin")?.write_all(password.as_bytes()).map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("the keyring refused the password: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

pub fn clear(account_id: &str) {
    let _ = Command::new("secret-tool").arg("clear").args(attrs(account_id)).stderr(Stdio::null()).status();
}

/// Shell command melib runs (via `sh -c`) to read the password. `account_id` is a slug
/// (`config::slug`), so it needs no quoting.
pub fn lookup_command(account_id: &str) -> String {
    debug_assert!(account_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    format!("secret-tool lookup service {SERVICE} account {account_id}")
}
