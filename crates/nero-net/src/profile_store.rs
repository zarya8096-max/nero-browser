use crate::cookies::Cookie;
use nero_core::{NeroError, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Persistent Chrome-like browser profile directory (`--profile-dir <path>`).
/// Stores cookies, origin-scoped `localStorage`, and browsing history atomically.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedProfile {
    #[serde(default)]
    pub cookies: Vec<Cookie>,
    #[serde(default)]
    pub local_storage: HashMap<String, HashMap<String, String>>,
    #[serde(default)]
    pub indexed_db: HashMap<String, HashMap<String, serde_json::Value>>,
    #[serde(default)]
    pub cache_storage: HashMap<String, HashMap<String, serde_json::Value>>,
    #[serde(default)]
    pub history: Vec<String>,
}

pub struct ProfileStore {
    dir: PathBuf,
}

impl ProfileStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn cookies_path(&self) -> PathBuf {
        self.dir.join("cookies.json")
    }

    fn storage_path(&self) -> PathBuf {
        self.dir.join("local_storage.json")
    }

    fn history_path(&self) -> PathBuf {
        self.dir.join("history.json")
    }

    fn idb_path(&self) -> PathBuf {
        self.dir.join("indexed_db.json")
    }

    fn caches_path(&self) -> PathBuf {
        self.dir.join("cache_storage.json")
    }

    pub fn load(&self) -> Result<PersistedProfile> {
        let mut prof = PersistedProfile::default();
        if let Ok(raw) = std::fs::read_to_string(self.cookies_path()) {
            if let Ok(v) = serde_json::from_str::<Vec<Cookie>>(&raw) {
                prof.cookies = v;
            }
        }
        if let Ok(raw) = std::fs::read_to_string(self.storage_path()) {
            if let Ok(v) = serde_json::from_str::<HashMap<String, HashMap<String, String>>>(&raw) {
                prof.local_storage = v;
            }
        }
        if let Ok(raw) = std::fs::read_to_string(self.idb_path()) {
            if let Ok(v) =
                serde_json::from_str::<HashMap<String, HashMap<String, serde_json::Value>>>(&raw)
            {
                prof.indexed_db = v;
            }
        }
        if let Ok(raw) = std::fs::read_to_string(self.caches_path()) {
            if let Ok(v) =
                serde_json::from_str::<HashMap<String, HashMap<String, serde_json::Value>>>(&raw)
            {
                prof.cache_storage = v;
            }
        }
        if let Ok(raw) = std::fs::read_to_string(self.history_path()) {
            if let Ok(v) = serde_json::from_str::<Vec<String>>(&raw) {
                prof.history = v;
            }
        }
        Ok(prof)
    }

    pub fn save(&self, prof: &PersistedProfile) -> Result<()> {
        std::fs::create_dir_all(&self.dir).map_err(NeroError::Io)?;
        atomic_write_json(&self.cookies_path(), &prof.cookies)?;
        atomic_write_json(&self.storage_path(), &prof.local_storage)?;
        atomic_write_json(&self.idb_path(), &prof.indexed_db)?;
        atomic_write_json(&self.caches_path(), &prof.cache_storage)?;
        atomic_write_json(&self.history_path(), &prof.history)?;
        Ok(())
    }
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| NeroError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &bytes).map_err(NeroError::Io)?;
    std::fs::rename(&tmp, path).map_err(NeroError::Io)?;
    Ok(())
}

/// Encodes `(name, value)` fields as `multipart/form-data` with a fresh deterministic boundary.
pub fn encode_multipart_form(fields: &[(String, String)], boundary: &str) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    for (name, value) in fields {
        let safe_name = name.replace('"', "%22").replace(['\r', '\n'], "");
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{safe_name}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(value.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_store_round_trip_and_multipart() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("nero-prof-test-{}-{stamp}", std::process::id()));
        let store = ProfileStore::new(&dir);
        let mut prof = PersistedProfile::default();
        prof.cookies.push(Cookie {
            name: "sid".into(),
            value: "xyz".into(),
            domain: "example.com".into(),
            path: "/".into(),
            expires: Some(chrono::Utc::now().timestamp() + 3600),
            http_only: true,
            secure: true,
            same_site: "Lax".into(),
        });
        let mut ls = HashMap::new();
        ls.insert("theme".into(), "dark".into());
        prof.local_storage.insert("https://example.com".into(), ls);
        prof.history.push("https://example.com/".into());
        store.save(&prof).unwrap();

        let loaded = store.load().unwrap();
        assert_eq!(loaded.cookies.len(), 1);
        assert_eq!(loaded.cookies[0].value, "xyz");
        assert_eq!(
            loaded.local_storage["https://example.com"]["theme"],
            "dark"
        );
        assert_eq!(loaded.history, vec!["https://example.com/"]);
        let _ = std::fs::remove_dir_all(&dir);

        let (ct, body) = encode_multipart_form(
            &[("user".into(), "ali".into()), ("note".into(), "hi".into())],
            "----NeroBoundary",
        );
        assert!(ct.contains("multipart/form-data; boundary=----NeroBoundary"));
        let s = String::from_utf8(body).unwrap();
        assert!(s.contains("name=\"user\"\r\n\r\nali\r\n"));
        assert!(s.contains("------NeroBoundary--"));
    }
}
