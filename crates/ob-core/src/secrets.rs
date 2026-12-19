//! Local secret store for provider API keys (`<data_dir>/secrets.json`,
//! mode 0600 on Unix). Keys are never returned by the HTTP API — only a
//! masked fingerprint and a `has_key` flag.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct SecretStore {
    path: PathBuf,
    keys: Mutex<BTreeMap<String, String>>,
}

impl SecretStore {
    pub fn open() -> Self {
        let path = crate::data_dir().join("secrets.json");
        let keys = load_file(&path);
        Self { path, keys: Mutex::new(keys) }
    }

    pub fn path(&self) -> &Path { &self.path }

    pub fn get(&self, provider: &str) -> Option<String> {
        self.keys.lock().unwrap().get(provider).cloned().filter(|s| !s.is_empty())
    }

    pub fn has(&self, provider: &str) -> bool { self.get(provider).is_some() }

    pub fn fingerprint(&self, provider: &str) -> Option<String> {
        self.get(provider).map(|k| mask_secret(&k))
    }

    pub fn set(&self, provider: &str, key: &str) -> anyhow::Result<()> {
        let mut keys = self.keys.lock().unwrap();
        keys.insert(provider.to_string(), key.trim().to_string());
        save_file(&self.path, &keys)
    }

    pub fn remove(&self, provider: &str) -> anyhow::Result<()> {
        let mut keys = self.keys.lock().unwrap();
        if keys.remove(provider).is_some() { save_file(&self.path, &keys)?; }
        Ok(())
    }

    /// All saved keys (used to inject provider env vars into harness CLIs).
    pub fn all(&self) -> BTreeMap<String, String> { self.keys.lock().unwrap().clone() }
}

fn load_file(path: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<BTreeMap<String, String>>(&s).ok())
        .unwrap_or_default()
}

fn save_file(path: &Path, keys: &BTreeMap<String, String>) -> anyhow::Result<()> {
    if let Some(d) = path.parent() { std::fs::create_dir_all(d)?; }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(keys)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    if let Ok(f) = std::fs::File::open(&tmp) { let _ = f.sync_all(); }
    std::fs::rename(&tmp, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Mask a secret for display: keep at most the last 4 chars.
pub fn mask_secret(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() { return String::new(); }
    let n = t.chars().count();
    if n <= 8 { return "••••".into(); }
    let tail: String = t.chars().skip(n - 4).collect();
    format!("••••{tail}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn masks_secrets() {
        assert_eq!(super::mask_secret(""), "");
        assert_eq!(super::mask_secret("short"), "••••");
        assert_eq!(super::mask_secret("sk-1234567890abcd"), "••••abcd");
    }
}
