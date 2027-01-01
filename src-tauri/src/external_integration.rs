use crate::monitor::MonitorSnapshot;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager, State};
use tokio::sync::Mutex;

const EXTERNAL_DIR_NAME: &str = "external";
pub(crate) const BATTERY_STATE_FILENAME: &str = "battery-state-v1.json";

#[cfg(debug_assertions)]
const DATA_DIR_ENV: &str = "ZMK_BATTERY_CENTER_DATA_DIR";
#[cfg(debug_assertions)]
const DEV_DATA_DIR: &str = ".dev-data";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalBatteryPartPayload {
    pub id: String,
    pub source_description: Option<String>,
    pub display_name: String,
    pub level_percent: Option<u8>,
    pub observed_at_unix_ms: Option<u64>,
    pub value_status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalBatteryDevicePayload {
    pub id: String,
    pub key: String,
    pub name: String,
    pub display_name: String,
    pub connection_status: String,
    pub connection_observed_at_unix_ms: Option<u64>,
    pub battery_parts: Vec<ExternalBatteryPartPayload>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BatterySnapshot {
    schema_version: u8,
    revision: u64,
    generated_at_unix_ms: u64,
    devices: Vec<ExternalBatteryDevicePayload>,
}

#[derive(Clone, Default)]
struct ExternalIntegrationInner {
    current_source_generation: u64,
    current_source_revision: u64,
    next_source_generation: u64,
    public_revision: u64,
}

#[derive(Clone, Default)]
pub struct ExternalIntegrationState {
    inner: Arc<Mutex<ExternalIntegrationInner>>,
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn stable_hex_key(prefix: &str, value: &str) -> String {
    let mut result = String::from(prefix);
    for byte in value.as_bytes() {
        result.push_str(&format!("{byte:02x}"));
    }
    result
}

fn part_display_name(
    labels: Option<&std::collections::HashMap<String, String>>,
    description: Option<&str>,
) -> String {
    let key = description.unwrap_or("Central");
    labels
        .and_then(|labels| labels.get(key))
        .map(|label| label.trim())
        .filter(|label| !label.is_empty())
        .unwrap_or(key)
        .to_string()
}

fn external_devices(snapshot: &MonitorSnapshot) -> Vec<ExternalBatteryDevicePayload> {
    snapshot
        .devices
        .iter()
        .map(|device| {
            let connection_status = if device.connection_status_known != Some(true) {
                "unknown"
            } else if device.is_disconnected {
                "disconnected"
            } else {
                "connected"
            };
            let battery_parts = device
                .battery_infos
                .iter()
                .map(|info| {
                    let description = info.user_description.as_deref();
                    let level = info.battery_level;
                    let value_status = if level.is_none() {
                        "unavailable"
                    } else if connection_status != "connected" || !info.last_read_succeeded {
                        "stale"
                    } else {
                        "current"
                    };
                    ExternalBatteryPartPayload {
                        id: description
                            .map(|description| stable_hex_key("part", description))
                            .unwrap_or_else(|| "central".to_string()),
                        source_description: info.user_description.clone(),
                        display_name: part_display_name(
                            device.battery_part_labels.as_ref(),
                            description,
                        ),
                        level_percent: level,
                        observed_at_unix_ms: info.observed_at_unix_ms,
                        value_status: value_status.to_string(),
                    }
                })
                .collect();
            ExternalBatteryDevicePayload {
                id: device.id.clone(),
                key: stable_hex_key("device", &device.id),
                name: device.name.clone(),
                display_name: device
                    .display_name
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or(&device.name)
                    .to_string(),
                connection_status: connection_status.to_string(),
                connection_observed_at_unix_ms: if connection_status == "unknown" {
                    None
                } else {
                    device.connection_observed_at_unix_ms
                },
                battery_parts,
            }
        })
        .collect()
}

#[cfg(debug_assertions)]
fn resolve_debug_external_dir(
    manifest_dir: Option<&str>,
    env_dir: Option<&str>,
) -> Option<PathBuf> {
    let manifest_dir = manifest_dir?;
    let manifest_path = PathBuf::from(manifest_dir);
    let project_root = manifest_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| manifest_path.clone());
    let base = match env_dir {
        Some(dir) => {
            let path = PathBuf::from(dir);
            if path.is_absolute() {
                path
            } else {
                project_root.join(path)
            }
        }
        None => project_root.join(DEV_DATA_DIR),
    };
    Some(base.join(EXTERNAL_DIR_NAME))
}

pub fn resolve_external_dir(app: &AppHandle) -> Result<PathBuf, String> {
    #[cfg(debug_assertions)]
    {
        let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").ok();
        let env_dir = std::env::var(DATA_DIR_ENV).ok();
        if let Some(path) = resolve_debug_external_dir(manifest_dir.as_deref(), env_dir.as_deref())
        {
            return Ok(path);
        }
    }

    app.path()
        .app_data_dir()
        .map(|path| path.join(EXTERNAL_DIR_NAME))
        .map_err(|error| error.to_string())
}

fn ensure_external_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn remove_battery_snapshot(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

pub fn write_json_atomically<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "Target path has no parent".to_string())?;
    ensure_external_dir(parent)?;
    let filename = path
        .file_name()
        .ok_or_else(|| "Target path has no filename".to_string())?
        .to_string_lossy();
    let temp_path = parent.join(format!(".{filename}.tmp"));
    let _ = fs::remove_file(&temp_path);

    let write_result = (|| -> Result<(), String> {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&temp_path)
            .map_err(|error| error.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o600))
                .map_err(|error| error.to_string())?;
        }
        serde_json::to_writer_pretty(&mut file, value).map_err(|error| error.to_string())?;
        file.write_all(b"\n").map_err(|error| error.to_string())?;
        file.flush().map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        Ok(())
    })();

    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }

    let rename_result = (0..3).find_map(|attempt| match fs::rename(&temp_path, path) {
        Ok(()) => Some(Ok(())),
        Err(_error) if attempt < 2 => {
            std::thread::sleep(Duration::from_millis(if attempt == 0 { 20 } else { 50 }));
            None
        }
        Err(error) => Some(Err(error.to_string())),
    });

    match rename_result {
        Some(Ok(())) => Ok(()),
        Some(Err(error)) => {
            let _ = fs::remove_file(&temp_path);
            Err(error)
        }
        None => {
            let _ = fs::remove_file(&temp_path);
            Err("Atomic rename failed".to_string())
        }
    }
}

fn is_stale_source_publish(
    inner: &ExternalIntegrationInner,
    source_generation: u64,
    source_revision: u64,
) -> bool {
    source_generation != inner.current_source_generation
        || source_revision < inner.current_source_revision
}

#[tauri::command]
pub async fn start_external_battery_source_session(
    state: State<'_, ExternalIntegrationState>,
) -> Result<u64, String> {
    let mut inner = state.inner.lock().await;
    inner.next_source_generation = inner.next_source_generation.saturating_add(1);
    inner.current_source_generation = inner.next_source_generation;
    inner.current_source_revision = 0;
    Ok(inner.current_source_generation)
}

#[tauri::command]
pub async fn publish_external_battery_snapshot(
    app: AppHandle,
    state: State<'_, ExternalIntegrationState>,
    source_generation: u64,
    source_revision: u64,
    devices: Vec<ExternalBatteryDevicePayload>,
) -> Result<(), String> {
    let enabled = crate::monitor::current_snapshot().is_some_and(|snapshot| {
        snapshot
            .config
            .get("externalBatterySnapshot")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    });
    if !enabled {
        return Ok(());
    }

    let external_dir = resolve_external_dir(&app)?;
    let mut inner = state.inner.lock().await;
    if is_stale_source_publish(&inner, source_generation, source_revision) {
        return Ok(());
    }

    inner.public_revision = inner.public_revision.saturating_add(1);
    let snapshot = BatterySnapshot {
        schema_version: 1,
        revision: inner.public_revision,
        generated_at_unix_ms: unix_now_ms(),
        devices,
    };
    write_json_atomically(&external_dir.join(BATTERY_STATE_FILENAME), &snapshot)?;
    inner.current_source_revision = source_revision;
    Ok(())
}

pub async fn publish_monitor_snapshot(
    app: &AppHandle,
    snapshot: &MonitorSnapshot,
) -> Result<(), String> {
    let external_dir = resolve_external_dir(app)?;
    let state = app.state::<ExternalIntegrationState>();
    publish_monitor_snapshot_to(&external_dir, &state, snapshot).await
}

async fn publish_monitor_snapshot_to(
    external_dir: &Path,
    state: &ExternalIntegrationState,
    snapshot: &MonitorSnapshot,
) -> Result<(), String> {
    let snapshot_path = external_dir.join(BATTERY_STATE_FILENAME);
    let mut inner = state.inner.lock().await;
    if inner.current_source_generation == 0 {
        inner.next_source_generation = inner.next_source_generation.saturating_add(1);
        inner.current_source_generation = inner.next_source_generation;
        inner.current_source_revision = 0;
    }
    if snapshot.revision < inner.current_source_revision {
        return Ok(());
    }
    if !snapshot
        .config
        .get("externalBatterySnapshot")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        inner.current_source_revision = snapshot.revision;
        return remove_battery_snapshot(&snapshot_path);
    }

    let devices = external_devices(snapshot);
    inner.public_revision = inner.public_revision.saturating_add(1);
    let output = BatterySnapshot {
        schema_version: 1,
        revision: inner.public_revision,
        generated_at_unix_ms: unix_now_ms(),
        devices,
    };
    write_json_atomically(&snapshot_path, &output)?;
    inner.current_source_revision = snapshot.revision;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    fn snapshot() -> MonitorSnapshot {
        let mut devices = crate::monitor::normalize_devices(Some(json!([{
            "id": "キーボード",
            "name": "Corne",
            "displayName": "Work keyboard",
            "batteryPartLabels": {"Central": "Main"},
            "batteryInfos": [
                {"battery_level": 0, "user_description": null, "observed_at_unix_ms": 100},
                {"battery_level": 100, "user_description": "Peripheral"}
            ]
        }])));
        let device = &mut devices[0];
        device.is_disconnected = false;
        device.connection_status_known = Some(true);
        device.connection_observed_at_unix_ms = Some(110);
        for part in &mut device.battery_infos {
            part.last_read_succeeded = true;
        }
        MonitorSnapshot {
            revision: 1,
            config: json!({}),
            devices,
        }
    }

    #[test]
    fn snapshot_preserves_utf8_keys_labels_and_part_order() {
        let devices = external_devices(&snapshot());
        let device = &devices[0];
        assert_eq!(device.key, "devicee382ade383bce3839ce383bce38389");
        assert_eq!(device.display_name, "Work keyboard");
        let parts = &device.battery_parts;
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].id, "central");
        assert_eq!(parts[0].display_name, "Main");
        assert_eq!(parts[0].level_percent, Some(0));
        assert_eq!(parts[0].observed_at_unix_ms, Some(100));
        assert_eq!(parts[1].id, "part5065726970686572616c");
        assert_eq!(parts[1].display_name, "Peripheral");
        assert_eq!(parts[1].level_percent, Some(100));
    }

    #[test]
    fn snapshot_reports_freshness_from_connection_and_last_read() {
        let mut snapshot = snapshot();
        snapshot.devices[0].battery_infos[1].last_read_succeeded = false;
        for (known, disconnected, status, observed, freshness) in [
            (true, false, "connected", Some(110), "current"),
            (true, true, "disconnected", Some(110), "stale"),
            (false, false, "unknown", None, "stale"),
        ] {
            snapshot.devices[0].connection_status_known = Some(known);
            snapshot.devices[0].is_disconnected = disconnected;
            let devices = external_devices(&snapshot);
            let device = &devices[0];
            assert_eq!(device.connection_status, status);
            assert_eq!(device.connection_observed_at_unix_ms, observed);
            assert_eq!(device.battery_parts[0].value_status, freshness);
            assert_eq!(device.battery_parts[1].value_status, "stale");
        }
    }

    #[test]
    fn missing_and_invalid_saved_levels_are_unavailable() {
        let mut snapshot = snapshot();
        snapshot.devices = crate::monitor::normalize_devices(Some(json!([{
            "batteryInfos": [{"battery_level": null}, {"battery_level": 101}]
        }])));
        let devices = external_devices(&snapshot);
        let parts = &devices[0].battery_parts;
        assert_eq!(parts.len(), 2);
        for part in parts {
            assert_eq!(part.level_percent, None);
            assert_eq!(part.value_status, "unavailable");
        }
    }

    fn loaded_snapshot() -> MonitorSnapshot {
        MonitorSnapshot::from_storage(
            Some(json!({"externalBatterySnapshot": true})),
            Some(json!([{
                "id": "kbd-1",
                "name": "Corne",
                "batteryInfos": [{"battery_level": 64, "observed_at_unix_ms": 100}]
            }])),
        )
    }

    fn read_published(dir: &Path) -> serde_json::Value {
        let bytes = fs::read(dir.join(BATTERY_STATE_FILENAME)).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn first_publish_includes_saved_devices_before_any_live_read() {
        let dir = tempdir().unwrap();
        let state = ExternalIntegrationState::default();
        let initial = loaded_snapshot();
        publish_monitor_snapshot_to(dir.path(), &state, &initial)
            .await
            .unwrap();

        let published = read_published(dir.path());
        let device = &published["devices"][0];
        assert_eq!(device["id"], "kbd-1");
        assert_eq!(device["connectionStatus"], "unknown");
        let part = &device["batteryParts"][0];
        assert_eq!(part["levelPercent"], 64);
        assert_eq!(part["observedAtUnixMs"], 100);
        assert_eq!(part["valueStatus"], "stale");
    }

    #[tokio::test]
    async fn device_changes_replace_the_snapshot_even_if_an_older_publish_arrives_late() {
        let dir = tempdir().unwrap();
        let state = ExternalIntegrationState::default();
        let initial = loaded_snapshot();
        publish_monitor_snapshot_to(dir.path(), &state, &initial)
            .await
            .unwrap();
        let first = read_published(dir.path());

        let mut changed = initial.clone();
        changed.revision += 1;
        changed.devices[0].display_name = Some("Desk keyboard".into());
        publish_monitor_snapshot_to(dir.path(), &state, &changed)
            .await
            .unwrap();
        let latest = read_published(dir.path());
        assert!(latest["revision"].as_u64().unwrap() > first["revision"].as_u64().unwrap());
        assert_eq!(latest["devices"][0]["displayName"], "Desk keyboard");

        publish_monitor_snapshot_to(dir.path(), &state, &initial)
            .await
            .unwrap();
        assert_eq!(read_published(dir.path()), latest);
    }

    #[test]
    fn stable_debug_path_uses_external_subdirectory() {
        let path =
            resolve_debug_external_dir(Some("/repo/src-tauri"), Some("custom-data")).expect("path");
        assert_eq!(path, PathBuf::from("/repo/custom-data/external"));
    }

    #[test]
    fn stable_debug_path_uses_default_directory() {
        let path = resolve_debug_external_dir(Some("/repo/src-tauri"), None).expect("path");
        assert_eq!(path, PathBuf::from("/repo/.dev-data/external"));
    }

    #[test]
    fn newer_source_generation_accepts_a_reset_revision() {
        let mut inner = ExternalIntegrationInner {
            current_source_generation: 1,
            current_source_revision: 100,
            next_source_generation: 1,
            public_revision: 0,
        };

        assert!(is_stale_source_publish(&inner, 1, 99));
        assert!(!is_stale_source_publish(&inner, 1, 100));

        inner.current_source_generation = 2;
        inner.current_source_revision = 0;
        assert!(is_stale_source_publish(&inner, 1, 101));
        assert!(!is_stale_source_publish(&inner, 2, 1));
    }

    #[test]
    fn atomic_writer_creates_and_overwrites_strict_json() {
        let dir = tempdir().expect("create temp dir");
        let path = dir.path().join(BATTERY_STATE_FILENAME);
        write_json_atomically(&path, &serde_json::json!({ "unicode": "キーボード" }))
            .expect("write");
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            "{\n  \"unicode\": \"キーボード\"\n}\n"
        );
        write_json_atomically(&path, &serde_json::json!({ "revision": 2 })).expect("overwrite");
        let parsed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("strict JSON");
        assert_eq!(parsed["revision"], 2);
        assert!(
            !dir.path()
                .join(format!(".{BATTERY_STATE_FILENAME}.tmp"))
                .exists()
        );
    }
}
