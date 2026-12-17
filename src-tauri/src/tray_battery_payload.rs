use crate::monitor::MonitorSnapshot;
#[cfg(any(target_os = "macos", windows, test))]
use crate::monitor::{MonitorBatteryInfo, MonitorDevice};
use serde::Deserialize;
#[cfg(any(target_os = "macos", windows, test))]
use std::collections::HashMap;
use tauri::AppHandle;

fn default_row_count() -> u8 {
    2
}

fn default_components() -> Vec<TrayIconComponent> {
    vec![
        TrayIconComponent::RoleLabel,
        TrayIconComponent::BatteryIcon,
        TrayIconComponent::BatteryPercent,
    ]
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TrayIconComponent {
    AppIcon,
    RoleLabel,
    BatteryIcon,
    BatteryPercent,
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct TrayBatteryPayload {
    pub enabled: bool,
    #[serde(default = "default_components")]
    pub components: Vec<TrayIconComponent>,
    #[serde(default = "default_row_count")]
    pub row_count: u8,
    pub central_percent: Option<u8>,
    pub peripheral_percent: Option<u8>,
    pub central_label: Option<String>,
    pub peripheral_label: Option<String>,
    pub disconnected: bool,
}

#[cfg(any(target_os = "macos", windows, test))]
fn config_components(config: &serde_json::Value) -> Vec<TrayIconComponent> {
    let components = config
        .get("trayIconComponents")
        .and_then(serde_json::Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(|value| TrayIconComponent::deserialize(value).ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if components.is_empty() {
        vec![TrayIconComponent::RoleLabel]
    } else {
        components
    }
}

#[cfg(any(target_os = "macos", windows, test))]
fn storage_key(description: Option<&str>) -> &str {
    description.unwrap_or("Central")
}

#[cfg(any(target_os = "macos", windows, test))]
fn glyph_for_info(
    info: Option<&MonitorBatteryInfo>,
    fallback: char,
    labels: Option<&HashMap<String, String>>,
) -> String {
    let description = info.and_then(|info| info.user_description.as_deref());
    let custom = labels.and_then(|labels| labels.get(storage_key(description)));
    custom
        .map(|label| label.trim())
        .filter(|label| !label.is_empty())
        .or(description)
        .and_then(|label| label.trim().chars().next())
        .and_then(|c| c.to_uppercase().next())
        .unwrap_or(fallback)
        .to_string()
}

#[cfg(any(target_os = "macos", test))]
pub fn payload_from_snapshot(snapshot: &MonitorSnapshot) -> TrayBatteryPayload {
    let components = config_components(&snapshot.config);
    let Some(device) = snapshot.devices.first() else {
        return TrayBatteryPayload {
            enabled: false,
            components,
            row_count: 1,
            central_percent: None,
            peripheral_percent: None,
            central_label: None,
            peripheral_label: None,
            disconnected: false,
        };
    };
    device_payload(device, components)
}

#[cfg(any(target_os = "macos", windows, test))]
fn device_payload(
    device: &MonitorDevice,
    components: Vec<TrayIconComponent>,
) -> TrayBatteryPayload {
    let first = device.battery_infos.first();
    let second = device.battery_infos.get(1);
    match device.battery_infos.len() {
        0 => TrayBatteryPayload {
            enabled: true,
            components,
            row_count: 1,
            central_percent: None,
            peripheral_percent: None,
            central_label: Some(glyph_for_info(
                None,
                'C',
                device.battery_part_labels.as_ref(),
            )),
            peripheral_label: None,
            disconnected: device.is_disconnected,
        },
        1 => TrayBatteryPayload {
            enabled: true,
            components,
            row_count: 1,
            central_percent: first.and_then(|info| info.battery_level),
            peripheral_percent: None,
            central_label: Some(glyph_for_info(
                first,
                'C',
                device.battery_part_labels.as_ref(),
            )),
            peripheral_label: None,
            disconnected: device.is_disconnected,
        },
        _ => TrayBatteryPayload {
            enabled: true,
            components,
            row_count: 2,
            central_percent: first.and_then(|info| info.battery_level),
            peripheral_percent: second.and_then(|info| info.battery_level),
            central_label: Some(glyph_for_info(
                first,
                'C',
                device.battery_part_labels.as_ref(),
            )),
            peripheral_label: Some(glyph_for_info(
                second,
                'P',
                device.battery_part_labels.as_ref(),
            )),
            disconnected: device.is_disconnected,
        },
    }
}

#[cfg(any(windows, test))]
fn taskbar_payload(snapshot: &MonitorSnapshot) -> Option<TrayBatteryPayload> {
    let device = snapshot.devices.first()?;
    let components = config_components(&snapshot.config);
    components
        .iter()
        .any(|component| *component != TrayIconComponent::AppIcon)
        .then(|| device_payload(device, components))
}

pub fn refresh(app: &AppHandle, snapshot: &MonitorSnapshot) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        crate::tray::update_tray_battery_icon(app.clone(), payload_from_snapshot(snapshot))
    }
    #[cfg(windows)]
    {
        crate::taskbar::refresh(app, snapshot.revision, taskbar_payload(snapshot))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (app, snapshot);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snapshot(config: serde_json::Value, devices: Vec<MonitorDevice>) -> MonitorSnapshot {
        MonitorSnapshot {
            revision: 1,
            config,
            devices,
        }
    }

    fn device(infos: Vec<MonitorBatteryInfo>) -> MonitorDevice {
        MonitorDevice {
            id: "id".into(),
            name: "Keyboard".into(),
            display_name: None,
            battery_infos: infos,
            is_disconnected: false,
            is_collapsed: false,
            connection_status_known: Some(true),
            connection_observed_at_unix_ms: Some(1),
            battery_part_labels: None,
            extra: serde_json::Map::new(),
        }
    }

    fn info(level: Option<u8>, description: Option<&str>) -> MonitorBatteryInfo {
        MonitorBatteryInfo {
            battery_level: level,
            user_description: description.map(ToOwned::to_owned),
            observed_at_unix_ms: Some(1),
            last_read_succeeded: level.is_some(),
        }
    }

    #[test]
    fn battery_component_shows_the_taskbar_widget_only_with_a_keyboard() {
        let mut state = snapshot(json!({"trayIconComponents": ["batteryPercent"]}), vec![]);
        assert_eq!(taskbar_payload(&state), None);
        state.devices.push(device(vec![info(Some(37), None)]));
        assert_eq!(taskbar_payload(&state).unwrap().central_percent, Some(37));
    }

    #[test]
    fn taskbar_follows_the_first_keyboard_after_reordering() {
        let mut second = device(vec![info(Some(82), None)]);
        second.id = "second".into();
        let mut state = snapshot(
            json!({"trayIconComponents": ["batteryPercent"]}),
            vec![device(vec![info(Some(37), None)]), second],
        );
        assert_eq!(taskbar_payload(&state).unwrap().central_percent, Some(37));
        state.devices.swap(0, 1);
        assert_eq!(taskbar_payload(&state).unwrap().central_percent, Some(82));
    }

    #[test]
    fn app_icon_alone_uses_the_regular_windows_tray() {
        let mut state = snapshot(
            json!({"trayIconComponents": ["appIcon"]}),
            vec![device(vec![info(Some(37), None)])],
        );
        assert_eq!(taskbar_payload(&state), None);

        state.config["trayIconComponents"] = json!(["appIcon", "batteryPercent"]);
        assert_eq!(
            taskbar_payload(&state).unwrap().components,
            [
                TrayIconComponent::AppIcon,
                TrayIconComponent::BatteryPercent
            ]
        );
    }

    #[test]
    fn blank_descriptions_use_the_row_role() {
        let d = device(vec![info(Some(70), Some("")), info(Some(60), Some("  "))]);
        let payload = payload_from_snapshot(&snapshot(json!({}), vec![d]));
        assert_eq!(payload.central_label.as_deref(), Some("C"));
        assert_eq!(payload.peripheral_label.as_deref(), Some("P"));
    }

    #[test]
    fn role_is_one_character_even_when_uppercase_expands() {
        let mut d = device(vec![info(Some(70), None), info(Some(60), Some("ß"))]);
        d.battery_part_labels = Some(HashMap::from([("Central".into(), "ß".into())]));
        let payload = payload_from_snapshot(&snapshot(json!({}), vec![d]));
        assert_eq!(payload.central_label.as_deref(), Some("S"));
        assert_eq!(payload.peripheral_label.as_deref(), Some("S"));
    }

    #[test]
    fn no_devices_disable_tray_payload() {
        let payload = payload_from_snapshot(&snapshot(json!({}), vec![]));
        assert!(!payload.enabled);
        assert_eq!(payload.row_count, 1);
    }

    #[test]
    fn one_part_uses_central_row_and_custom_glyph() {
        let mut d = device(vec![info(Some(84), None)]);
        d.battery_part_labels = Some(HashMap::from([("Central".into(), "Left".into())]));
        let payload = payload_from_snapshot(&snapshot(json!({}), vec![d]));
        assert_eq!(payload.row_count, 1);
        assert_eq!(payload.central_percent, Some(84));
        assert_eq!(payload.central_label.as_deref(), Some("L"));
        assert_eq!(payload.peripheral_percent, None);
    }

    #[test]
    fn two_parts_keep_vec_order_and_use_first_two_only() {
        let payload = payload_from_snapshot(&snapshot(
            json!({"trayIconComponents": ["batteryPercent"]}),
            vec![device(vec![
                info(Some(70), None),
                info(Some(60), Some("Peripheral 0")),
                info(Some(50), Some("Peripheral 1")),
            ])],
        ));
        assert_eq!(payload.row_count, 2);
        assert_eq!(payload.central_percent, Some(70));
        assert_eq!(payload.peripheral_percent, Some(60));
        assert_eq!(payload.central_label.as_deref(), Some("C"));
        assert_eq!(payload.peripheral_label.as_deref(), Some("P"));
        assert_eq!(payload.components, vec![TrayIconComponent::BatteryPercent]);
    }

    #[test]
    fn empty_component_config_falls_back_to_role_label() {
        let payload = payload_from_snapshot(&snapshot(
            json!({"trayIconComponents": []}),
            vec![device(vec![])],
        ));
        assert_eq!(payload.components, vec![TrayIconComponent::RoleLabel]);
    }
}
