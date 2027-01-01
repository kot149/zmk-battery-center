use crate::{ble, history, storage};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tauri_plugin_autostart::ManagerExt as AutoStartManagerExt;
use tokio::sync::{Notify, mpsc, oneshot};

#[cfg(windows)]
mod windows_autostart;

const CONFIG_FILENAME: &str = "config.json";
const CONFIG_KEY: &str = "config";
const DISMISSED_VERSIONS_KEY: &str = "dismissedVersions";
const DEVICES_FILENAME: &str = "devices.json";
const DEVICES_KEY: &str = "devices";
const STATE_EVENT: &str = "monitor-state-changed";
const HISTORY_EVENT: &str = "battery-history-updated";
const DEFAULT_FETCH_INTERVAL: &str = "auto";
const LOW_BATTERY_DEFAULT: u8 = 20;
const HIGH_BATTERY_DEFAULT: u8 = 80;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MonitorSnapshot {
    pub revision: u64,
    pub config: Value,
    pub devices: Vec<MonitorDevice>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MonitorDevice {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub battery_infos: Vec<MonitorBatteryInfo>,
    pub is_disconnected: bool,
    pub is_collapsed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_status_known: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_observed_at_unix_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_part_labels: Option<HashMap<String, String>>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden_battery_parts: BTreeSet<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl MonitorDevice {
    pub fn is_part_hidden(&self, info: &MonitorBatteryInfo) -> bool {
        self.hidden_battery_parts.contains(info.id())
    }

    fn set_part_hidden(&mut self, part: String, hidden: bool) -> Result<(), String> {
        if hidden {
            if !self.battery_infos.iter().any(|info| info.id() == part) {
                return Err("Battery not found on this device".into());
            }
            self.hidden_battery_parts.insert(part);
        } else {
            self.hidden_battery_parts.remove(&part);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct MonitorBatteryInfo {
    pub battery_level: Option<u8>,
    pub user_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    pub observed_at_unix_ms: Option<u64>,
    pub last_read_succeeded: bool,
}

impl MonitorBatteryInfo {
    fn id(&self) -> &str {
        self.part_id
            .as_deref()
            .unwrap_or_else(|| default_part_name(self.user_description.as_deref()))
    }
}

#[derive(Clone, Debug, Serialize)]
struct HistoryEvent {
    #[serde(rename = "deviceId")]
    device_id: String,
    epoch: String,
    records: Vec<SequencedHistoryRecord>,
}

#[derive(Clone, Debug, Serialize)]
struct SequencedHistoryRecord {
    #[serde(flatten)]
    record: HistoryRecord,
    sequence: String,
}

#[derive(Clone, Debug, Serialize)]
struct HistoryRecord {
    timestamp: String,
    user_description: String,
    battery_level: i32,
}

#[derive(Debug)]
enum Request {
    UpdateConfig {
        patch: Value,
        reply: oneshot::Sender<Result<MonitorSnapshot, String>>,
    },
    IsUpdateDismissed {
        version: String,
        reply: oneshot::Sender<Result<bool, String>>,
    },
    DismissUpdate {
        version: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    AddDevice {
        device: ble::BleDeviceInfo,
        reply: oneshot::Sender<Result<MonitorSnapshot, String>>,
    },
    RemoveDevice {
        id: String,
        reply: oneshot::Sender<Result<MonitorSnapshot, String>>,
    },
    SetDeviceDisplayName {
        id: String,
        display_name: Option<String>,
        reply: oneshot::Sender<Result<MonitorSnapshot, String>>,
    },
    SetPartLabel {
        id: String,
        source_description: Option<String>,
        label: Option<String>,
        reply: oneshot::Sender<Result<MonitorSnapshot, String>>,
    },
    SetPartHidden {
        id: String,
        part: String,
        hidden: bool,
        reply: oneshot::Sender<Result<MonitorSnapshot, String>>,
    },
    SetDeviceCollapsed {
        id: String,
        collapsed: bool,
        reply: oneshot::Sender<Result<MonitorSnapshot, String>>,
    },
    ReorderDevices {
        ids: Vec<String>,
        reply: oneshot::Sender<Result<MonitorSnapshot, String>>,
    },
    Reload {
        reply: oneshot::Sender<Result<MonitorSnapshot, String>>,
    },
    BatteryInfo(ble::BatteryInfoNotificationEvent),
    MonitorStatus(ble::BatteryMonitorStatusEvent),
    Poll {
        reply: oneshot::Sender<Result<(), String>>,
    },
    PollBatchResult {
        token: u64,
        results: Vec<(String, Result<Vec<ble::BatteryInfo>, String>)>,
    },
    MonitorStarted {
        token: u64,
        id: String,
        session_id: u64,
        infos: Vec<ble::BatteryInfo>,
    },
    MonitorFailed {
        token: u64,
        id: String,
        error: ble::MonitorStartError,
    },
    RetryMonitor {
        token: u64,
        id: String,
        attempt: usize,
    },
    RetryDevicePersistence {
        generation: u64,
    },
}

#[derive(Clone)]
struct PersistedValues {
    config: Option<Value>,
    devices: Option<Value>,
}

fn persist_snapshot_values(
    persisted: &mut PersistedValues,
    candidate: &MonitorSnapshot,
    save_config: bool,
    save_devices: bool,
    mut write: impl FnMut(&str, &str, Option<Value>) -> Result<(), String>,
) -> Result<(), String> {
    let devices = if save_devices {
        Some(serde_json::to_value(&candidate.devices).map_err(|error| error.to_string())?)
    } else {
        None
    };
    if save_config
        && let Err(error) = write(CONFIG_FILENAME, CONFIG_KEY, Some(candidate.config.clone()))
    {
        if let Err(compensation_error) =
            write(CONFIG_FILENAME, CONFIG_KEY, persisted.config.clone())
        {
            log::error!("event=config_restore_failed error={compensation_error}");
        }
        return Err(error);
    }
    if let Some(devices) = devices.as_ref()
        && let Err(error) = write(DEVICES_FILENAME, DEVICES_KEY, Some(devices.clone()))
    {
        if let Err(compensation_error) =
            write(DEVICES_FILENAME, DEVICES_KEY, persisted.devices.clone())
        {
            log::error!("event=devices_restore_failed error={compensation_error}");
        }
        if save_config
            && let Err(compensation_error) =
                write(CONFIG_FILENAME, CONFIG_KEY, persisted.config.clone())
        {
            log::error!(
                "event=config_restore_failed reason=device_save_failure error={compensation_error}"
            );
        }
        return Err(error);
    }
    if save_config {
        persisted.config = Some(candidate.config.clone());
    }
    if let Some(devices) = devices {
        persisted.devices = Some(devices);
    }
    Ok(())
}

const MONITOR_RETRY_DELAYS: [u64; 4] = [2, 5, 10, 30];

#[derive(Default)]
struct MonitorRetryState {
    attempts: HashMap<String, usize>,
    pending: HashMap<String, usize>,
}

impl MonitorRetryState {
    fn clear(&mut self) {
        self.attempts.clear();
        self.pending.clear();
    }

    fn succeeded(&mut self, id: &str) {
        self.attempts.remove(id);
        self.pending.remove(id);
    }

    fn failed(&mut self, id: &str) -> Option<(usize, Duration)> {
        if self.pending.contains_key(id) {
            return None;
        }
        let attempt = self.attempts.entry(id.to_string()).or_default();
        let delay = MONITOR_RETRY_DELAYS[(*attempt).min(MONITOR_RETRY_DELAYS.len() - 1)];
        *attempt += 1;
        self.pending.insert(id.to_string(), *attempt);
        Some((*attempt, Duration::from_secs(delay)))
    }

    fn take_due(&mut self, id: &str, attempt: usize) -> bool {
        if self.pending.get(id).copied() != Some(attempt) {
            return false;
        }
        self.pending.remove(id);
        true
    }
}

fn schedule_monitor_retry(
    tx: mpsc::Sender<Request>,
    token: u64,
    id: String,
    attempt: usize,
    delay: Duration,
) {
    tauri::async_runtime::spawn(send_monitor_retry_after(tx, token, id, attempt, delay));
}

async fn send_monitor_retry_after(
    tx: mpsc::Sender<Request>,
    token: u64,
    id: String,
    attempt: usize,
    delay: Duration,
) {
    tokio::time::sleep(delay).await;
    let _ = tx.send(Request::RetryMonitor { token, id, attempt }).await;
}

async fn run_monitor_start<F>(
    start: F,
) -> Result<ble::BatteryMonitorStartResult, ble::MonitorStartError>
where
    F: Future<Output = Result<ble::BatteryMonitorStartResult, ble::MonitorStartError>>,
{
    tokio::time::timeout(Duration::from_secs(30), start)
        .await
        .unwrap_or_else(|_| {
            Err(ble::MonitorStartError::Transient(
                "Battery monitor start timed out".to_string(),
            ))
        })
}

#[derive(Clone)]
struct MonitorService {
    tx: mpsc::Sender<Request>,
    cache: Arc<RwLock<MonitorSnapshot>>,
    wake: Arc<Notify>,
}

static SERVICE: OnceLock<MonitorService> = OnceLock::new();

fn default_tray_components() -> Value {
    #[cfg(windows)]
    if !crate::taskbar::supported() {
        return json!(["appIcon"]);
    }
    json!(["roleLabel", "batteryIcon", "batteryPercent"])
}

fn default_config() -> Value {
    json!({
        "theme": "dark",
        "logLevel": crate::diagnostics::LogLevel::default_level(),
        "fetchInterval": DEFAULT_FETCH_INTERVAL,
        "autoStart": false,
        "updateCheckEnabled": false,
        "autoCollapseDisconnectedDevices": false,
        "externalBatterySnapshot": false,
        "pushNotification": false,
        "pushNotificationWhen": {
            "low_battery": true,
            "high_battery": true,
            "connected": true,
            "disconnected": true
        },
        "lowBatteryThreshold": LOW_BATTERY_DEFAULT,
        "ignoreZeroPercent": true,
        "highBatteryThreshold": HIGH_BATTERY_DEFAULT,
        "manualWindowPositioning": false,
        "pinWindow": false,
        "windowPosition": {"x": 0, "y": 0},
        "chartRangeMs": 0,
        "chartSmoothingWindowSize": 30 * 60 * 1000_i64,
        "chartCustomRange": Value::Null,
        "trayIconComponents": default_tray_components()
    })
}

fn object_or_empty(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn merge_object_values(base: &Value, patch: &Value) -> Value {
    let mut merged = object_or_empty(Some(base));
    for (key, value) in object_or_empty(Some(patch)) {
        merged.insert(key, value);
    }
    Value::Object(merged)
}

fn finite_rounded(value: Option<&Value>, fallback: u8, min: u8, max: u8) -> u8 {
    let Some(number) = value.and_then(Value::as_f64) else {
        return fallback;
    };
    if !number.is_finite() {
        return fallback;
    }
    number.round().clamp(f64::from(min), f64::from(max)) as u8
}

fn dismissed_versions(raw: Option<Value>) -> Vec<String> {
    raw.and_then(|value| value.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|value| value.as_str().map(str::to_string))
        .collect()
}

fn normalize_config(raw: Option<Value>) -> Value {
    let defaults = default_config();
    let raw_object = object_or_empty(raw.as_ref());
    let mut result = object_or_empty(Some(&defaults));
    for (key, value) in raw_object {
        result.insert(key, value);
    }
    result.remove("taskbarBattery");
    let components = result.get_mut("trayIconComponents").unwrap();
    let mut seen = 0u8;
    if let Some(values) = components.as_array_mut() {
        let count = values.len();
        values.retain(|value| {
            if !value.is_string() {
                return false;
            }
            let Ok(component) = crate::tray_battery_payload::TrayIconComponent::deserialize(value)
            else {
                return false;
            };
            let bit = 1 << component as u8;
            let unique = seen & bit == 0;
            seen |= bit;
            unique
        });
        if !values.is_empty() && count != values.len() {
            log::warn!("event=invalid_tray_components action=remove_invalid");
        }
    }
    if seen == 0 {
        log::warn!("event=invalid_tray_components action=use_default");
        *components = default_tray_components();
    }
    if crate::diagnostics::config_level(&Value::Object(result.clone())).is_err() {
        log::warn!("event=invalid_log_level action=use_default");
        result.insert(
            "logLevel".into(),
            json!(crate::diagnostics::LogLevel::default_level()),
        );
    }

    if !result
        .get("updateCheckEnabled")
        .is_some_and(Value::is_boolean)
    {
        result.insert("updateCheckEnabled".to_string(), json!(false));
    }

    let default_flags = defaults
        .get("pushNotificationWhen")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let raw_flags = result
        .get("pushNotificationWhen")
        .cloned()
        .unwrap_or(Value::Null);
    result.insert(
        "pushNotificationWhen".to_string(),
        merge_object_values(&default_flags, &raw_flags),
    );

    let default_position = defaults
        .get("windowPosition")
        .cloned()
        .unwrap_or_else(|| json!({"x": 0, "y": 0}));
    let raw_position = result.get("windowPosition").cloned().unwrap_or(Value::Null);
    result.insert(
        "windowPosition".to_string(),
        merge_object_values(&default_position, &raw_position),
    );

    let low = finite_rounded(
        result.get("lowBatteryThreshold"),
        LOW_BATTERY_DEFAULT,
        1,
        98,
    );
    let high = finite_rounded(
        result.get("highBatteryThreshold"),
        HIGH_BATTERY_DEFAULT,
        1,
        99,
    );
    if low < high {
        result.insert("lowBatteryThreshold".to_string(), json!(low));
        result.insert("highBatteryThreshold".to_string(), json!(high));
    } else {
        result.insert(
            "lowBatteryThreshold".to_string(),
            json!(LOW_BATTERY_DEFAULT),
        );
        result.insert(
            "highBatteryThreshold".to_string(),
            json!(HIGH_BATTERY_DEFAULT),
        );
    }

    let valid_interval = match result.get("fetchInterval") {
        Some(Value::String(value)) if value == "auto" => true,
        Some(Value::Number(value)) => value.as_u64().is_some(),
        _ => false,
    };
    if !valid_interval {
        result.insert("fetchInterval".to_string(), json!(DEFAULT_FETCH_INTERVAL));
    }

    Value::Object(result)
}

fn config_fetch_interval(config: &Value) -> Option<u64> {
    match config.get("fetchInterval") {
        Some(Value::String(value)) if value == "auto" => None,
        Some(Value::Number(value)) => value.as_u64(),
        _ => None,
    }
}

fn config_bool(config: &Value, key: &str, default: bool) -> bool {
    config.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn config_threshold(config: &Value, key: &str, default: u8) -> u8 {
    finite_rounded(config.get(key), default, 1, 99)
}

fn sync_autostart(app: &AppHandle, config: &Value) {
    let desired = config_bool(config, "autoStart", false);
    let manager = app.autolaunch();
    match manager.is_enabled() {
        Ok(enabled) if enabled != desired => {
            let result = if desired {
                manager.enable()
            } else {
                manager.disable()
            };
            if let Err(error) = result {
                log::warn!("event=autostart_update_failed error={error}");
            }
        }
        Err(error) => log::warn!("event=autostart_read_failed error={error}"),
        _ => {}
    }
}

fn config_notification_enabled(config: &Value, key: &str) -> bool {
    config
        .get("pushNotificationWhen")
        .and_then(Value::as_object)
        .and_then(|flags| flags.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn trim_optional(value: Option<String>) -> Option<String> {
    value.and_then(|value| {
        let trimmed = value.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    })
}

fn unwrap_device_id(value: &str) -> String {
    if value.starts_with("DeviceId(\"") && value.ends_with("\")") && value.len() > 11 {
        value[10..value.len() - 2].to_string()
    } else {
        value.to_string()
    }
}

fn valid_level(value: Option<&Value>) -> Option<u8> {
    value
        .and_then(Value::as_u64)
        .filter(|value| *value <= 100)
        .map(|value| value as u8)
}

fn valid_timestamp(value: Option<&Value>) -> Option<u64> {
    value.and_then(Value::as_u64)
}

fn normalize_battery_infos(value: Option<&Value>) -> Vec<MonitorBatteryInfo> {
    let Some(infos) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut result: Vec<MonitorBatteryInfo> = Vec::with_capacity(infos.len());
    for object in infos.iter().filter_map(Value::as_object) {
        let description = object
            .get("user_description")
            .or_else(|| object.get("user_descriptor"))
            .and_then(Value::as_str);
        let part_id = object
            .get("part_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                ble::disambiguated_part_id(
                    description,
                    result.iter().map(|info| info.user_description.as_deref()),
                )
            });
        result.push(MonitorBatteryInfo {
            battery_level: valid_level(object.get("battery_level")),
            user_description: description.map(str::to_owned),
            part_id,
            observed_at_unix_ms: valid_timestamp(object.get("observed_at_unix_ms")),
            last_read_succeeded: false,
        });
    }
    result
}

fn known_device_key(key: &str) -> bool {
    matches!(
        key,
        "id" | "name"
            | "displayName"
            | "batteryInfos"
            | "isDisconnected"
            | "isCollapsed"
            | "connectionStatusKnown"
            | "connectionObservedAtUnixMs"
            | "batteryPartLabels"
            | "hiddenBatteryParts"
            | "trayBatteryParts"
    )
}

fn hidden_parts(object: &Map<String, Value>, infos: &[MonitorBatteryInfo]) -> BTreeSet<String> {
    if let Some(parts) = object.get("hiddenBatteryParts") {
        let Some(parts) = parts.as_array() else {
            log::warn!("event=invalid_hidden_battery_parts");
            return BTreeSet::new();
        };
        return parts
            .iter()
            .filter_map(|part| {
                let value = part.as_str();
                if value.is_none() {
                    log::warn!("event=invalid_hidden_battery_part");
                }
                value.map(str::to_owned)
            })
            .collect();
    }
    let Some(selected) = object
        .get("trayBatteryParts")
        .and_then(|value| Vec::<&str>::deserialize(value).ok())
        .filter(|parts| parts.len() <= 2 && (parts.len() < 2 || parts[0] != parts[1]))
    else {
        return BTreeSet::new();
    };
    infos
        .iter()
        .filter(|info| !selected.contains(&default_part_name(info.user_description.as_deref())))
        .map(|info| info.id().to_owned())
        .collect()
}

pub fn normalize_devices(raw: Option<Value>) -> Vec<MonitorDevice> {
    raw.and_then(|value| value.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .map(|raw| {
            let object = raw.as_object().cloned().unwrap_or_default();
            let id = object
                .get("id")
                .and_then(Value::as_str)
                .map(unwrap_device_id)
                .unwrap_or_default();
            let name = object
                .get("name")
                .and_then(Value::as_str)
                .map(unwrap_device_id)
                .unwrap_or_default();
            let display_name = object
                .get("displayName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned);
            let battery_part_labels = object
                .get("batteryPartLabels")
                .and_then(Value::as_object)
                .map(|labels| {
                    labels
                        .iter()
                        .filter_map(|(key, value)| {
                            let value = value.as_str()?.trim();
                            (!value.is_empty()).then(|| (key.clone(), value.to_string()))
                        })
                        .collect::<HashMap<String, String>>()
                })
                .filter(|labels| !labels.is_empty());
            let extra = object
                .clone()
                .into_iter()
                .filter(|(key, _)| !known_device_key(key))
                .collect();
            let battery_infos = normalize_battery_infos(object.get("batteryInfos"));
            MonitorDevice {
                id,
                name,
                display_name,
                hidden_battery_parts: hidden_parts(&object, &battery_infos),
                battery_infos,
                is_disconnected: true,
                is_collapsed: object
                    .get("isCollapsed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                connection_status_known: Some(false),
                connection_observed_at_unix_ms: None,
                battery_part_labels,
                extra,
            }
        })
        .collect()
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn annotate_infos(infos: &[ble::BatteryInfo], observed_at: u64) -> Vec<MonitorBatteryInfo> {
    infos
        .iter()
        .map(|info| {
            let battery_level = info.battery_level.filter(|level| *level <= 100);
            MonitorBatteryInfo {
                battery_level,
                user_description: info.user_description.clone(),
                part_id: info.part_id.clone(),
                observed_at_unix_ms: battery_level.map(|_| observed_at),
                last_read_succeeded: battery_level.is_some(),
            }
        })
        .collect()
}

fn merge_infos(
    previous: &[MonitorBatteryInfo],
    next: &[MonitorBatteryInfo],
) -> Vec<MonitorBatteryInfo> {
    next.iter()
        .map(|info| {
            if info.battery_level.is_some() {
                return info.clone();
            }
            let mut merged = previous
                .iter()
                .find(|old| old.id() == info.id())
                .unwrap_or(info)
                .clone();
            merged.last_read_succeeded = false;
            merged
        })
        .collect()
}

fn upsert_info(
    previous: &[MonitorBatteryInfo],
    info: MonitorBatteryInfo,
) -> Vec<MonitorBatteryInfo> {
    let Some(index) = previous.iter().position(|old| old.id() == info.id()) else {
        return previous.iter().cloned().chain([info]).collect();
    };
    let mut result = previous.to_vec();
    if info.battery_level.is_some() {
        result[index] = info;
    } else {
        result[index].last_read_succeeded = false;
    }
    result
}

fn mark_infos_failed(infos: &[MonitorBatteryInfo]) -> Vec<MonitorBatteryInfo> {
    infos
        .iter()
        .cloned()
        .map(|mut info| {
            info.last_read_succeeded = false;
            info
        })
        .collect()
}

fn apply_collapse(device: &mut MonitorDevice, auto_collapse: bool) {
    if auto_collapse && device.is_disconnected {
        device.is_collapsed = true;
    } else if auto_collapse && !device.is_disconnected && device.is_collapsed {
        device.is_collapsed = false;
    }
}

fn display_name(device: &MonitorDevice) -> &str {
    device
        .display_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(&device.name)
}

fn default_part_name(description: Option<&str>) -> &str {
    description.unwrap_or("Central")
}

fn part_display_name(device: &MonitorDevice, description: Option<&str>) -> String {
    let key = description.unwrap_or("Central");
    device
        .battery_part_labels
        .as_ref()
        .and_then(|labels| labels.get(key))
        .map(|label| label.trim())
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| default_part_name(description))
        .to_string()
}

fn notification_low_state(
    infos: &[MonitorBatteryInfo],
    threshold: u8,
    ignore_zero: bool,
) -> Vec<bool> {
    infos
        .iter()
        .map(|info| {
            info.battery_level
                .map(|level| level <= threshold && (!ignore_zero || level != 0))
                .unwrap_or(false)
        })
        .collect()
}

fn notification_high_state(infos: &[MonitorBatteryInfo], threshold: u8) -> Vec<bool> {
    infos
        .iter()
        .map(|info| {
            info.battery_level
                .map(|level| level >= threshold)
                .unwrap_or(false)
        })
        .collect()
}

fn edge_notification_messages(
    config: &Value,
    device: &MonitorDevice,
    previous: &[MonitorBatteryInfo],
    current: &[MonitorBatteryInfo],
) -> Vec<String> {
    if !config_bool(config, "pushNotification", false) {
        return Vec::new();
    }
    let low_threshold = config_threshold(config, "lowBatteryThreshold", LOW_BATTERY_DEFAULT);
    let high_threshold = config_threshold(config, "highBatteryThreshold", HIGH_BATTERY_DEFAULT);
    let ignore_zero = config_bool(config, "ignoreZeroPercent", true);
    let low_previous = notification_low_state(previous, low_threshold, ignore_zero);
    let low_current = notification_low_state(current, low_threshold, ignore_zero);
    let high_previous = notification_high_state(previous, high_threshold);
    let high_current = notification_high_state(current, high_threshold);

    let mut messages = Vec::new();
    let mut notify = |enabled_key: &str,
                      previous_state: &[bool],
                      current_state: &[bool],
                      verb: &str,
                      threshold: u8| {
        if !config_notification_enabled(config, enabled_key) {
            return;
        }
        for index in 0..current_state.len().min(previous_state.len()) {
            if previous_state[index] || !current_state[index] {
                continue;
            }
            let part = &current[index];
            if device.is_part_hidden(part) {
                continue;
            }
            let description = part.user_description.as_deref();
            let label = part_display_name(device, description);
            let suffix = if current.len() >= 2 || label != default_part_name(description) {
                format!(" {label}")
            } else {
                String::new()
            };
            let message = format!(
                "{}{} battery {} {}%.",
                display_name(device),
                suffix,
                verb,
                threshold
            );
            messages.push(message);
        }
    };

    notify(
        "low_battery",
        &low_previous,
        &low_current,
        "dropped below",
        low_threshold,
    );
    notify(
        "high_battery",
        &high_previous,
        &high_current,
        "reached",
        high_threshold,
    );
    messages
}

fn send_notification(app: &AppHandle, message: String) {
    log::info!("event=notification message={message}");
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = crate::notification::send_notification(app, message, None).await {
            log::warn!("event=notification_send_failed error={error}");
        }
    });
}

fn emit_edge_notifications(
    app: &AppHandle,
    config: &Value,
    device: &MonitorDevice,
    previous: &[MonitorBatteryInfo],
    current: &[MonitorBatteryInfo],
) {
    for message in edge_notification_messages(config, device, previous, current) {
        send_notification(app, message);
    }
}

fn emit_connection_notification(
    app: &AppHandle,
    config: &Value,
    device: &MonitorDevice,
    connected: bool,
) {
    log::info!(
        "event=connection_changed device_ref={} connected={connected}",
        crate::diagnostics::device_ref(&device.id)
    );
    if !config_bool(config, "pushNotification", false) {
        return;
    }
    let key = if connected {
        "connected"
    } else {
        "disconnected"
    };
    if !config_notification_enabled(config, key) {
        return;
    }
    let message = if connected {
        format!("{} has been connected.", display_name(device))
    } else {
        format!("{} has been disconnected.", display_name(device))
    };
    send_notification(app, message);
}

fn history_records(infos: &[MonitorBatteryInfo], timestamp: &str) -> Vec<HistoryRecord> {
    infos
        .iter()
        .filter_map(|info| {
            Some(HistoryRecord {
                timestamp: timestamp.to_string(),
                user_description: info.id().to_owned(),
                battery_level: i32::from(info.battery_level?),
            })
        })
        .collect()
}

fn record_history(app: &AppHandle, device: &MonitorDevice, infos: &[MonitorBatteryInfo]) {
    let Ok(timestamp) = history::current_timestamp_rfc3339() else {
        log::warn!(
            "event=history_timestamp_failed device_ref={}",
            crate::diagnostics::device_ref(&device.id)
        );
        return;
    };
    let pending = history_records(infos, &timestamp);
    if pending.is_empty() {
        return;
    }
    let mut records = Vec::new();
    let mut epoch = None;
    for record in pending {
        match history::append_battery_history_record(
            app,
            &device.name,
            &device.id,
            &record.timestamp,
            &record.user_description,
            record.battery_level,
        ) {
            Ok(receipt) => {
                epoch = Some(receipt.epoch);
                records.push(SequencedHistoryRecord {
                    record,
                    sequence: receipt.sequence,
                });
            }
            Err(error) => {
                log::warn!(
                    "event=history_append_failed device_ref={} error={error}",
                    crate::diagnostics::device_ref(&device.id)
                );
            }
        }
    }
    if !records.is_empty() && crate::window::main_window_requested(app) {
        let _ = app.emit_to(
            "main",
            HISTORY_EVENT,
            HistoryEvent {
                device_id: device.id.clone(),
                epoch: epoch.unwrap_or_default(),
                records,
            },
        );
    }
}

fn service() -> Result<MonitorService, String> {
    SERVICE
        .get()
        .cloned()
        .ok_or_else(|| "Monitor service is not initialized".to_string())
}

pub fn current_config(_app: &AppHandle) -> Value {
    SERVICE
        .get()
        .and_then(|service| {
            service
                .cache
                .read()
                .ok()
                .map(|snapshot| snapshot.config.clone())
        })
        .unwrap_or_else(default_config)
}

pub fn current_snapshot() -> Option<MonitorSnapshot> {
    SERVICE
        .get()
        .and_then(|service| service.cache.read().ok().map(|snapshot| snapshot.clone()))
}

pub fn on_battery_info_notification(payload: ble::BatteryInfoNotificationEvent) {
    let Some(service) = SERVICE.get() else {
        return;
    };
    enqueue_observation(service, Request::BatteryInfo(payload));
}

pub fn on_battery_monitor_status(payload: ble::BatteryMonitorStatusEvent) {
    let Some(service) = SERVICE.get() else {
        return;
    };
    enqueue_observation(service, Request::MonitorStatus(payload));
}

fn enqueue_observation(service: &MonitorService, request: Request) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static DROPPED: AtomicU64 = AtomicU64::new(0);
    match service.tx.try_send(request) {
        Ok(()) => {
            let count = DROPPED.swap(0, Ordering::Relaxed);
            if count > 0 {
                log::info!("event=monitor_queue_recovered dropped={count}");
            }
        }
        Err(error) => {
            let reason = if matches!(&error, mpsc::error::TrySendError::Full(_)) {
                "full"
            } else {
                "closed"
            };
            let (kind, id, session) = match error.into_inner() {
                Request::BatteryInfo(event) => ("battery_info", event.id, event.session_id),
                Request::MonitorStatus(event) => ("monitor_status", event.id, event.session_id),
                _ => unreachable!(),
            };
            let count = DROPPED.fetch_add(1, Ordering::Relaxed) + 1;
            let level = if count == 1 {
                log::Level::Warn
            } else {
                log::Level::Debug
            };
            log::log!(
                level,
                "event=monitor_queue_drop reason={reason} kind={kind} device_ref={} session_id={session} dropped={count}",
                crate::diagnostics::device_ref(&id)
            );
        }
    }
}

impl MonitorSnapshot {
    pub(super) fn from_storage(config: Option<Value>, devices: Option<Value>) -> Self {
        Self {
            revision: 1,
            config: normalize_config(config),
            devices: normalize_devices(devices),
        }
    }
}

pub fn initialize(app: &AppHandle) -> Result<(), String> {
    if SERVICE.get().is_some() {
        return Ok(());
    }

    let stored_config = storage::load_store_value(app, CONFIG_FILENAME, CONFIG_KEY)?;
    let stored_devices = storage::load_store_value(app, DEVICES_FILENAME, DEVICES_KEY)?;
    let snapshot = MonitorSnapshot::from_storage(stored_config.clone(), stored_devices.clone());
    crate::diagnostics::update_identities(&snapshot.devices);
    crate::diagnostics::apply_config(app, &snapshot.config);
    #[cfg(windows)]
    if !cfg!(debug_assertions)
        && config_bool(&snapshot.config, "autoStart", false)
        && let Err(error) = windows_autostart::restore_missing_entry(&app.package_info().name)
    {
        log::warn!("event=autostart_restore_failed error={error}");
    }
    let cache = Arc::new(RwLock::new(snapshot.clone()));
    let wake = Arc::new(Notify::new());
    let (tx, rx) = mpsc::channel(256);
    let service = MonitorService {
        tx: tx.clone(),
        cache: cache.clone(),
        wake: wake.clone(),
    };
    SERVICE
        .set(service.clone())
        .map_err(|_| "Monitor service was initialized concurrently".to_string())?;

    let initial_app = app.clone();
    let initial_snapshot = snapshot.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) =
            crate::external_integration::publish_monitor_snapshot(&initial_app, &initial_snapshot)
                .await
        {
            log::warn!("event=external_snapshot_initial_publish_failed error={error}");
        }
    });

    let actor_app = app.clone();
    tauri::async_runtime::spawn(actor_loop(
        actor_app,
        snapshot,
        PersistedValues {
            config: stored_config,
            devices: stored_devices,
        },
        cache,
        tx.clone(),
        rx,
        wake,
    ));
    tauri::async_runtime::spawn(scheduler_loop(service));
    Ok(())
}

async fn scheduler_loop(service: MonitorService) {
    loop {
        let interval = service
            .cache
            .read()
            .ok()
            .and_then(|snapshot| config_fetch_interval(&snapshot.config));
        match interval {
            Some(milliseconds) => {
                let (reply_tx, reply_rx) = oneshot::channel();
                if service
                    .tx
                    .send(Request::Poll { reply: reply_tx })
                    .await
                    .is_err()
                {
                    return;
                }
                let _ = reply_rx.await;
                let duration = Duration::from_millis(milliseconds.max(1));
                tokio::select! {
                    _ = tokio::time::sleep(duration) => {}
                    _ = service.wake.notified() => {}
                }
            }
            None => {
                service.wake.notified().await;
            }
        }
    }
}

async fn actor_loop(
    app: AppHandle,
    snapshot: MonitorSnapshot,
    persisted: PersistedValues,
    cache: Arc<RwLock<MonitorSnapshot>>,
    tx: mpsc::Sender<Request>,
    mut rx: mpsc::Receiver<Request>,
    wake: Arc<Notify>,
) {
    let mut core = MonitorCore {
        app,
        snapshot,
        persisted,
        cache,
        tx,
        active_monitors: HashSet::new(),
        active_monitor_sessions: HashMap::new(),
        starting_monitors: HashSet::new(),
        monitor_retries: MonitorRetryState::default(),
        device_persistence_dirty: false,
        device_retry_pending: false,
        device_retry_attempt: 0,
        device_retry_generation: 0,
        monitor_token: 0,
        poll_token: 0,
        poll_in_flight: false,
        wake,
    };
    core.schedule_reconfigure();

    while let Some(request) = rx.recv().await {
        match request {
            Request::UpdateConfig { patch, reply } => {
                let result = core.update_config(patch);
                let _ = reply.send(result);
            }
            Request::IsUpdateDismissed { version, reply } => {
                let result = core.is_update_dismissed(&version);
                let _ = reply.send(result);
            }
            Request::DismissUpdate { version, reply } => {
                let result = core.dismiss_update(&version);
                let _ = reply.send(result);
            }
            Request::AddDevice { device, reply } => {
                let result = core.add_device(device);
                let _ = reply.send(result);
            }
            Request::RemoveDevice { id, reply } => {
                let result = core.remove_device(&id);
                let _ = reply.send(result);
            }
            Request::SetDeviceDisplayName {
                id,
                display_name,
                reply,
            } => {
                let result = core.set_device_display_name(&id, display_name);
                let _ = reply.send(result);
            }
            Request::SetPartLabel {
                id,
                source_description,
                label,
                reply,
            } => {
                let result = core.set_part_label(&id, source_description.as_deref(), label);
                let _ = reply.send(result);
            }
            Request::SetPartHidden {
                id,
                part,
                hidden,
                reply,
            } => {
                let _ = reply.send(core.set_part_hidden(&id, part, hidden));
            }
            Request::SetDeviceCollapsed {
                id,
                collapsed,
                reply,
            } => {
                let result = core.set_device_collapsed(&id, collapsed);
                let _ = reply.send(result);
            }
            Request::ReorderDevices { ids, reply } => {
                let result = core.reorder_devices(ids);
                let _ = reply.send(result);
            }
            Request::Reload { reply } => {
                let result = core.reload();
                let _ = reply.send(result);
            }
            Request::BatteryInfo(payload) => {
                if let Err(error) = core.handle_battery_info(payload) {
                    log::warn!("event=battery_info_process_failed error={error}");
                }
            }
            Request::MonitorStatus(payload) => {
                if let Err(error) = core.handle_monitor_status(payload) {
                    log::warn!("event=monitor_status_process_failed error={error}");
                }
            }
            Request::Poll { reply } => {
                core.schedule_poll();
                let _ = reply.send(Ok(()));
            }
            Request::PollBatchResult { token, results } => {
                core.handle_poll_batch_result(token, results);
            }
            Request::MonitorStarted {
                token,
                id,
                session_id,
                infos,
            } => {
                core.handle_monitor_started(token, &id, session_id, &infos);
            }
            Request::MonitorFailed { token, id, error } => {
                core.handle_monitor_failed(token, &id, error);
            }
            Request::RetryMonitor { token, id, attempt } => {
                core.handle_monitor_retry(token, &id, attempt);
            }
            Request::RetryDevicePersistence { generation } => {
                core.retry_device_persistence(generation);
            }
        }
    }

    let _ = core.stop_all_monitors().await;
}

struct MonitorCore {
    app: AppHandle,
    snapshot: MonitorSnapshot,
    persisted: PersistedValues,
    cache: Arc<RwLock<MonitorSnapshot>>,
    tx: mpsc::Sender<Request>,
    active_monitors: HashSet<String>,
    active_monitor_sessions: HashMap<String, u64>,
    starting_monitors: HashSet<String>,
    monitor_retries: MonitorRetryState,
    device_persistence_dirty: bool,
    device_retry_pending: bool,
    device_retry_attempt: usize,
    device_retry_generation: u64,
    monitor_token: u64,
    poll_token: u64,
    poll_in_flight: bool,
    wake: Arc<Notify>,
}

fn is_current_monitor_session(
    active_sessions: &HashMap<String, u64>,
    device_id: &str,
    session_id: u64,
) -> bool {
    active_sessions.get(device_id).copied() == Some(session_id)
}

impl MonitorCore {
    fn is_update_dismissed(&self, version: &str) -> Result<bool, String> {
        let saved = storage::load_store_value(&self.app, CONFIG_FILENAME, DISMISSED_VERSIONS_KEY)?;
        Ok(dismissed_versions(saved)
            .iter()
            .any(|saved| saved == version))
    }

    fn dismiss_update(&self, version: &str) -> Result<(), String> {
        let saved = storage::load_store_value(&self.app, CONFIG_FILENAME, DISMISSED_VERSIONS_KEY)?;
        let mut versions = dismissed_versions(saved);
        if versions.iter().any(|saved| saved == version) {
            return Ok(());
        }
        versions.push(version.to_string());
        storage::save_store_value(
            &self.app,
            CONFIG_FILENAME,
            DISMISSED_VERSIONS_KEY,
            json!(versions),
        )
    }

    fn persist(
        &mut self,
        candidate: &MonitorSnapshot,
        save_config: bool,
        save_devices: bool,
    ) -> Result<(), String> {
        persist_snapshot_values(
            &mut self.persisted,
            candidate,
            save_config,
            save_devices,
            |filename, key, value| storage::write_store_value(&self.app, filename, key, value),
        )
    }

    fn commit_requested(
        &mut self,
        candidate: MonitorSnapshot,
        save_config: bool,
        save_devices: bool,
    ) -> Result<(), String> {
        let level_changed =
            self.snapshot.config.get("logLevel") != candidate.config.get("logLevel");
        self.persist(&candidate, save_config, save_devices)?;
        if save_devices {
            self.clear_device_persistence_retry();
        }
        self.snapshot = candidate;
        crate::diagnostics::update_identities(&self.snapshot.devices);
        if save_config && level_changed {
            crate::diagnostics::apply_config(&self.app, &self.snapshot.config);
        }
        self.broadcast();
        Ok(())
    }

    fn publish_observation(&mut self) {
        let candidate = self.snapshot.clone();
        match self.persist(&candidate, false, true) {
            Ok(()) => self.clear_device_persistence_retry(),
            Err(error) => {
                let level = if self.device_persistence_dirty {
                    log::Level::Debug
                } else {
                    log::Level::Warn
                };
                log::log!(level, "event=device_persistence_failed error={error}");
                self.device_persistence_dirty = true;
                self.schedule_device_persistence_retry();
            }
        }
        self.broadcast();
    }

    fn clear_device_persistence_retry(&mut self) {
        if self.device_persistence_dirty {
            log::info!(
                "event=device_persistence_recovered attempts={}",
                self.device_retry_attempt
            );
        }
        self.device_persistence_dirty = false;
        self.device_retry_pending = false;
        self.device_retry_attempt = 0;
        self.device_retry_generation = self.device_retry_generation.saturating_add(1);
    }

    fn schedule_device_persistence_retry(&mut self) {
        if self.device_retry_pending || !self.device_persistence_dirty {
            return;
        }
        let delay = MONITOR_RETRY_DELAYS[self
            .device_retry_attempt
            .min(MONITOR_RETRY_DELAYS.len() - 1)];
        self.device_retry_attempt = self.device_retry_attempt.saturating_add(1);
        self.device_retry_pending = true;
        self.device_retry_generation = self.device_retry_generation.saturating_add(1);
        let generation = self.device_retry_generation;
        log::debug!(
            "event=device_persistence_retry attempt={} delay_secs={delay}",
            self.device_retry_attempt
        );
        let tx = self.tx.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            let _ = tx
                .send(Request::RetryDevicePersistence { generation })
                .await;
        });
    }

    fn retry_device_persistence(&mut self, generation: u64) {
        if generation != self.device_retry_generation || !self.device_retry_pending {
            return;
        }
        self.device_retry_pending = false;
        let candidate = self.snapshot.clone();
        match self.persist(&candidate, false, true) {
            Ok(()) => self.clear_device_persistence_retry(),
            Err(error) => {
                log::debug!("event=device_persistence_retry_failed error={error}");
                self.schedule_device_persistence_retry();
            }
        }
    }

    fn broadcast(&mut self) {
        self.snapshot.revision = self.snapshot.revision.saturating_add(1);
        if let Ok(mut cache) = self.cache.write() {
            *cache = self.snapshot.clone();
        }
        if crate::window::main_window_requested(&self.app) {
            let _ = self.app.emit_to("main", STATE_EVENT, &self.snapshot);
        }
        let app = self.app.clone();
        let snapshot = self.snapshot.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(error) =
                crate::external_integration::publish_monitor_snapshot(&app, &snapshot).await
            {
                log::warn!("event=external_snapshot_publish_failed error={error}");
            }
            if let Err(error) = crate::tray_battery_payload::refresh(&app, &snapshot) {
                log::debug!("event=tray_payload_refresh_failed error={error}");
            }
        });
    }

    fn device_index(&self, id: &str) -> Option<usize> {
        self.snapshot
            .devices
            .iter()
            .position(|device| device.id == id)
    }

    fn auto_collapse(&self) -> bool {
        config_bool(
            &self.snapshot.config,
            "autoCollapseDisconnectedDevices",
            false,
        )
    }

    fn update_config(&mut self, patch: Value) -> Result<MonitorSnapshot, String> {
        crate::diagnostics::config_level(&patch)?;
        if patch.as_object().is_some_and(|p| {
            p.len() == 1 && p.get("logLevel") == self.snapshot.config.get("logLevel")
        }) {
            return Ok(self.snapshot.clone());
        }
        let previous_mode = config_fetch_interval(&self.snapshot.config);
        let previous_auto_collapse = self.auto_collapse();
        let mut candidate = self.snapshot.clone();
        let mut merged = merge_object_values(&self.snapshot.config, &patch);
        if let Some(object) = merged.as_object_mut() {
            for key in ["pushNotificationWhen", "windowPosition"] {
                if let Some(patch_value) = patch.get(key) {
                    let current_value = self.snapshot.config.get(key).unwrap_or(&Value::Null);
                    object.insert(
                        key.to_string(),
                        merge_object_values(current_value, patch_value),
                    );
                }
            }
        }
        candidate.config = normalize_config(Some(merged));
        let next_mode = config_fetch_interval(&candidate.config);
        if config_bool(&candidate.config, "autoCollapseDisconnectedDevices", false)
            && !previous_auto_collapse
        {
            for device in &mut candidate.devices {
                apply_collapse(device, true);
            }
        }
        self.commit_requested(candidate, true, true)?;
        if previous_mode != next_mode {
            self.schedule_reconfigure();
        }
        let config = self.snapshot.config.clone();
        if patch.get("autoStart").is_some() {
            sync_autostart(&self.app, &config);
        }
        crate::tray::sync_config(&self.app, &config);
        self.wake.notify_one();
        Ok(self.snapshot.clone())
    }

    fn add_device(&mut self, device: ble::BleDeviceInfo) -> Result<MonitorSnapshot, String> {
        if self
            .snapshot
            .devices
            .iter()
            .any(|registered| registered.id == device.id)
        {
            return Ok(self.snapshot.clone());
        }
        let disconnected = true;
        let mut registered = MonitorDevice {
            id: device.id.clone(),
            name: device.name,
            display_name: None,
            battery_infos: Vec::new(),
            is_disconnected: disconnected,
            is_collapsed: disconnected && self.auto_collapse(),
            connection_status_known: Some(false),
            connection_observed_at_unix_ms: None,
            battery_part_labels: None,
            hidden_battery_parts: BTreeSet::new(),
            extra: Map::new(),
        };
        apply_collapse(&mut registered, self.auto_collapse());
        let mut candidate = self.snapshot.clone();
        candidate.devices.push(registered);
        self.commit_requested(candidate, false, true)?;
        if config_fetch_interval(&self.snapshot.config).is_none() {
            self.schedule_reconfigure();
        } else {
            self.schedule_poll();
        }
        Ok(self.snapshot.clone())
    }

    fn remove_device(&mut self, id: &str) -> Result<MonitorSnapshot, String> {
        let Some(index) = self.device_index(id) else {
            return Ok(self.snapshot.clone());
        };
        let mut candidate = self.snapshot.clone();
        candidate.devices.remove(index);
        self.commit_requested(candidate, false, true)?;
        let was_active = self.active_monitors.remove(id);
        let session_id = self.active_monitor_sessions.remove(id);
        if was_active || session_id.is_some() {
            self.spawn_stop_monitor(id.to_string(), session_id);
        }
        self.schedule_reconfigure();
        Ok(self.snapshot.clone())
    }

    fn set_device_display_name(
        &mut self,
        id: &str,
        display_name_value: Option<String>,
    ) -> Result<MonitorSnapshot, String> {
        let Some(index) = self.device_index(id) else {
            return Err(format!("Device not found: {id}"));
        };
        let default_name = self.snapshot.devices[index].name.clone();
        let display_name_value = trim_optional(display_name_value);
        let mut candidate = self.snapshot.clone();
        candidate.devices[index].display_name =
            display_name_value.filter(|display_name| display_name != &default_name);
        self.commit_requested(candidate, false, true)?;
        Ok(self.snapshot.clone())
    }

    fn set_part_label(
        &mut self,
        id: &str,
        source_description: Option<&str>,
        label: Option<String>,
    ) -> Result<MonitorSnapshot, String> {
        let Some(index) = self.device_index(id) else {
            return Err(format!("Device not found: {id}"));
        };
        let key = source_description.unwrap_or("Central").to_string();
        let default_name = source_description.unwrap_or("Central");
        let label = trim_optional(label).filter(|label| label != default_name);
        let mut candidate = self.snapshot.clone();
        let device = &mut candidate.devices[index];
        let labels = device.battery_part_labels.get_or_insert_with(HashMap::new);
        match label {
            Some(label) => {
                labels.insert(key, label);
            }
            None => {
                labels.remove(&key);
            }
        }
        if labels.is_empty() {
            device.battery_part_labels = None;
        }
        self.commit_requested(candidate, false, true)?;
        Ok(self.snapshot.clone())
    }

    fn set_part_hidden(
        &mut self,
        id: &str,
        part: String,
        hidden: bool,
    ) -> Result<MonitorSnapshot, String> {
        let Some(index) = self.device_index(id) else {
            return Err(format!("Device not found: {id}"));
        };
        let mut candidate = self.snapshot.clone();
        candidate.devices[index].set_part_hidden(part, hidden)?;
        self.commit_requested(candidate, false, true)?;
        Ok(self.snapshot.clone())
    }

    fn set_device_collapsed(
        &mut self,
        id: &str,
        collapsed: bool,
    ) -> Result<MonitorSnapshot, String> {
        let Some(index) = self.device_index(id) else {
            return Err(format!("Device not found: {id}"));
        };
        let mut candidate = self.snapshot.clone();
        candidate.devices[index].is_collapsed = collapsed;
        self.commit_requested(candidate, false, true)?;
        Ok(self.snapshot.clone())
    }

    fn reorder_devices(&mut self, ids: Vec<String>) -> Result<MonitorSnapshot, String> {
        let expected: HashSet<&str> = self
            .snapshot
            .devices
            .iter()
            .map(|device| device.id.as_str())
            .collect();
        let actual: HashSet<&str> = ids.iter().map(String::as_str).collect();
        if ids.len() != expected.len() || actual != expected {
            return Err("Device order must contain every registered device exactly once".into());
        }
        let mut candidate = self.snapshot.clone();
        let mut by_id: HashMap<String, MonitorDevice> = candidate
            .devices
            .drain(..)
            .map(|device| (device.id.clone(), device))
            .collect();
        candidate.devices = ids.into_iter().filter_map(|id| by_id.remove(&id)).collect();
        self.commit_requested(candidate, false, true)?;
        Ok(self.snapshot.clone())
    }

    fn reload(&mut self) -> Result<MonitorSnapshot, String> {
        if config_fetch_interval(&self.snapshot.config).is_none() {
            self.schedule_reconfigure();
        } else {
            self.schedule_poll();
        }
        Ok(self.snapshot.clone())
    }

    fn schedule_reconfigure(&mut self) {
        self.monitor_token = self.monitor_token.saturating_add(1);
        let token = self.monitor_token;
        self.starting_monitors.clear();
        self.monitor_retries.clear();
        let desired: Vec<String> = if config_fetch_interval(&self.snapshot.config).is_none() {
            self.snapshot
                .devices
                .iter()
                .map(|device| device.id.clone())
                .collect()
        } else {
            Vec::new()
        };
        let previous_active: Vec<(String, Option<u64>)> = self
            .active_monitors
            .drain()
            .map(|id| {
                let session_id = self.active_monitor_sessions.remove(&id);
                (id, session_id)
            })
            .collect();
        let tx = self.tx.clone();
        tauri::async_runtime::spawn(async move {
            for (id, session_id) in previous_active {
                match session_id {
                    Some(session_id) => {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(10),
                            ble::stop_battery_notification_monitor_if_session(id, session_id),
                        )
                        .await;
                    }
                    None => {
                        let result = tokio::time::timeout(
                            Duration::from_secs(10),
                            ble::stop_battery_notification_monitor(id.clone()),
                        )
                        .await;
                        if let Ok(Err(error)) = result {
                            log::warn!(
                                "event=monitor_stop_failed device_ref={} error={error}",
                                crate::diagnostics::device_ref(&id)
                            );
                        }
                    }
                }
            }
            for id in desired {
                let _ = tx
                    .send(Request::RetryMonitor {
                        token,
                        id,
                        attempt: 0,
                    })
                    .await;
            }
        });
    }

    fn start_monitor(&mut self, id: &str) {
        if config_fetch_interval(&self.snapshot.config).is_some()
            || self.device_index(id).is_none()
            || self.active_monitors.contains(id)
            || !self.starting_monitors.insert(id.to_string())
        {
            return;
        }
        let app = self.app.clone();
        let tx = self.tx.clone();
        let id = id.to_string();
        let token = self.monitor_token;
        tauri::async_runtime::spawn(async move {
            let result = run_monitor_start(ble::start_battery_notification_monitor_with_session(
                app,
                id.clone(),
            ))
            .await;
            let request = match result {
                Ok(started) => Request::MonitorStarted {
                    token,
                    id,
                    session_id: started.session_id,
                    infos: started.battery_infos,
                },
                Err(error) => Request::MonitorFailed { token, id, error },
            };
            let _ = tx.send(request).await;
        });
    }

    fn handle_monitor_retry(&mut self, token: u64, id: &str, attempt: usize) {
        if token != self.monitor_token {
            return;
        }
        if attempt != 0 && !self.monitor_retries.take_due(id, attempt) {
            return;
        }
        self.start_monitor(id);
    }

    fn schedule_poll(&mut self) {
        if config_fetch_interval(&self.snapshot.config).is_none() || self.poll_in_flight {
            return;
        }
        self.poll_in_flight = true;
        self.poll_token = self.poll_token.saturating_add(1);
        let token = self.poll_token;
        let devices = self.snapshot.devices.clone();
        let tx = self.tx.clone();
        tauri::async_runtime::spawn(async move {
            let results = join_all(devices.iter().map(|device| {
                let id = device.id.clone();
                let disconnected = device.is_disconnected;
                async move { (id.clone(), read_poll_with_retries(&id, disconnected).await) }
            }))
            .await;
            let _ = tx.send(Request::PollBatchResult { token, results }).await;
        });
    }

    fn handle_poll_batch_result(
        &mut self,
        token: u64,
        results: Vec<(String, Result<Vec<ble::BatteryInfo>, String>)>,
    ) {
        if token != self.poll_token {
            return;
        }
        self.poll_in_flight = false;
        if config_fetch_interval(&self.snapshot.config).is_none() {
            return;
        }
        let mut changed = false;
        for (id, result) in results {
            changed |= self.apply_poll_result(&id, result);
        }
        if changed {
            self.publish_observation();
        }
    }

    fn handle_monitor_started(
        &mut self,
        token: u64,
        id: &str,
        session_id: u64,
        infos: &[ble::BatteryInfo],
    ) {
        if token != self.monitor_token
            || config_fetch_interval(&self.snapshot.config).is_some()
            || self.device_index(id).is_none()
        {
            self.spawn_stop_monitor(id.to_string(), Some(session_id));
            return;
        }
        self.starting_monitors.remove(id);
        log::info!(
            "event=monitor_started device_ref={} session_id={session_id} recovered={}",
            crate::diagnostics::device_ref(id),
            self.monitor_retries.attempts.contains_key(id)
        );
        self.monitor_retries.succeeded(id);
        self.active_monitors.insert(id.to_string());
        self.active_monitor_sessions
            .insert(id.to_string(), session_id);
        if self.apply_initial_infos(id, infos) {
            self.publish_observation();
        }
    }

    fn handle_monitor_failed(&mut self, token: u64, id: &str, error: ble::MonitorStartError) {
        if token != self.monitor_token || config_fetch_interval(&self.snapshot.config).is_some() {
            return;
        }
        if !self.starting_monitors.remove(id) || self.device_index(id).is_none() {
            return;
        }
        let level = if self.monitor_retries.attempts.contains_key(id) {
            log::Level::Debug
        } else {
            log::Level::Warn
        };
        log::log!(
            level,
            "event=monitor_start_failed device_ref={} error={error}",
            crate::diagnostics::device_ref(id)
        );
        if self.apply_monitor_failure(id) {
            self.publish_observation();
        }
        if matches!(error, ble::MonitorStartError::Transient(_))
            && let Some((attempt, delay)) = self.monitor_retries.failed(id)
        {
            log::debug!(
                "event=monitor_retry device_ref={} attempt={attempt} delay_secs={}",
                crate::diagnostics::device_ref(id),
                delay.as_secs()
            );
            schedule_monitor_retry(self.tx.clone(), token, id.to_string(), attempt, delay);
        }
    }

    fn spawn_stop_monitor(&self, id: String, session_id: Option<u64>) {
        tauri::async_runtime::spawn(async move {
            let device_ref = crate::diagnostics::device_ref(&id);
            let started = std::time::Instant::now();
            let timed_out = match session_id {
                Some(session_id) => tokio::time::timeout(
                    Duration::from_secs(10),
                    ble::stop_battery_notification_monitor_if_session(id, session_id),
                )
                .await
                .is_err(),
                None => tokio::time::timeout(
                    Duration::from_secs(10),
                    ble::stop_battery_notification_monitor(id),
                )
                .await
                .map(|result| {
                    if let Err(error) = result {
                        log::debug!(
                            "event=monitor_stop_failed device_ref={device_ref} error={error}"
                        );
                    }
                })
                .is_err(),
            };
            log::debug!(
                "event=monitor_stop_finished device_ref={device_ref} session_id={session_id:?} timed_out={timed_out} elapsed_ms={}",
                started.elapsed().as_millis()
            );
        });
    }

    async fn stop_all_monitors(&mut self) -> Result<(), String> {
        self.active_monitors.clear();
        self.active_monitor_sessions.clear();
        ble::stop_all_battery_monitors().await;
        Ok(())
    }

    fn apply_initial_infos(&mut self, id: &str, infos: &[ble::BatteryInfo]) -> bool {
        let Some(index) = self.device_index(id) else {
            return false;
        };
        let now = unix_now_ms();
        let annotated = annotate_infos(infos, now);
        let auto_collapse = self.auto_collapse();
        let device = &mut self.snapshot.devices[index];
        if annotated.is_empty() {
            device.battery_infos = mark_infos_failed(&device.battery_infos);
            device.is_disconnected = true;
        } else {
            device.battery_infos = merge_infos(&device.battery_infos, &annotated);
            device.is_disconnected = false;
        }
        device.connection_status_known = Some(true);
        device.connection_observed_at_unix_ms = Some(now);
        apply_collapse(device, auto_collapse);
        true
    }

    fn apply_monitor_failure(&mut self, id: &str) -> bool {
        let Some(index) = self.device_index(id) else {
            return false;
        };
        let auto_collapse = self.auto_collapse();
        let device = &mut self.snapshot.devices[index];
        device.battery_infos = mark_infos_failed(&device.battery_infos);
        device.is_disconnected = true;
        device.connection_status_known = Some(true);
        device.connection_observed_at_unix_ms = Some(unix_now_ms());
        apply_collapse(device, auto_collapse);
        true
    }

    fn apply_poll_result(
        &mut self,
        id: &str,
        result: Result<Vec<ble::BatteryInfo>, String>,
    ) -> bool {
        let Some(index) = self.device_index(id) else {
            return false;
        };
        let previous = self.snapshot.devices[index].clone();
        let now = unix_now_ms();
        match result {
            Ok(infos) => {
                let annotated = annotate_infos(&infos, now);
                record_history(&self.app, &previous, &annotated);
                emit_edge_notifications(
                    &self.app,
                    &self.snapshot.config,
                    &previous,
                    &previous.battery_infos,
                    &annotated,
                );
                let mut next = previous.clone();
                next.battery_infos = merge_infos(&previous.battery_infos, &annotated);
                next.is_disconnected = false;
                next.connection_status_known = Some(true);
                next.connection_observed_at_unix_ms = Some(now);
                apply_collapse(&mut next, self.auto_collapse());
                if previous.is_disconnected {
                    emit_connection_notification(&self.app, &self.snapshot.config, &next, true);
                }
                self.snapshot.devices[index] = next;
            }
            Err(error) => {
                log::debug!(
                    "event=poll_failed device_ref={} error={error}",
                    crate::diagnostics::device_ref(id)
                );
                let mut next = previous.clone();
                next.battery_infos = mark_infos_failed(&previous.battery_infos);
                next.is_disconnected = true;
                next.connection_status_known = Some(true);
                next.connection_observed_at_unix_ms = Some(now);
                apply_collapse(&mut next, self.auto_collapse());
                if !previous.is_disconnected {
                    emit_connection_notification(&self.app, &self.snapshot.config, &next, false);
                }
                self.snapshot.devices[index] = next;
            }
        }
        true
    }

    fn handle_battery_info(
        &mut self,
        payload: ble::BatteryInfoNotificationEvent,
    ) -> Result<(), String> {
        if config_fetch_interval(&self.snapshot.config).is_some()
            || !is_current_monitor_session(
                &self.active_monitor_sessions,
                &payload.id,
                payload.session_id,
            )
        {
            return Ok(());
        }
        let Some(index) = self.device_index(&payload.id) else {
            return Ok(());
        };
        let previous = self.snapshot.devices[index].clone();
        let now = unix_now_ms();
        let annotated = annotate_infos(&[payload.battery_info], now);
        record_history(&self.app, &previous, &annotated);
        let next_infos = upsert_info(&previous.battery_infos, annotated[0].clone());
        emit_edge_notifications(
            &self.app,
            &self.snapshot.config,
            &previous,
            &previous.battery_infos,
            &next_infos,
        );
        let mut next = previous;
        next.battery_infos = next_infos;
        next.is_disconnected = false;
        next.connection_status_known = Some(true);
        next.connection_observed_at_unix_ms = Some(now);
        apply_collapse(&mut next, self.auto_collapse());
        self.snapshot.devices[index] = next;
        self.publish_observation();
        Ok(())
    }

    fn handle_monitor_status(
        &mut self,
        payload: ble::BatteryMonitorStatusEvent,
    ) -> Result<(), String> {
        if config_fetch_interval(&self.snapshot.config).is_some()
            || !is_current_monitor_session(
                &self.active_monitor_sessions,
                &payload.id,
                payload.session_id,
            )
        {
            return Ok(());
        }
        let Some(index) = self.device_index(&payload.id) else {
            return Ok(());
        };
        let previous = self.snapshot.devices[index].clone();
        let now = unix_now_ms();
        let mut next = previous.clone();
        let next_disconnected = !payload.connected;
        if next_disconnected
            && previous
                .battery_infos
                .iter()
                .any(|info| info.last_read_succeeded)
        {
            next.battery_infos = mark_infos_failed(&previous.battery_infos);
        }
        if previous.is_disconnected == next_disconnected
            && previous.connection_status_known == Some(true)
        {
            next.connection_observed_at_unix_ms = Some(now);
            self.snapshot.devices[index] = next;
            self.publish_observation();
            return Ok(());
        }
        next.is_disconnected = next_disconnected;
        next.connection_status_known = Some(true);
        next.connection_observed_at_unix_ms = Some(now);
        apply_collapse(&mut next, self.auto_collapse());
        if previous.connection_status_known != Some(false)
            || previous.is_disconnected != next_disconnected
        {
            emit_connection_notification(
                &self.app,
                &self.snapshot.config,
                &next,
                payload.connected,
            );
        }
        self.snapshot.devices[index] = next;
        self.publish_observation();
        Ok(())
    }
}

async fn read_poll_with_retries(
    id: &str,
    was_disconnected: bool,
) -> Result<Vec<ble::BatteryInfo>, String> {
    let max_attempts = if was_disconnected { 1 } else { 3 };
    let mut last_error = None;
    for attempt in 0..max_attempts {
        let read = tokio::time::timeout(
            Duration::from_secs(20),
            ble::get_battery_info(id.to_string()),
        )
        .await;
        match read {
            Ok(Ok(infos)) => return Ok(infos),
            Ok(Err(error)) => {
                last_error = Some(error);
                if attempt + 1 < max_attempts {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
            Err(_) => {
                last_error = Some("Battery read timed out".to_string());
                if attempt + 1 < max_attempts {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| "Battery read failed".to_string()))
}

async fn send_request<T>(
    request: Request,
    receiver: oneshot::Receiver<Result<T, String>>,
) -> Result<T, String> {
    let service = service()?;
    service
        .tx
        .send(request)
        .await
        .map_err(|_| "Monitor service stopped".to_string())?;
    receiver
        .await
        .map_err(|_| "Monitor service stopped".to_string())?
}

#[tauri::command]
pub async fn get_monitor_state() -> Result<MonitorSnapshot, String> {
    current_snapshot().ok_or_else(|| "Monitor service is not initialized".to_string())
}

pub async fn patch_config(_app: &AppHandle, patch: Value) -> Result<MonitorSnapshot, String> {
    let (reply, receiver) = oneshot::channel();
    send_request(Request::UpdateConfig { patch, reply }, receiver).await
}

#[tauri::command]
pub async fn monitor_update_config(patch: Value) -> Result<MonitorSnapshot, String> {
    patch_config_from_service(patch).await
}

#[tauri::command]
pub async fn monitor_is_update_dismissed(version: String) -> Result<bool, String> {
    let (reply, receiver) = oneshot::channel();
    send_request(Request::IsUpdateDismissed { version, reply }, receiver).await
}

#[tauri::command]
pub async fn monitor_dismiss_update(version: String) -> Result<(), String> {
    let (reply, receiver) = oneshot::channel();
    send_request(Request::DismissUpdate { version, reply }, receiver).await
}

async fn patch_config_from_service(patch: Value) -> Result<MonitorSnapshot, String> {
    let (reply, receiver) = oneshot::channel();
    send_request(Request::UpdateConfig { patch, reply }, receiver).await
}

#[tauri::command]
pub async fn monitor_add_device(device: ble::BleDeviceInfo) -> Result<MonitorSnapshot, String> {
    let (reply, receiver) = oneshot::channel();
    send_request(Request::AddDevice { device, reply }, receiver).await
}

#[tauri::command]
pub async fn monitor_remove_device(id: String) -> Result<MonitorSnapshot, String> {
    let (reply, receiver) = oneshot::channel();
    send_request(Request::RemoveDevice { id, reply }, receiver).await
}

#[tauri::command]
pub async fn monitor_set_device_display_name(
    id: String,
    display_name: Option<String>,
) -> Result<MonitorSnapshot, String> {
    let (reply, receiver) = oneshot::channel();
    send_request(
        Request::SetDeviceDisplayName {
            id,
            display_name,
            reply,
        },
        receiver,
    )
    .await
}

#[tauri::command]
pub async fn monitor_set_part_label(
    id: String,
    source_description: Option<String>,
    label: Option<String>,
) -> Result<MonitorSnapshot, String> {
    let (reply, receiver) = oneshot::channel();
    send_request(
        Request::SetPartLabel {
            id,
            source_description,
            label,
            reply,
        },
        receiver,
    )
    .await
}

#[tauri::command]
pub async fn monitor_set_part_hidden(
    id: String,
    part: String,
    hidden: bool,
) -> Result<MonitorSnapshot, String> {
    let (reply, receiver) = oneshot::channel();
    send_request(
        Request::SetPartHidden {
            id,
            part,
            hidden,
            reply,
        },
        receiver,
    )
    .await
}

#[tauri::command]
pub async fn monitor_set_device_collapsed(
    id: String,
    collapsed: bool,
) -> Result<MonitorSnapshot, String> {
    let (reply, receiver) = oneshot::channel();
    send_request(
        Request::SetDeviceCollapsed {
            id,
            collapsed,
            reply,
        },
        receiver,
    )
    .await
}

#[tauri::command]
pub async fn monitor_reorder_devices(ids: Vec<String>) -> Result<MonitorSnapshot, String> {
    let (reply, receiver) = oneshot::channel();
    send_request(Request::ReorderDevices { ids, reply }, receiver).await
}

#[tauri::command]
pub async fn monitor_reload() -> Result<MonitorSnapshot, String> {
    let (reply, receiver) = oneshot::channel();
    send_request(Request::Reload { reply }, receiver).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_log_levels_survive_config_normalization_and_serialization() {
        for level in ["warn", "info", "debug"] {
            let config = normalize_config(Some(json!({"logLevel": level})));
            let saved = serde_json::to_string(&config).unwrap();
            let restored = normalize_config(Some(serde_json::from_str(&saved).unwrap()));
            assert_eq!(restored["logLevel"], level);
            assert_eq!(
                crate::diagnostics::config_level(&restored).unwrap(),
                serde_json::from_value(json!(level)).unwrap()
            );
        }
        assert_eq!(
            crate::diagnostics::config_level(&normalize_config(Some(json!({})))).unwrap(),
            crate::diagnostics::LogLevel::default_level()
        );
    }

    fn transaction_snapshot() -> MonitorSnapshot {
        MonitorSnapshot {
            revision: 4,
            config: json!({"fetchInterval": "auto"}),
            devices: normalize_devices(Some(json!([{"id": "keyboard", "name": "Keyboard"}]))),
        }
    }

    #[test]
    fn requested_save_failure_keeps_accepted_values_and_restores_config() {
        let mut accepted = transaction_snapshot();
        let mut persisted = PersistedValues {
            config: Some(accepted.config.clone()),
            devices: Some(serde_json::to_value(&accepted.devices).unwrap()),
        };
        let old_persisted = persisted.clone();
        let mut candidate = accepted.clone();
        candidate.config = json!({"fetchInterval": 60000});
        candidate.devices.clear();
        let mut disk = HashMap::from([
            (CONFIG_FILENAME.to_string(), old_persisted.config.clone()),
            (DEVICES_FILENAME.to_string(), old_persisted.devices.clone()),
        ]);
        let mut fail_devices = true;
        let result = persist_snapshot_values(
            &mut persisted,
            &candidate,
            true,
            true,
            |filename, _, value| {
                if filename == DEVICES_FILENAME && fail_devices {
                    fail_devices = false;
                    return Err("device save failed".into());
                }
                disk.insert(filename.to_string(), value);
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err(), "device save failed");
        assert_eq!(accepted.revision, 4);
        assert_eq!(accepted.devices.len(), 1);
        assert_eq!(persisted.config, old_persisted.config);
        assert_eq!(persisted.devices, old_persisted.devices);
        assert_eq!(disk[CONFIG_FILENAME], old_persisted.config);
        assert_eq!(disk[DEVICES_FILENAME], old_persisted.devices);

        let result = persist_snapshot_values(
            &mut persisted,
            &candidate,
            true,
            true,
            |filename, _, value| {
                disk.insert(filename.to_string(), value);
                Ok(())
            },
        );
        assert!(result.is_ok());
        accepted = candidate;
        assert_eq!(accepted.devices.len(), 0);
        assert_eq!(persisted.config, Some(accepted.config));
    }

    #[test]
    fn compensation_restores_an_absent_config_key() {
        let snapshot = transaction_snapshot();
        let mut persisted = PersistedValues {
            config: None,
            devices: None,
        };
        let mut disk = HashMap::new();
        let result = persist_snapshot_values(
            &mut persisted,
            &snapshot,
            true,
            true,
            |filename, _, value| {
                if filename == DEVICES_FILENAME && value.is_some() {
                    return Err("device save failed".into());
                }
                disk.insert(filename.to_string(), value);
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(disk[CONFIG_FILENAME], None);
        assert_eq!(persisted.config, None);
    }

    #[test]
    fn failed_config_save_does_not_write_devices() {
        let snapshot = transaction_snapshot();
        let mut persisted = PersistedValues {
            config: None,
            devices: None,
        };
        let mut config_attempts = 0;
        let mut device_attempts = 0;
        let result =
            persist_snapshot_values(&mut persisted, &snapshot, true, true, |filename, _, _| {
                if filename == CONFIG_FILENAME {
                    config_attempts += 1;
                    if config_attempts == 1 {
                        return Err("config save failed".into());
                    }
                } else {
                    device_attempts += 1;
                }
                Ok(())
            });
        assert_eq!(result.unwrap_err(), "config save failed");
        assert_eq!(config_attempts, 2);
        assert_eq!(device_attempts, 0);
        assert!(persisted.config.is_none());
        assert!(persisted.devices.is_none());
    }

    #[test]
    fn observation_retry_persists_latest_value_without_replaying_observation() {
        let mut runtime = transaction_snapshot();
        let mut persisted = PersistedValues {
            config: None,
            devices: None,
        };
        runtime.devices[0].battery_infos = vec![info(Some(19), None)];
        let failed = persist_snapshot_values(&mut persisted, &runtime, false, true, |_, _, _| {
            Err("storage unavailable".into())
        });
        assert!(failed.is_err());
        assert_eq!(runtime.devices[0].battery_infos[0].battery_level, Some(19));
        runtime.devices[0].battery_infos = vec![info(Some(18), None)];
        let mut stored = None;
        persist_snapshot_values(&mut persisted, &runtime, false, true, |_, _, value| {
            stored = value;
            Ok(())
        })
        .unwrap();
        assert_eq!(stored.unwrap()[0]["batteryInfos"][0]["battery_level"], 18);
        assert_eq!(runtime.revision, 4);
    }

    #[tokio::test(start_paused = true)]
    async fn monitor_retry_uses_bounded_delays_and_cancels_obsolete_attempts() {
        let mut retries = MonitorRetryState::default();
        let (tx, mut rx) = mpsc::channel(8);
        for expected_delay in MONITOR_RETRY_DELAYS {
            let (attempt, delay) = retries.failed("keyboard").unwrap();
            assert_eq!(delay, Duration::from_secs(expected_delay));
            assert!(retries.failed("keyboard").is_none());
            tokio::spawn(send_monitor_retry_after(
                tx.clone(),
                3,
                "keyboard".into(),
                attempt,
                delay,
            ));
            tokio::task::yield_now().await;
            tokio::time::advance(delay).await;
            let Request::RetryMonitor {
                token,
                id,
                attempt: due,
            } = rx.recv().await.unwrap()
            else {
                panic!("expected monitor retry");
            };
            assert_eq!(token, 3);
            assert!(retries.take_due(&id, due));
            assert!(!retries.take_due(&id, due));
        }
        assert_eq!(
            retries.failed("keyboard").unwrap().1,
            Duration::from_secs(30)
        );
        retries.clear();
        assert!(!retries.take_due("keyboard", 5));
        assert_eq!(
            retries.failed("keyboard").unwrap().1,
            Duration::from_secs(2)
        );
        retries.succeeded("keyboard");
        assert!(!retries.take_due("keyboard", 1));
    }

    #[tokio::test(start_paused = true)]
    async fn monitor_start_boundary_accepts_recovery_and_times_out() {
        let failed = run_monitor_start(async {
            Err(ble::MonitorStartError::Transient(
                "adapter unavailable".into(),
            ))
        })
        .await;
        assert!(matches!(failed, Err(ble::MonitorStartError::Transient(_))));
        let recovered = run_monitor_start(async {
            Ok(ble::BatteryMonitorStartResult {
                session_id: 7,
                battery_infos: Vec::new(),
            })
        })
        .await
        .unwrap();
        assert_eq!(recovered.session_id, 7);
        let timed_out = run_monitor_start(std::future::pending()).await;
        assert!(matches!(
            timed_out,
            Err(ble::MonitorStartError::Transient(message)) if message.contains("timed out")
        ));
    }

    #[test]
    fn dismissed_versions_ignores_invalid_values() {
        assert_eq!(dismissed_versions(None), Vec::<String>::new());
        assert_eq!(
            dismissed_versions(Some(json!(["0.13.0", null, 12, "0.14.0"]))),
            vec!["0.13.0", "0.14.0"]
        );
    }

    fn info(level: Option<u8>, description: Option<&str>) -> MonitorBatteryInfo {
        MonitorBatteryInfo {
            battery_level: level,
            user_description: description.map(ToOwned::to_owned),
            part_id: ble::disambiguated_part_id(description, std::iter::empty()),
            observed_at_unix_ms: Some(1),
            last_read_succeeded: level.is_some(),
        }
    }

    #[test]
    fn normalize_config_keeps_a_nonempty_unique_tray_selection() {
        let normalize = |items: Value| {
            normalize_config(Some(json!({"trayIconComponents": items})))["trayIconComponents"]
                .clone()
        };
        for invalid in [
            Value::Null,
            json!("appIcon"),
            json!([]),
            json!(["unknown"]),
            json!([{"appIcon": null}]),
        ] {
            assert_eq!(normalize(invalid), default_tray_components());
        }
        assert_eq!(
            normalize(json!([
                "batteryPercent",
                null,
                "bad",
                "batteryPercent",
                "appIcon"
            ])),
            json!(["batteryPercent", "appIcon"])
        );
    }

    #[test]
    fn normalize_config_preserves_unknown_fields_and_deep_merges_known_objects() {
        let normalized = normalize_config(Some(json!({
            "fetchInterval": "auto",
            "unknownSetting": {"enabled": true},
            "pushNotificationWhen": {"low_battery": false},
            "windowPosition": {"x": 42}
        })));
        assert_eq!(normalized["fetchInterval"], "auto");
        assert_eq!(normalized["unknownSetting"]["enabled"], true);
        assert_eq!(normalized["pushNotificationWhen"]["low_battery"], false);
        assert_eq!(normalized["pushNotificationWhen"]["high_battery"], true);
        assert_eq!(normalized["windowPosition"]["x"], 42);
        assert_eq!(normalized["windowPosition"]["y"], 0);
    }

    #[test]
    fn update_check_defaults_to_off_and_preserves_enabled_setting() {
        assert_eq!(normalize_config(None)["updateCheckEnabled"], false);
        assert_eq!(
            normalize_config(Some(json!({ "updateCheckEnabled": true })))["updateCheckEnabled"],
            true
        );
        assert_eq!(
            normalize_config(Some(json!({ "updateCheckEnabled": "true" })))["updateCheckEnabled"],
            false
        );
    }

    #[test]
    fn normalize_config_restores_default_order_for_overlapping_thresholds() {
        let normalized = normalize_config(Some(json!({
            "lowBatteryThreshold": 80,
            "highBatteryThreshold": 20
        })));
        assert_eq!(normalized["lowBatteryThreshold"], LOW_BATTERY_DEFAULT);
        assert_eq!(normalized["highBatteryThreshold"], HIGH_BATTERY_DEFAULT);
    }

    #[test]
    fn normalize_devices_preserves_order_and_legacy_descriptor() {
        let devices = normalize_devices(Some(json!([
            {
                "id": "DeviceId(\"a\")",
                "name": "DeviceId(\"Keyboard\")",
                "isCollapsed": true,
                "batteryInfos": [{"battery_level": 70, "user_descriptor": "Peripheral"}]
            },
            {"id": "b", "name": "Second", "batteryInfos": []}
        ])));
        assert_eq!(devices[0].id, "a");
        assert_eq!(devices[0].name, "Keyboard");
        assert_eq!(
            devices[0].battery_infos[0].user_description.as_deref(),
            Some("Peripheral")
        );
        assert!(devices[0].is_disconnected);
        assert_eq!(devices[1].id, "b");
    }

    #[test]
    fn hide_and_restore_through_saved_monitor_state() {
        let mut device = normalize_devices(Some(json!([{
            "batteryInfos": [{"user_description": null}, {"user_description": "Central"}]
        }])))
        .remove(0);
        assert!(device.set_part_hidden("Missing".into(), true).is_err());
        device.set_part_hidden("Central".into(), true).unwrap();
        let mut restored = normalize_devices(Some(json!([device]))).remove(0);
        assert!(restored.is_part_hidden(&restored.battery_infos[0]));
        assert!(!restored.is_part_hidden(&restored.battery_infos[1]));
        restored.battery_infos.clear();
        restored.set_part_hidden("Central".into(), false).unwrap();
        assert!(restored.hidden_battery_parts.is_empty());
    }

    #[test]
    fn malformed_hidden_entries_do_not_unmute_valid_parts() {
        let devices = normalize_devices(Some(json!([{"hiddenBatteryParts": ["Left", null]}])));
        assert!(devices[0].is_part_hidden(&info(Some(10), Some("Left"))));
    }

    #[test]
    fn hidden_parts_distinguish_unnamed_repeated_and_named_central_batteries() {
        let device = normalize_devices(Some(json!([{
            "name": "Split", "hiddenBatteryParts": ["Central"],
            "batteryInfos": [
                {"user_description": null, "battery_level": 10},
                {"user_description": null, "battery_level": 15},
                {"user_description": "Central", "battery_level": 90}
            ]
        }])))
        .remove(0);
        let parts = &device.battery_infos;
        assert!(device.is_part_hidden(&parts[0]));
        assert!(!device.is_part_hidden(&parts[1]));
        assert!(!device.is_part_hidden(&parts[2]));
        let before = parts
            .iter()
            .cloned()
            .map(|mut part| {
                part.battery_level = Some(50);
                part
            })
            .collect::<Vec<_>>();
        let config = normalize_config(Some(json!({"pushNotification": true})));
        assert_eq!(
            edge_notification_messages(&config, &device, &before, parts),
            [
                "Split Central battery dropped below 20%.",
                "Split Central battery reached 80%."
            ]
        );
        let records = history_records(parts, "2026-01-01T00:00:00Z");
        assert_ne!(records[0].user_description, records[1].user_description);
        assert_ne!(records[0].user_description, records[2].user_description);
        assert_eq!(
            upsert_info(&before, parts[1].clone())[1].battery_level,
            Some(15)
        );
    }

    #[test]
    fn hidden_parts_survive_reload_and_migrate_saved_tray_selections() {
        let devices = normalize_devices(Some(json!([
            {"trayBatteryParts": ["Left", "Right"], "batteryInfos": [
                {"user_description": null}, {"user_description": "Left"}, {"user_description": "Right"}
            ]},
            {"hiddenBatteryParts": ["Left", "Left", "Right", "Central"]},
            {"trayBatteryParts": ["Left", "Left"], "batteryInfos": [{"user_description": null}]}
        ])));
        let saved = serde_json::to_value(&devices).unwrap();
        assert_eq!(saved[0]["hiddenBatteryParts"], json!(["Central"]));
        assert!(saved[0].get("trayBatteryParts").is_none());
        assert_eq!(
            saved[1]["hiddenBatteryParts"],
            json!(["Central", "Left", "Right"])
        );
        assert!(saved[2].get("hiddenBatteryParts").is_none());
        assert_eq!(normalize_devices(Some(saved)), devices);
    }

    #[test]
    fn hidden_batteries_do_not_notify_or_silence_visible_batteries() {
        let mut device = normalize_devices(Some(json!([{
            "name": "Split", "batteryPartLabels": {"Central": "Dongle"},
            "hiddenBatteryParts": ["Central", "Left"]
        }])))
        .remove(0);
        let config = normalize_config(Some(json!({"pushNotification": true})));
        let before = [
            info(Some(50), None),
            info(Some(50), Some("Left")),
            info(Some(50), Some("Right")),
        ];
        let after = [
            info(Some(10), None),
            info(Some(90), Some("Left")),
            info(Some(15), Some("Right")),
        ];
        assert_eq!(
            edge_notification_messages(&config, &device, &before, &after),
            ["Split Right battery dropped below 20%."]
        );
        device.hidden_battery_parts.remove("Left");
        assert_eq!(
            edge_notification_messages(&config, &device, &before, &after),
            [
                "Split Right battery dropped below 20%.",
                "Split Left battery reached 80%."
            ]
        );
    }

    #[test]
    fn merge_preserves_previous_value_for_invalid_read_by_description() {
        let previous = vec![info(Some(80), None), info(Some(60), Some("Peripheral"))];
        let next = vec![info(None, None), info(Some(55), Some("Peripheral"))];
        let merged = merge_infos(&previous, &next);
        assert_eq!(merged[0].battery_level, Some(80));
        assert!(!merged[0].last_read_succeeded);
        assert_eq!(merged[1].battery_level, Some(55));
    }

    #[test]
    fn edge_state_uses_array_index_not_description() {
        let previous = vec![info(Some(10), None), info(Some(50), Some("Peripheral"))];
        let current = vec![info(Some(10), Some("Peripheral"))];
        let config = normalize_config(Some(json!({
            "pushNotification": true,
            "lowBatteryThreshold": 20,
            "highBatteryThreshold": 80
        })));
        let low_previous = notification_low_state(&previous, 20, true);
        let low_current = notification_low_state(&current, 20, true);
        assert_eq!(low_previous, vec![true, false]);
        assert_eq!(low_current, vec![true]);
        let edges: Vec<usize> = low_current
            .iter()
            .enumerate()
            .take(low_previous.len())
            .filter_map(|(index, &is_low)| (!low_previous[index] && is_low).then_some(index))
            .collect();
        assert!(edges.is_empty());
        assert!(config["pushNotification"].as_bool().unwrap());
    }

    #[test]
    fn partial_notifications_compare_aligned_parts() {
        let mut device = normalize_devices(Some(json!([{
            "id": "keyboard", "name": "Keyboard",
            "batteryPartLabels": {"Peripheral": "Right"}
        }])))
        .remove(0);
        let config = normalize_config(Some(json!({
            "pushNotification": true,
            "lowBatteryThreshold": 20,
            "highBatteryThreshold": 80
        })));
        let before = vec![info(Some(10), None), info(Some(50), Some("Peripheral"))];
        let low = upsert_info(&before, info(Some(19), Some("Peripheral")));
        assert_eq!(
            edge_notification_messages(&config, &device, &before, &low),
            vec!["Keyboard Right battery dropped below 20%."]
        );
        assert!(edge_notification_messages(&config, &device, &low, &low).is_empty());

        let high = upsert_info(&low, info(Some(80), Some("Peripheral")));
        assert_eq!(
            edge_notification_messages(&config, &device, &low, &high),
            vec!["Keyboard Right battery reached 80%."]
        );
        let central = upsert_info(&before, info(Some(80), None));
        assert_eq!(
            edge_notification_messages(&config, &device, &before, &central),
            vec!["Keyboard Central battery reached 80%."]
        );
        assert!(
            edge_notification_messages(&normalize_config(None), &device, &before, &low).is_empty()
        );

        let invalid = upsert_info(&before, info(None, Some("Peripheral")));
        assert!(edge_notification_messages(&config, &device, &before, &invalid).is_empty());
        let new_part = upsert_info(&before, info(Some(1), Some("Extra")));
        assert!(edge_notification_messages(&config, &device, &before, &new_part).is_empty());
        device.battery_part_labels = None;
        let zero = upsert_info(&before, info(Some(0), Some("Peripheral")));
        assert!(edge_notification_messages(&config, &device, &before, &zero).is_empty());
        let include_zero = normalize_config(Some(json!({
            "pushNotification": true,
            "ignoreZeroPercent": false
        })));
        assert_eq!(
            edge_notification_messages(&include_zero, &device, &before, &zero).len(),
            1
        );
    }

    #[test]
    fn stale_monitor_session_does_not_match_current_session() {
        let active = HashMap::from([(String::from("device-1"), 9_u64)]);
        assert!(is_current_monitor_session(&active, "device-1", 9));
        assert!(!is_current_monitor_session(&active, "device-1", 8));
        assert!(!is_current_monitor_session(&active, "device-2", 9));
    }

    #[test]
    fn reorder_requires_exact_registered_id_set() {
        let devices = normalize_devices(Some(json!([
            {"id": "a", "name": "A"},
            {"id": "b", "name": "B"}
        ])));
        let expected: HashSet<&str> = devices.iter().map(|device| device.id.as_str()).collect();
        let actual: HashSet<&str> = ["a", "b"].iter().copied().collect();
        assert_eq!(expected, actual);
    }
}
