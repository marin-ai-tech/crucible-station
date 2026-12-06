use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const RESPONSE_LIMIT: u64 = 256 * 1024;
const DEADLINE: Duration = Duration::from_secs(30);
const STATUS_LIMIT: u64 = 4096;

pub struct Manager {
    pub python: PathBuf,
    pub script: PathBuf,
    pub config: PathBuf,
}

impl Manager {
    pub fn call(&self, arguments: &[&str]) -> Result<Value, String> {
        let failed = "Could not run the plugin manager.";
        let mut child = Command::new(&self.python)
            .args(["-E", "-s", "-B"])
            .arg(&self.script)
            .arg("--config")
            .arg(&self.config)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| failed.to_owned())?;
        let (sender, receiver) = mpsc::sync_channel(1);
        let mut stdout = child
            .stdout
            .take()
            .expect("configured plugin manager stdout");
        let worker = std::thread::Builder::new()
            .name("plugin-manager-output".into())
            .spawn(move || {
                let mut bytes = Vec::new();
                let result = stdout
                    .by_ref()
                    .take(RESPONSE_LIMIT + 1)
                    .read_to_end(&mut bytes);
                drop(stdout);
                let _ = sender.send(result.map(|_| bytes));
            });
        if worker.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed.into());
        }
        let Ok(Ok(bytes)) = receiver.recv_timeout(DEADLINE) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(
                "Plugin manager did not respond. Refresh the inventory before retrying.".into(),
            );
        };
        if bytes.len() as u64 > RESPONSE_LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Plugin manager returned too much data.".into());
        }
        // An operator-supplied adapter may close stdout before it exits.
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(
                        "Plugin manager did not exit. Refresh the inventory before retrying."
                            .into(),
                    );
                }
            }
        };
        let result: Value = serde_json::from_slice(&bytes)
            .map_err(|_| "Plugin manager returned an invalid response.".to_owned())?;
        if !status.success() {
            let error = result["error"].as_str().filter(|text| text.len() <= 240);
            return Err(error
                .unwrap_or("Plugin manager rejected the operation.")
                .to_owned());
        }
        Ok(result)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Loaded {
    pub identity: String,
    pub round_phase: Option<String>,
    pub round_number: Option<u64>,
    pub player_count: Option<u64>,
}

impl Loaded {
    /// Replaces the supervisor-assigned status file with a complete snapshot.
    pub fn publish(&self, path: &Path) -> std::io::Result<()> {
        let parent = path
            .parent()
            .filter(|parent| parent.is_absolute())
            .ok_or_else(|| std::io::Error::other("plugin status path must be absolute"))?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(file.as_file_mut(), self)?;
        file.persist(path)?;
        Ok(())
    }

    pub fn read(path: &Path) -> Option<Self> {
        if !std::fs::symlink_metadata(path).ok()?.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(STATUS_LIMIT + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > STATUS_LIMIT {
            return None;
        }
        let loaded: Self = serde_json::from_slice(&bytes).ok()?;
        let (versioned, _) = loaded.identity.rsplit_once("--")?;
        let (id, _) = versioned.rsplit_once("--")?;
        if !slot(id)
            || !identity_for(&loaded.identity, id)
            || loaded
                .round_phase
                .as_ref()
                .is_some_and(|phase| phase.len() > 32 || phase.chars().any(char::is_control))
        {
            return None;
        }
        Some(loaded)
    }
}

fn slot(value: &str) -> bool {
    let mut chars = value.bytes();
    value.len() <= 64
        && chars.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && chars
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(&byte))
}

fn identity_for(identity: &str, id: &str) -> bool {
    let Some(rest) = identity
        .strip_prefix(id)
        .and_then(|text| text.strip_prefix("--"))
    else {
        return false;
    };
    let Some((version, hash)) = rest.split_once("--") else {
        return false;
    };
    let parts: Vec<_> = version.split('.').collect();
    version.len() <= 32
        && parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_digit())
                && (!part.starts_with('0') || part.len() == 1)
        })
        && hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || b"abcdef".contains(&byte))
}

fn archive(value: &str) -> bool {
    let Some(name) = value.strip_suffix(".tar") else {
        return false;
    };
    let mut chars = name.bytes();
    name.len() <= 120
        && chars
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && chars.all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

pub fn operation(path: &str) -> Option<Vec<&str>> {
    let path = path.strip_prefix("/api/plugins/")?;
    let parts: Vec<_> = path.split('/').take(5).collect();
    match parts.as_slice() {
        ["stage", id, candidate] if slot(id) && archive(candidate) => Some(parts),
        [command @ ("select" | "rollback"), id, expected, target]
            if slot(id)
                && (*expected == "none" || identity_for(expected, id))
                && (*command != "rollback" || *expected != "none")
                && identity_for(target, id) =>
        {
            Some(parts)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{Loaded, operation};

    #[test]
    fn plugin_routes_accept_only_slot_and_package_identifiers() {
        let identity = format!("demo--0.2.0--{}", "a".repeat(64));
        assert!(operation(&format!("/api/plugins/select/demo/none/{identity}")).is_some());
        assert!(operation(&format!("/api/plugins/select/other/none/{identity}")).is_none());
        assert!(operation("/api/plugins/stage/demo/demo-0.2.0.tar").is_some());
        assert!(operation("/api/plugins/stage/demo/../demo.tar").is_none());
        assert!(operation("/api/plugins/stage/demo/%2fetc.tar").is_none());
        assert!(operation("/api/plugins/stage/demo/demo.tar?x=y").is_none());
    }

    #[test]
    fn loaded_status_rejects_unknown_fields_and_reads_a_confirmed_identity() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("status.json");
        assert!(Loaded::read(&path).is_none());
        let identity = format!("demo--0.2.0--{}", "a".repeat(64));
        let status =
            serde_json::json!({"identity": identity, "round_phase": "Active", "player_count": 2});
        std::fs::write(&path, status.to_string()).unwrap();
        let loaded = Loaded::read(&path).unwrap();
        assert_eq!(loaded.identity, identity);
        assert_eq!(loaded.player_count, Some(2));
        std::fs::write(&path, r#"{"identity":"demo","extra":"field"}"#).unwrap();
        assert!(Loaded::read(&path).is_none());
    }
}
