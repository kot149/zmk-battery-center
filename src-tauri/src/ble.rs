use bluest::btuuid::descriptors::CHARACTERISTIC_USER_DESCRIPTION;
use bluest::{Adapter, Characteristic, Device};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicU64, Ordering},
};
use tauri::{AppHandle, Emitter};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
use tokio::time::{Duration, sleep};
use uuid::Uuid;

#[cfg(target_os = "linux")]
pub(crate) mod bluez;
#[cfg(target_os = "linux")]
use bluez::{get_battery_characteristic_contexts, get_target_device, read_battery_infos_strict};
#[cfg(all(test, target_os = "linux"))]
mod bluez_test;

const BATTERY_SERVICE_UUID: Uuid = Uuid::from_u128(0x0000180F_0000_1000_8000_00805F9B34FB);
const BATTERY_LEVEL_UUID: Uuid = Uuid::from_u128(0x00002A19_0000_1000_8000_00805F9B34FB);
const BATTERY_INFO_NOTIFICATION_EVENT: &str = "battery-info-notification";
const BATTERY_MONITOR_STATUS_EVENT: &str = "battery-monitor-status";

async fn ble_call<T>(call: impl Future<Output = bluest::Result<T>>) -> Result<T, String> {
    #[cfg(target_os = "linux")]
    let result = tokio::time::timeout(bluez::DISCOVERY_TIMEOUT, call)
        .await
        .map_err(|e| e.to_string())?;
    #[cfg(not(target_os = "linux"))]
    let result = call.await;
    result.map_err(|e| e.to_string())
}

// BlueZ can stall on one part. Other backends keep their sequential GATT reads.
async fn collect_part_reads<F: Future>(reads: impl Iterator<Item = F>) -> Vec<F::Output> {
    if cfg!(target_os = "linux") {
        return futures_util::future::join_all(reads).await;
    }
    let mut results = Vec::new();
    for read in reads {
        results.push(read.await);
    }
    results
}

fn emit_battery_info_notification(app: &AppHandle, payload: BatteryInfoNotificationEvent) {
    if !payload.battery_info.identified() {
        return;
    }
    let _ = app.emit(BATTERY_INFO_NOTIFICATION_EVENT, payload);
}

fn emit_battery_monitor_status(app: &AppHandle, payload: BatteryMonitorStatusEvent) {
    crate::monitor::on_battery_monitor_status(payload.clone());
    let _ = app.emit(BATTERY_MONITOR_STATUS_EVENT, payload);
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BleDeviceInfo {
    pub name: String,
    pub id: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BatteryInfo {
    #[cfg(target_os = "linux")]
    #[serde(skip)]
    pub(crate) source: Option<bluez::Source>,
    pub battery_level: Option<u8>,
    pub user_description: Option<String>,
}

impl BatteryInfo {
    pub(crate) fn identified(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.source.is_some_and(bluez::Source::unresolved) {
            return false;
        }
        true
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BatteryInfoNotificationEvent {
    pub id: String,
    pub battery_info: BatteryInfo,
    #[serde(skip)]
    pub(crate) session_id: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BatteryMonitorStatusEvent {
    pub id: String,
    pub connected: bool,
    #[serde(skip)]
    pub(crate) session_id: u64,
}

#[derive(Clone)]
struct BatteryCharacteristicContext {
    #[cfg(target_os = "linux")]
    source: bluez::Source,
    #[cfg(target_os = "linux")]
    retry_level: bool,
    characteristic: Characteristic,
    user_description: Option<String>,
}

#[derive(Default)]
struct MonitorConnectionState {
    connected_workers: HashSet<usize>,
    is_connected: bool,
    ever_connected: bool,
}

impl MonitorConnectionState {
    fn apply_worker_connection(&mut self, worker_id: usize, connected: bool) -> Option<bool> {
        if connected {
            self.connected_workers.insert(worker_id);
            self.ever_connected = true;
        } else {
            self.connected_workers.remove(&worker_id);
        }
        let next_connected = !self.connected_workers.is_empty();
        if next_connected != self.is_connected {
            self.is_connected = next_connected;
            Some(next_connected)
        } else {
            None
        }
    }
}

struct BatteryNotificationWorkerArgs {
    app: AppHandle,
    adapter: Adapter,
    target_device: Device,
    device_id: String,
    session_id: u64,
    worker_id: usize,
    monitor_connection_state: Arc<Mutex<MonitorConnectionState>>,
    context: BatteryCharacteristicContext,
    stop_rx: watch::Receiver<bool>,
}

struct MonitorTask {
    session_id: u64,
    stop_tx: watch::Sender<bool>,
    join_handles: Vec<JoinHandle<()>>,
}

#[derive(Debug)]
pub(crate) struct BatteryMonitorStartResult {
    pub(crate) session_id: u64,
    pub(crate) battery_infos: Vec<BatteryInfo>,
    pub(crate) connected: bool,
    #[cfg(target_os = "linux")]
    pub(crate) registered: tokio::sync::oneshot::Sender<()>,
}

#[derive(Debug)]
pub(crate) enum MonitorStartError {
    Transient(String),
    UnsupportedNotifications,
}

impl std::fmt::Display for MonitorStartError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transient(message) => formatter.write_str(message),
            Self::UnsupportedNotifications => {
                formatter.write_str("Battery level notification is not supported by this device")
            }
        }
    }
}

fn notification_capability(
    properties: impl IntoIterator<Item = Result<(bool, bool), String>>,
) -> Result<(), MonitorStartError> {
    let mut read_failed = false;
    for property in properties {
        match property {
            Ok((notify, indicate)) if notify || indicate => return Ok(()),
            Err(_) => read_failed = true,
            _ => {}
        }
    }
    if read_failed {
        Err(MonitorStartError::Transient(
            "Battery notification properties could not be read".to_string(),
        ))
    } else {
        Err(MonitorStartError::UnsupportedNotifications)
    }
}

static MONITORS: LazyLock<Mutex<HashMap<String, MonitorTask>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

fn next_session_id() -> u64 {
    loop {
        let id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

fn bytes_to_hex(data: &[u8]) -> String {
    data.iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Strip leading spreadsheet-formula trigger characters (=, +, -, @, tab, CR)
/// from device-supplied text. The value ends up in CSV files users may open in
/// spreadsheet apps; a leading trigger would be interpreted as a formula.
fn sanitize_device_text(s: &str) -> String {
    s.trim_start_matches(['=', '+', '-', '@', '\t', '\r'])
        .to_string()
}

async fn get_adapter() -> Result<Adapter, String> {
    log::debug!("event=adapter_request");
    let adapter = Adapter::default()
        .await
        .ok_or("Bluetooth adapter not found")
        .map_err(|e| e.to_string())?;
    adapter.wait_available().await.map_err(|e| e.to_string())?;
    log::debug!("event=adapter_ready");
    Ok(adapter)
}

fn format_device_id_for_store(device: &Device) -> String {
    device.id().to_string()
}

#[cfg(not(target_os = "linux"))]
fn is_target_device(device: &Device, id: &str) -> bool {
    device.id().to_string() == id
}

#[inline]
#[cfg_attr(target_os = "linux", allow(unused_variables))]
async fn disconnect_device(adapter: &Adapter, device: &Device) {
    // Do not call disconnect_device() on Linux because it causes OS-level disconnection.
    // See https://docs.rs/bluest/latest/bluest/struct.Adapter.html#method.disconnect_device
    #[cfg(not(target_os = "linux"))]
    {
        let _ = adapter.disconnect_device(device).await.map_err(|e| {
            log::warn!(
                "event=disconnect_failed device_id={} error={}",
                format_device_id_for_store(device),
                e
            );
            e
        });
    }
}

#[cfg(not(target_os = "linux"))]
async fn get_target_device(adapter: &Adapter, id: &str) -> Result<Device, String> {
    log::debug!("event=device_search device_id={id}");
    let devices = connected_devices_for_lookup(adapter).await?;

    let target = devices
        .iter()
        .find(|device| is_target_device(device, id))
        .cloned()
        .ok_or_else(|| "Device not found".to_string())?;

    let name = target.name().unwrap_or_else(|_| "(unknown)".to_string());
    log::debug!(
        "event=device_found device_id={} name={}",
        format_device_id_for_store(&target),
        name
    );

    Ok(target)
}

#[cfg(not(target_os = "linux"))]
async fn connected_devices_for_lookup(adapter: &Adapter) -> Result<Vec<Device>, String> {
    // Windows service-filtered enumeration waits for wireless discovery to finish.
    #[cfg(target_os = "windows")]
    let devices = adapter.connected_devices().await;
    #[cfg(not(target_os = "windows"))]
    let devices = adapter
        .connected_devices_with_services(&[BATTERY_SERVICE_UUID, BATTERY_LEVEL_UUID])
        .await;

    devices.map_err(|e| e.to_string())
}

#[cfg(target_os = "windows")]
async fn filter_battery_devices(devices: Vec<Device>) -> Vec<Device> {
    let checks = devices.into_iter().map(|device| async move {
        match tokio::time::timeout(Duration::from_secs(8), device.services()).await {
            Ok(Ok(services)) => services
                .iter()
                .any(|service| service.uuid() == BATTERY_SERVICE_UUID)
                .then_some(device),
            Ok(Err(error)) => {
                log::warn!(
                    "event=battery_service_query_failed device_id={} error={error}",
                    device.id()
                );
                None
            }
            Err(_) => {
                log::warn!(
                    "event=battery_service_query_timeout device_id={}",
                    device.id()
                );
                None
            }
        }
    });
    futures_util::future::join_all(checks)
        .await
        .into_iter()
        .flatten()
        .collect()
}

// No description denotes Central. A failed read does not identify a part.
async fn read_user_description(
    device: &Device,
    characteristic: &Characteristic,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    for descriptor in characteristic.descriptors().await? {
        #[cfg(target_os = "linux")]
        let uuid = descriptor.uuid_async().await?;
        #[cfg(not(target_os = "linux"))]
        let uuid = descriptor.uuid();
        if uuid == CHARACTERISTIC_USER_DESCRIPTION {
            let bytes = descriptor.read().await?;
            log::trace!(
                "event=user_description_read bytes={} device_id={}",
                bytes_to_hex(&bytes),
                format_device_id_for_store(device)
            );
            let name = std::str::from_utf8(&bytes)
                .ok()
                .map(sanitize_device_text)
                .filter(|s| !s.is_empty());
            if cfg!(target_os = "linux") && name.is_none() {
                return Err("Invalid User Description".into());
            }
            return Ok(name);
        }
    }
    Ok(None)
}

#[cfg(not(target_os = "linux"))]
async fn get_battery_characteristic_contexts(
    target_device: &Device,
) -> Result<Vec<BatteryCharacteristicContext>, String> {
    let mut contexts = Vec::new();
    log::debug!(
        "event=battery_service_discovery device_id={}",
        format_device_id_for_store(target_device)
    );
    let services = target_device.services().await.map_err(|e| e.to_string())?;

    for battery_service in services
        .iter()
        .filter(|service| service.uuid() == BATTERY_SERVICE_UUID)
    {
        let characteristics = battery_service
            .characteristics()
            .await
            .map_err(|e| e.to_string())?;

        for battery_level_characteristic in characteristics
            .iter()
            .filter(|c| c.uuid() == BATTERY_LEVEL_UUID)
        {
            let user_description =
                read_user_description(target_device, battery_level_characteristic)
                    .await
                    .map_err(|e| e.to_string())?;

            log::debug!(
                "event=battery_characteristic_found device_id={} description={}",
                format_device_id_for_store(target_device),
                user_description.as_deref().unwrap_or("Central")
            );
            contexts.push(BatteryCharacteristicContext {
                characteristic: battery_level_characteristic.clone(),
                user_description,
            });
        }
    }

    Ok(contexts)
}

impl BatteryCharacteristicContext {
    fn info(&self, battery_level: Option<u8>) -> BatteryInfo {
        BatteryInfo {
            battery_level,
            user_description: self.user_description.clone(),
            #[cfg(target_os = "linux")]
            source: Some(self.source),
        }
    }
}

#[cfg(not(target_os = "linux"))]
async fn read_battery_infos_strict(
    contexts: &[BatteryCharacteristicContext],
) -> Result<Vec<BatteryInfo>, String> {
    let mut battery_infos = Vec::new();

    for context in contexts {
        let label = context.user_description.as_deref().unwrap_or("Central");
        log::debug!("event=battery_level_read_request mode=strict descriptor={label}");
        let value = context
            .characteristic
            .read()
            .await
            .map_err(|e| e.to_string())?;
        log::trace!(
            "event=battery_level_read_response mode=strict descriptor={} bytes={} parsed={:?}",
            label,
            bytes_to_hex(&value),
            value.first().copied()
        );
        battery_infos.push(BatteryInfo {
            battery_level: value.first().copied(),
            user_description: context.user_description.clone(),
        });
    }

    Ok(battery_infos)
}

async fn read_battery_infos_best_effort(
    contexts: &[BatteryCharacteristicContext],
) -> Vec<BatteryInfo> {
    let reads = contexts.iter().map(|context| async {
        let label = context.user_description.as_deref().unwrap_or("Central");
        log::debug!("event=battery_level_read_request mode=best_effort descriptor={label}");
        let read_result = ble_call(context.characteristic.read()).await;
        let battery_level = read_result
            .as_ref()
            .ok()
            .and_then(|value| value.first().copied());
        match read_result {
            Ok(value) => {
                log::trace!(
                    "event=battery_level_read_response mode=best_effort descriptor={} bytes={} parsed={:?}",
                    label,
                    bytes_to_hex(&value),
                    battery_level
                );
            }
            Err(e) => {
                log::debug!(
                    "event=battery_level_read_failed mode=best_effort descriptor={} error={}",
                    label,
                    e
                );
            }
        }

        context.info(battery_level)
    });
    collect_part_reads(reads).await
}

async fn notification_candidates(
    contexts: &[BatteryCharacteristicContext],
) -> Result<Vec<usize>, MonitorStartError> {
    if contexts.is_empty() {
        return Ok(Vec::new());
    }
    let properties = collect_part_reads(contexts.iter().map(|context| async {
        ble_call(context.characteristic.properties())
            .await
            .map(|p| (p.notify, p.indicate))
    }))
    .await;
    notification_capability(properties.iter().cloned())?;
    Ok(properties
        .into_iter()
        .enumerate()
        .filter_map(|(index, props)| match props {
            #[cfg(target_os = "linux")]
            _ if contexts[index].source.pending => Some(index),
            Ok((false, false)) => None,
            Err(_) if !cfg!(target_os = "linux") => None,
            _ => Some(index),
        })
        .collect())
}

async fn publish_initial_readings(
    app: &AppHandle,
    id: &str,
    session_id: u64,
    contexts: &mut [BatteryCharacteristicContext],
) {
    let infos = read_battery_infos_best_effort(contexts).await;
    #[cfg(target_os = "linux")]
    for (part, info) in contexts.iter_mut().zip(&infos) {
        part.retry_level = !matches!(info.battery_level, Some(0..=100));
    }
    // Replace the whole visible set on discovery. A retry for one side is incremental.
    #[cfg(target_os = "linux")]
    let batch = contexts
        .first()
        .is_some_and(|part| part.source.part_count == contexts.len());
    #[cfg(not(target_os = "linux"))]
    let batch = false;
    #[cfg(target_os = "linux")]
    if batch {
        crate::monitor::on_battery_monitor_readings(id, session_id, infos.clone()).await;
    }
    for battery_info in infos {
        let payload = BatteryInfoNotificationEvent {
            id: id.to_owned(),
            battery_info,
            session_id,
        };
        if !batch {
            crate::monitor::on_battery_info_notification(payload.clone());
        }
        emit_battery_info_notification(app, payload);
    }
}

async fn wait_for_retry_or_stop(stop_rx: &mut watch::Receiver<bool>, duration: Duration) -> bool {
    tokio::select! {
        _ = sleep(duration) => false,
        changed = stop_rx.changed() => changed.is_err() || *stop_rx.borrow(),
    }
}

async fn update_monitor_connection_state(
    app: &AppHandle,
    device_id: &str,
    session_id: u64,
    worker_id: usize,
    connected: bool,
    state: &Arc<Mutex<MonitorConnectionState>>,
) {
    let state_changed = {
        state
            .lock()
            .await
            .apply_worker_connection(worker_id, connected)
    };

    if let Some(next_connected) = state_changed {
        let payload = BatteryMonitorStatusEvent {
            id: device_id.to_string(),
            connected: next_connected,
            session_id,
        };
        emit_battery_monitor_status(app, payload);
    }
}

enum NotificationOutcome {
    Emit(BatteryInfo),
    Stop,
}

fn classify_notification_item(
    item: Option<Result<Vec<u8>, bluest::Error>>,
    user_description: &Option<String>,
) -> NotificationOutcome {
    match item {
        Some(Ok(data)) => NotificationOutcome::Emit(BatteryInfo {
            #[cfg(target_os = "linux")]
            source: None,
            battery_level: data.first().copied(),
            user_description: user_description.clone(),
        }),
        Some(Err(_)) | None => NotificationOutcome::Stop,
    }
}

#[cfg(any(test, not(target_os = "linux")))]
#[derive(Debug, PartialEq, Eq)]
enum ConnectionWaitOutcome {
    Proceed,
    RetryOuter,
}

#[cfg(any(test, not(target_os = "linux")))]
fn classify_connection_wait_event(event: Option<bluest::ConnectionEvent>) -> ConnectionWaitOutcome {
    match event {
        Some(bluest::ConnectionEvent::Connected) => ConnectionWaitOutcome::Proceed,
        Some(bluest::ConnectionEvent::Disconnected) | None => ConnectionWaitOutcome::RetryOuter,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum WorkerConnectionOutcome {
    Continue,
    Stop,
}

fn classify_worker_connection_event(
    event: Option<bluest::ConnectionEvent>,
) -> WorkerConnectionOutcome {
    match event {
        Some(bluest::ConnectionEvent::Connected) => WorkerConnectionOutcome::Continue,
        Some(bluest::ConnectionEvent::Disconnected) | None => WorkerConnectionOutcome::Stop,
    }
}

async fn battery_notification_worker(args: BatteryNotificationWorkerArgs) {
    let BatteryNotificationWorkerArgs {
        app,
        adapter,
        target_device,
        device_id,
        session_id,
        worker_id,
        monitor_connection_state,
        context,
        mut stop_rx,
    } = args;
    let device_ref = crate::diagnostics::device_ref(&device_id);
    let started = std::time::Instant::now();
    log::debug!(
        "event=worker_started device_ref={device_ref} session_id={session_id} worker_id={worker_id}"
    );
    // On Linux the watcher owns the connection stream for the entire set of parts.
    let mut conn_events = if cfg!(target_os = "linux") {
        None
    } else {
        match adapter.device_connection_events(&target_device).await {
            Ok(s) => Some(s),
            Err(e) => {
                log::warn!(
                    "event=connection_subscription_failed device_ref={device_ref} session_id={session_id} worker_id={worker_id} error={e}"
                );
                None
            }
        }
    };

    log::debug!(
        "event=notify_subscribe_request device_id={} description={}",
        device_id,
        context.user_description.as_deref().unwrap_or("Central")
    );
    // Retry a failed subscription without interrupting a live sibling.
    #[cfg(target_os = "linux")]
    let mut context = context;
    #[cfg(target_os = "linux")]
    let mut stream = loop {
        if let Ok(stream) = ble_call(context.characteristic.notify()).await {
            break stream;
        }
        sleep(Duration::from_secs(2)).await;
        publish_initial_readings(
            &app,
            &device_id,
            session_id,
            std::slice::from_mut(&mut context),
        )
        .await;
    };
    #[cfg(not(target_os = "linux"))]
    let mut stream = match context.characteristic.notify().await {
        Ok(stream) => stream,
        Err(e) => {
            log::warn!(
                "event=notify_subscribe_failed device_id={} description={} error={}",
                device_id,
                context.user_description.as_deref().unwrap_or("Central"),
                e
            );
            return;
        }
    };
    log::debug!(
        "event=notify_subscribe_ok device_id={} description={}",
        device_id,
        context.user_description.as_deref().unwrap_or("Central")
    );
    update_monitor_connection_state(
        &app,
        &device_id,
        session_id,
        worker_id,
        true,
        &monitor_connection_state,
    )
    .await;

    #[cfg(target_os = "linux")]
    let mut recovery = context
        .retry_level
        .then(|| Box::pin(bluez::recover_level(&context)));
    loop {
        let notification = stream.next();
        #[cfg(target_os = "linux")]
        let notification = async {
            let Some(read) = &mut recovery else {
                return notification.await;
            };
            // A fresh notification supersedes even an in-flight read.
            tokio::select! {
                biased;
                packet = notification => packet,
                bytes = read => Some(Ok(bytes)),
            }
        };
        tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    log::debug!("event=worker_stopped device_ref={device_ref} session_id={session_id} worker_id={worker_id} elapsed_ms={}", started.elapsed().as_millis());
                    disconnect_device(&adapter, &target_device).await;
                    return;
                }
            }
            value = notification => {
                match &value {
                    Some(Ok(data)) => {
                        log::trace!(
                            "event=notification device_id={} description={} bytes={} parsed={:?}",
                            device_id,
                            context.user_description.as_deref().unwrap_or("Central"),
                            bytes_to_hex(data),
                            data.first().copied()
                        );
                    }
                    Some(Err(e)) => {
                        log::warn!(
                            "event=notification_stream_error device_id={} description={} error={}",
                            device_id,
                            context.user_description.as_deref().unwrap_or("Central"),
                            e
                        );
                    }
                    None => {
                        log::warn!(
                            "event=notification_stream_ended device_id={} description={}",
                            device_id,
                            context.user_description.as_deref().unwrap_or("Central")
                        );
                    }
                }

                match classify_notification_item(value, &context.user_description) {
                    NotificationOutcome::Emit(battery_info) => {
                        #[cfg(target_os = "linux")]
                        let battery_info = {
                            if matches!(battery_info.battery_level, Some(0..=100)) {
                                recovery = None;
                            } else {
                                recovery.get_or_insert_with(|| Box::pin(bluez::recover_level(&context)));
                            }
                            BatteryInfo { source: Some(context.source), ..battery_info }
                        };
                        let payload = BatteryInfoNotificationEvent {
                            id: device_id.clone(),
                            battery_info,
                            session_id,
                        };
                        crate::monitor::on_battery_info_notification(payload.clone());
                        emit_battery_info_notification(&app, payload);
                    }
                    NotificationOutcome::Stop => break,
                }
            }
            // Detect disconnection
            conn_event = async {
                match conn_events.as_mut() {
                    Some(s) => s.next().await,
                    None => std::future::pending().await,
                }
            } => {
                match classify_worker_connection_event(conn_event) {
                    WorkerConnectionOutcome::Continue => {}
                    WorkerConnectionOutcome::Stop => {
                        log::info!("event=worker_disconnected device_ref={device_ref} session_id={session_id} worker_id={worker_id}");
                        break;
                    }
                }
            }
        }
    }

    // An individual BlueZ stream can end while the device is still connected.
    #[cfg(not(target_os = "linux"))]
    update_monitor_connection_state(
        &app,
        &device_id,
        session_id,
        worker_id,
        false,
        &monitor_connection_state,
    )
    .await;
    log::debug!(
        "event=worker_finished device_ref={device_ref} session_id={session_id} worker_id={worker_id} elapsed_ms={}",
        started.elapsed().as_millis()
    );
}

async fn battery_connection_watcher(
    app: AppHandle,
    adapter: Adapter,
    device_id: String,
    session_id: u64,
    mut stop_rx: watch::Receiver<bool>,
    #[cfg(target_os = "linux")] mut link: Option<tokio::sync::oneshot::Sender<()>>,
) {
    log::debug!("event=connection_watcher_started device_id={device_id}");
    let publish_status = |connected| {
        emit_battery_monitor_status(
            &app,
            BatteryMonitorStatusEvent {
                id: device_id.clone(),
                connected,
                session_id,
            },
        );
    };

    'outer: loop {
        if *stop_rx.borrow() {
            log::debug!("event=connection_watcher_stopped device_id={device_id}");
            return;
        }

        // Poll connected_devices_with_services instead of discover_devices.
        // discover_devices starts an active BLE radio scan which is expensive:
        // on Windows the WinRT BluetoothLEAdvertisementWatcher floods the
        // message pump with callbacks, making the system tray menu unresponsive
        // and the whole system sluggish — especially when multiple disconnected
        // devices each run their own scan concurrently.
        // ZMK keyboards reconnect through OS-level BLE bonding, so we only need
        // to check whether the device has appeared in the connected list.
        log::debug!("event=connection_poll device_id={device_id}");
        let target_device = loop {
            #[cfg(target_os = "linux")]
            let target = tokio::select! {
                _ = stop_rx.wait_for(|stop| *stop) => return,
                result = bluez::connected_device(&adapter, &device_id) => result,
            };
            #[cfg(not(target_os = "linux"))]
            let target = connected_devices_for_lookup(&adapter).await.map(|devices| {
                devices
                    .into_iter()
                    .find(|d| is_target_device(d, &device_id))
            });
            match target {
                Ok(Some(device)) => {
                    log::debug!("event=connection_target_found device_id={device_id}");
                    break device;
                }
                #[cfg(target_os = "linux")]
                Ok(None) if link.take().is_some() => {
                    publish_status(false);
                }
                Ok(None) => {}
                Err(e) => {
                    log::warn!("event=connection_poll_failed device_id={device_id} error={e}");
                }
            }
            if wait_for_retry_or_stop(&mut stop_rx, Duration::from_secs(5)).await {
                return;
            }
        };

        log::debug!("event=connect_request mode=watcher device_id={device_id}");
        // On macOS, bluest connection should be Established before subscribing to device_connection_events().
        // See https://docs.rs/bluest/latest/bluest/struct.Adapter.html#method.device_connection_events
        #[cfg(target_os = "linux")]
        let connection = tokio::select! {
            _ = stop_rx.wait_for(|stop| *stop) => return,
            result = ble_call(adapter.connect_device(&target_device)) => result,
        };
        #[cfg(not(target_os = "linux"))]
        let connection = adapter.connect_device(&target_device).await;
        if let Err(e) = connection {
            log::warn!("event=connect_failed mode=watcher device_id={device_id} error={e}");
            if wait_for_retry_or_stop(&mut stop_rx, Duration::from_secs(2)).await {
                return;
            }
            continue 'outer;
        }

        // Keep watching the same link across initial reads, retries and rediscovery.
        #[cfg(target_os = "linux")]
        let mut current_link = match link.take() {
            Some(active) if !active.is_closed() => active,
            previous => {
                if previous.is_some() {
                    publish_status(false);
                }
                bluez::track_link(adapter.clone(), target_device.clone()).await
            }
        };
        #[cfg(not(target_os = "linux"))]
        let mut conn_events = match adapter.device_connection_events(&target_device).await {
            Ok(s) => s,
            Err(e) => {
                log::warn!(
                    "event=connection_events_subscribe_failed device_id={device_id} error={e}"
                );
                if wait_for_retry_or_stop(&mut stop_rx, Duration::from_secs(2)).await {
                    disconnect_device(&adapter, &target_device).await;
                    return;
                }
                continue 'outer;
            }
        };

        // Check whether the device is already connected (returned in the connected-first batch).
        #[cfg(not(target_os = "linux"))]
        let already_connected = connected_devices_for_lookup(&adapter)
            .await
            .map(|devs| devs.iter().any(|d| is_target_device(d, &device_id)))
            .unwrap_or(false);

        #[cfg(not(target_os = "linux"))]
        if !already_connected {
            // Wait for ConnectionEvent::Connected.
            log::debug!("event=connection_wait device_id={device_id}");
            loop {
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            disconnect_device(&adapter, &target_device).await;
                            return;
                        }
                    }
                    event = conn_events.next() => {
                        match &event {
                            Some(bluest::ConnectionEvent::Connected) => {
                                log::debug!("event=connection_event_connected device_id={device_id}");
                            }
                            Some(bluest::ConnectionEvent::Disconnected) => {
                                log::debug!("event=connection_event_disconnected device_id={device_id}");
                            }
                            None => {
                                log::warn!("event=connection_events_ended device_id={device_id}");
                            }
                        }

                        match classify_connection_wait_event(event) {
                            ConnectionWaitOutcome::Proceed => break,
                            ConnectionWaitOutcome::RetryOuter => {
                                if wait_for_retry_or_stop(&mut stop_rx, Duration::from_secs(2)).await {
                                    disconnect_device(&adapter, &target_device).await;
                                    return;
                                }
                                continue 'outer;
                            }
                        }
                    }
                }
            }
        } else {
            log::debug!("event=device_already_connected device_id={device_id}");
        }

        #[cfg(target_os = "linux")]
        let mut stop = stop_rx.clone();
        // Return the retry delay, or stop when the device cannot notify.
        let monitor = async {
            let mut contexts = match get_battery_characteristic_contexts(&target_device).await {
                Ok(c) => c,
                Err(e) => {
                    log::warn!(
                        "event=characteristic_lookup_failed device_id={device_id} error={e}"
                    );
                    return Some(2);
                }
            };

            let candidates = notification_candidates(&contexts).await;
            #[cfg(target_os = "linux")]
            if matches!(candidates, Err(MonitorStartError::UnsupportedNotifications)) {
                log::warn!("event=notifications_unsupported mode=watcher device_id={device_id}");
                crate::monitor::on_battery_monitor_unsupported(device_id.clone(), session_id).await;
                return None;
            }
            let notify_indices = candidates.unwrap_or_default();
            if notify_indices.is_empty() {
                log::warn!("event=notify_characteristic_missing device_id={device_id}");
                return Some(5);
            }

            publish_status(true);

            publish_initial_readings(&app, &device_id, session_id, &mut contexts).await;

            log::debug!(
                "event=notification_workers_started workers={} device_id={device_id}",
                notify_indices.len()
            );

            let monitor_connection_state = Arc::new(Mutex::new(MonitorConnectionState::default()));
            let mut workers = Vec::new();
            for (worker_id, index) in notify_indices.into_iter().enumerate() {
                let args = BatteryNotificationWorkerArgs {
                    app: app.clone(),
                    adapter: adapter.clone(),
                    target_device: target_device.clone(),
                    device_id: device_id.clone(),
                    session_id,
                    worker_id,
                    monitor_connection_state: monitor_connection_state.clone(),
                    context: contexts[index].clone(),
                    stop_rx: stop_rx.clone(),
                };
                #[cfg(target_os = "linux")]
                workers.push(bluez::watch_part(args, &contexts));
                #[cfg(not(target_os = "linux"))]
                workers.push(tokio::spawn(battery_notification_worker(args)));
            }

            // Dropping this future on a BlueZ disconnect cancels even a pending descriptor read.
            #[cfg(target_os = "linux")]
            if futures_util::future::try_join_all(workers).await.is_err() {
                // The missing part is back. Rediscover now without another retry delay.
                return Some(0);
            }
            #[cfg(not(target_os = "linux"))]
            futures_util::future::join_all(workers).await;
            #[cfg(not(target_os = "linux"))]
            if !monitor_connection_state.lock().await.ever_connected {
                log::warn!("event=notification_workers_never_connected device_id={device_id}");
                publish_status(false);
            }

            Some(2)
        };
        #[cfg(target_os = "linux")]
        let delay = tokio::select! {
            biased;
            _ = stop.wait_for(|value| *value) => return,
            _ = current_link.closed() => {
                publish_status(false);
                Some(2)
            }
            delay = monitor => {
                link = Some(current_link);
                delay
            },
        };
        #[cfg(not(target_os = "linux"))]
        let delay = monitor.await;
        let Some(delay) = delay else { return };
        log::debug!("event=notification_workers_finished device_id={device_id}");

        if *stop_rx.borrow() {
            disconnect_device(&adapter, &target_device).await;
            return;
        }
        if wait_for_retry_or_stop(&mut stop_rx, Duration::from_secs(delay)).await {
            disconnect_device(&adapter, &target_device).await;
            return;
        }
    }
}

async fn stop_monitor_task(id: &str, monitor: MonitorTask) {
    log::debug!("event=monitor_stop_request device_id={id}");
    let _ = monitor.stop_tx.send(true);
    for handle in monitor.join_handles {
        let abort_handle = handle.abort_handle();
        if tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .is_err()
        {
            log::warn!("event=monitor_stop_timeout device_id={id}");
            abort_handle.abort();
        }
    }
    log::debug!("event=monitor_stopped device_id={id}");
}

async fn stop_battery_notification_monitor_internal(id: &str) {
    let monitor = {
        let mut monitors = MONITORS.lock().await;
        monitors.remove(id)
    };

    if let Some(monitor) = monitor {
        stop_monitor_task(id, monitor).await;
    }
}

pub(crate) async fn stop_battery_notification_monitor_if_session(id: String, session_id: u64) {
    let monitor = {
        let mut monitors = MONITORS.lock().await;
        let matches = monitors
            .get(&id)
            .map(|monitor| monitor.session_id == session_id)
            .unwrap_or(false);
        if matches { monitors.remove(&id) } else { None }
    };

    if let Some(monitor) = monitor {
        stop_monitor_task(&id, monitor).await;
    }
}

#[tauri::command]
pub async fn stop_all_battery_monitors() {
    let all_monitors: Vec<(String, MonitorTask)> = {
        let mut monitors = MONITORS.lock().await;
        monitors.drain().collect()
    };

    log::debug!("event=monitors_stop_request count={}", all_monitors.len());

    for (id, monitor) in all_monitors {
        stop_monitor_task(&id, monitor).await;
    }

    log::debug!("event=monitors_stopped");
}

#[tauri::command]
pub async fn list_battery_devices() -> Result<Vec<BleDeviceInfo>, String> {
    let adapter = get_adapter().await?;

    log::debug!("event=device_list_request");
    #[cfg(target_os = "linux")]
    let result = bluez::list_devices(&adapter).await?;
    #[cfg(not(target_os = "linux"))]
    let devices = connected_devices_for_lookup(&adapter).await?;
    #[cfg(target_os = "windows")]
    let devices = filter_battery_devices(devices).await;

    #[cfg(not(target_os = "linux"))]
    let mut result = Vec::new();
    #[cfg(not(target_os = "linux"))]
    for device in devices.into_iter() {
        let name = match device.name() {
            Ok(n) => n.to_string(),
            Err(_) => continue,
        };
        let id = format_device_id_for_store(&device);
        result.push(BleDeviceInfo { name, id });
    }
    log::debug!("event=device_list_response count={}", result.len());

    Ok(result)
}

#[tauri::command]
pub async fn get_battery_info(id: String) -> Result<Vec<BatteryInfo>, String> {
    let infos = poll_battery_info(id)
        .await?
        .ok_or("Device not found")?
        .infos;
    #[cfg(target_os = "linux")]
    let infos = infos.into_iter().filter(BatteryInfo::identified).collect();
    Ok(infos)
}

#[derive(Debug, Default)]
pub(crate) struct PollReading {
    pub(crate) infos: Vec<BatteryInfo>,
    pub(crate) reconnected: bool,
    #[cfg(target_os = "linux")]
    pub(crate) link: Option<tokio::sync::oneshot::Sender<()>>,
}

// None distinguishes a lost BlueZ link from a failed read on the same link.
pub(crate) async fn poll_battery_info(id: String) -> Result<Option<PollReading>, String> {
    let adapter = get_adapter().await?;
    #[cfg(target_os = "linux")]
    let Some(target_device) = bluez::connected_device(&adapter, &id).await? else {
        return Ok(None);
    };
    #[cfg(not(target_os = "linux"))]
    let target_device = get_target_device(&adapter, &id).await?;

    #[cfg(target_os = "linux")]
    let mut link = bluez::track_link(adapter.clone(), target_device.clone()).await;
    let read = read_connected_battery(adapter, target_device, &id);
    #[cfg(target_os = "linux")]
    let infos = tokio::select! {
        biased;
        _ = link.closed() => return Ok(None),
        result = read => result?,
    };
    #[cfg(not(target_os = "linux"))]
    let infos = read.await?;
    Ok(Some(PollReading {
        infos,
        reconnected: false,
        #[cfg(target_os = "linux")]
        link: Some(link),
    }))
}

async fn read_connected_battery(
    adapter: Adapter,
    target_device: Device,
    id: &str,
) -> Result<Vec<BatteryInfo>, String> {
    log::debug!("event=connect_request mode=polling device_id={id}");
    ble_call(adapter.connect_device(&target_device)).await?;
    log::debug!("event=connect_ok mode=polling device_id={id}");

    let contexts = get_battery_characteristic_contexts(&target_device).await?;
    let battery_infos = read_battery_infos_strict(&contexts).await?;

    log::debug!("event=disconnect_request mode=polling device_id={id}");
    disconnect_device(&adapter, &target_device).await;
    log::debug!("event=disconnect_ok mode=polling device_id={id}");

    Ok(battery_infos)
}

pub(crate) async fn start_battery_notification_monitor_with_session(
    app: AppHandle,
    id: String,
) -> Result<BatteryMonitorStartResult, MonitorStartError> {
    log::debug!("event=notification_monitor_start_request device_id={}", id);
    let session_id = next_session_id();
    let adapter = get_adapter().await.map_err(MonitorStartError::Transient)?;

    let (stop_tx, stop_rx) = watch::channel(false);
    let initial_battery_infos;

    // Try to read initial battery info if the device is currently connected.
    let target = get_target_device(&adapter, &id).await;
    let connected = target.is_ok();
    #[cfg(target_os = "linux")]
    let initial_link = match &target {
        Ok(device) => Some(bluez::track_link(adapter.clone(), device.clone()).await),
        Err(_) => None,
    };
    match target {
        Ok(target_device) => {
            log::debug!("event=connect_request mode=notification device_id={id}");
            ble_call(adapter.connect_device(&target_device))
                .await
                .map_err(MonitorStartError::Transient)?;
            log::debug!("event=connect_ok mode=notification device_id={id}");

            let contexts = get_battery_characteristic_contexts(&target_device)
                .await
                .map_err(MonitorStartError::Transient)?;
            if contexts.is_empty() && !cfg!(target_os = "linux") {
                return Err(MonitorStartError::Transient(
                    "Battery level characteristic not found".to_string(),
                ));
            }

            initial_battery_infos = read_battery_infos_best_effort(&contexts).await;

            // Verify that at least one characteristic supports notifications.
            notification_candidates(&contexts).await?;
        }
        Err(e) => {
            log::info!("event=device_missing_at_start device_id={id} error={e}");
            initial_battery_infos = vec![];
        }
    }

    // Always use the connection watcher so that reconnections after a power-off
    // cycle obtain a fresh Device handle instead of reusing a potentially stale
    // one.
    let id_c = id.clone();

    #[cfg(target_os = "linux")]
    let (registered, ready) = tokio::sync::oneshot::channel();
    let join_handles = vec![tokio::spawn(async move {
        #[cfg(target_os = "linux")]
        {
            // Do not publish an initial reading until the actor has applied the startup result.
            let mut stop = stop_rx.clone();
            tokio::select! {
                _ = stop.wait_for(|value| *value) => return,
                result = ready => if result.is_err() { return; }
            }
        }
        battery_connection_watcher(
            app,
            adapter,
            id_c,
            session_id,
            stop_rx,
            #[cfg(target_os = "linux")]
            initial_link,
        )
        .await;
    })];

    let task = MonitorTask {
        session_id,
        stop_tx,
        join_handles,
    };
    let (replaced, rejected) = {
        let mut monitors = MONITORS.lock().await;
        let has_newer_session = monitors
            .get(&id)
            .map(|monitor| monitor.session_id > session_id)
            .unwrap_or(false);
        if has_newer_session {
            (None, Some(task))
        } else {
            (monitors.insert(id.clone(), task), None)
        }
    };
    if let Some(monitor) = replaced {
        stop_monitor_task(&id, monitor).await;
    }
    if let Some(monitor) = rejected {
        stop_monitor_task(&id, monitor).await;
    }

    log::debug!("event=notification_monitor_start_ok");

    Ok(BatteryMonitorStartResult {
        session_id,
        battery_infos: initial_battery_infos,
        connected,
        #[cfg(target_os = "linux")]
        registered,
    })
}

#[tauri::command]
pub async fn start_battery_notification_monitor(
    app: AppHandle,
    id: String,
) -> Result<Vec<BatteryInfo>, String> {
    let started = start_battery_notification_monitor_with_session(app, id)
        .await
        .map_err(|e| e.to_string())?;
    #[cfg(target_os = "linux")]
    let _ = started.registered.send(());
    let infos = started.battery_infos;
    #[cfg(target_os = "linux")]
    let infos = infos.into_iter().filter(BatteryInfo::identified).collect();
    Ok(infos)
}

#[tauri::command]
pub async fn stop_battery_notification_monitor(id: String) -> Result<(), String> {
    log::debug!("event=notification_monitor_stop_request device_id={id}");
    stop_battery_notification_monitor_internal(&id).await;
    log::debug!("event=notification_monitor_stop_ok device_id={id}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::watch;

    #[test]
    fn notification_capability_distinguishes_unsupported_from_read_failure() {
        assert!(matches!(
            notification_capability([Ok((false, false)), Ok((false, false))]),
            Err(MonitorStartError::UnsupportedNotifications)
        ));
        assert!(matches!(
            notification_capability([Ok((false, false)), Err("read failed".to_string())]),
            Err(MonitorStartError::Transient(_))
        ));
        assert!(matches!(
            notification_capability([Err("read failed".to_string()), Ok((true, false))]),
            Ok(())
        ));
        assert!(matches!(
            notification_capability([Err("read failed".to_string())]),
            Err(MonitorStartError::Transient(_))
        ));
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    #[tokio::test]
    #[ignore = "requires a connected BLE battery device and Bluetooth access"]
    async fn battery_lookup_and_read_without_discovery_wait() {
        let devices = tokio::time::timeout(Duration::from_secs(15), list_battery_devices())
            .await
            .expect("battery device listing must finish before the UI timeout")
            .expect("battery device listing failed");
        assert!(!devices.is_empty(), "connect a BLE battery device first");

        let adapter = get_adapter().await.unwrap();
        let target = tokio::time::timeout(
            Duration::from_secs(3),
            get_target_device(&adapter, &devices[0].id),
        )
        .await
        .expect("registered device lookup must not wait for service discovery")
        .unwrap();
        let infos = tokio::time::timeout(Duration::from_secs(10), async {
            let contexts = get_battery_characteristic_contexts(&target).await?;
            read_battery_infos_strict(&contexts).await
        })
        .await
        .expect("battery read timed out")
        .unwrap();
        assert!(infos.iter().any(|info| info.battery_level.is_some()));

        let absent = tokio::time::timeout(
            Duration::from_secs(3),
            get_target_device(&adapter, "nonexistent-device"),
        )
        .await
        .expect("absent device lookup must not wait for service discovery");
        assert_eq!(absent.unwrap_err(), "Device not found");
    }

    #[test]
    fn first_worker_connect_flips_aggregate_to_connected() {
        let mut state = MonitorConnectionState::default();
        assert_eq!(state.apply_worker_connection(0, true), Some(true));
        assert!(state.is_connected);
    }

    #[test]
    fn second_worker_connect_does_not_re_emit() {
        let mut state = MonitorConnectionState::default();
        state.apply_worker_connection(0, true);
        assert_eq!(state.apply_worker_connection(1, true), None);
    }

    #[test]
    fn partial_disconnect_keeps_connected() {
        let mut state = MonitorConnectionState::default();
        state.apply_worker_connection(0, true);
        state.apply_worker_connection(1, true);
        assert_eq!(state.apply_worker_connection(0, false), None);
        assert!(state.is_connected);
    }

    #[test]
    fn last_worker_disconnect_flips_to_disconnected() {
        let mut state = MonitorConnectionState::default();
        state.apply_worker_connection(0, true);
        state.apply_worker_connection(1, true);
        state.apply_worker_connection(0, false);
        assert_eq!(state.apply_worker_connection(1, false), Some(false));
        assert!(!state.is_connected);
    }

    #[test]
    fn disconnect_of_unknown_worker_is_noop() {
        let mut state = MonitorConnectionState::default();
        assert_eq!(state.apply_worker_connection(7, false), None);
        assert!(!state.is_connected);
    }

    #[test]
    fn reconnect_after_full_disconnect_emits_again() {
        let mut state = MonitorConnectionState::default();
        state.apply_worker_connection(0, true);
        state.apply_worker_connection(0, false);
        assert_eq!(state.apply_worker_connection(0, true), Some(true));
    }

    #[test]
    fn ever_connected_starts_false_and_latches_on_connect() {
        let mut state = MonitorConnectionState::default();
        assert!(!state.ever_connected);
        state.apply_worker_connection(0, true);
        assert!(state.ever_connected);
        state.apply_worker_connection(0, false);
        assert!(state.ever_connected);
    }

    #[test]
    fn ever_connected_stays_false_when_only_disconnects_applied() {
        let mut state = MonitorConnectionState::default();
        state.apply_worker_connection(0, false);
        assert!(!state.ever_connected);
    }

    #[test]
    fn internal_session_id_is_not_exposed_in_event_json() {
        let event = BatteryInfoNotificationEvent {
            id: "device-1".to_string(),
            battery_info: BatteryInfo {
                #[cfg(target_os = "linux")]
                source: Some(bluez::Source {
                    id: 42,
                    pending: false,
                    part_count: 2,
                }),
                battery_level: Some(80),
                user_description: Some("Central".to_string()),
            },
            session_id: 42,
        };
        let json = serde_json::to_value(&event).expect("serialize event");
        assert_eq!(json["id"], "device-1");
        assert_eq!(json["battery_info"]["battery_level"], 80);
        assert!(json.get("session_id").is_none());
        assert!(json["battery_info"].get("source").is_none());
        let decoded: BatteryInfoNotificationEvent =
            serde_json::from_value(json).expect("deserialize event");
        assert_eq!(decoded.session_id, 0);
    }

    #[test]
    fn bytes_to_hex_formats_uppercase_space_separated() {
        assert_eq!(bytes_to_hex(&[0x00, 0xAB, 0x05]), "00 AB 05");
        assert_eq!(bytes_to_hex(&[]), "");
    }

    #[test]
    fn sanitize_device_text_passes_normal_names() {
        assert_eq!(sanitize_device_text("Central"), "Central");
        assert_eq!(sanitize_device_text("Peripheral"), "Peripheral");
        assert_eq!(sanitize_device_text("Left half"), "Left half");
    }

    #[test]
    fn sanitize_device_text_strips_leading_triggers() {
        assert_eq!(sanitize_device_text("=X"), "X");
        assert_eq!(sanitize_device_text("+X"), "X");
        assert_eq!(sanitize_device_text("-X"), "X");
        assert_eq!(sanitize_device_text("@X"), "X");
        assert_eq!(sanitize_device_text("\tX"), "X");
        assert_eq!(sanitize_device_text("=+-@X"), "X");
        assert_eq!(sanitize_device_text("=cmd()"), "cmd()");
    }

    #[test]
    fn sanitize_device_text_preserves_interior_chars() {
        assert_eq!(sanitize_device_text("Left-half"), "Left-half");
        assert_eq!(sanitize_device_text("A=B"), "A=B");
    }

    #[test]
    fn notification_with_data_emits_first_byte() {
        let user_description = Some("Central".to_string());
        let outcome = classify_notification_item(Some(Ok(vec![87, 1, 2])), &user_description);

        match outcome {
            NotificationOutcome::Emit(info) => {
                assert_eq!(info.battery_level, Some(87));
                assert_eq!(info.user_description, user_description);
            }
            NotificationOutcome::Stop => panic!("notification data should emit battery info"),
        }
    }

    #[test]
    fn notification_with_empty_data_emits_none_level() {
        let user_description = Some("Peripheral".to_string());
        let outcome = classify_notification_item(Some(Ok(vec![])), &user_description);

        match outcome {
            NotificationOutcome::Emit(info) => {
                assert_eq!(info.battery_level, None);
                assert_eq!(info.user_description, user_description);
            }
            NotificationOutcome::Stop => panic!("empty notification data should emit battery info"),
        }
    }

    #[test]
    fn notification_error_stops_worker() {
        let outcome =
            classify_notification_item(Some(Err(bluest::error::ErrorKind::Other.into())), &None);

        assert!(matches!(outcome, NotificationOutcome::Stop));
    }

    #[test]
    fn notification_stream_end_stops_worker() {
        let outcome = classify_notification_item(None, &None);

        assert!(matches!(outcome, NotificationOutcome::Stop));
    }

    #[test]
    fn connection_wait_connected_proceeds() {
        assert_eq!(
            classify_connection_wait_event(Some(bluest::ConnectionEvent::Connected)),
            ConnectionWaitOutcome::Proceed
        );
    }

    #[test]
    fn connection_wait_disconnected_retries() {
        assert_eq!(
            classify_connection_wait_event(Some(bluest::ConnectionEvent::Disconnected)),
            ConnectionWaitOutcome::RetryOuter
        );
    }

    #[test]
    fn connection_wait_stream_end_retries() {
        assert_eq!(
            classify_connection_wait_event(None),
            ConnectionWaitOutcome::RetryOuter
        );
    }

    #[test]
    fn connection_worker_connected_continues() {
        assert_eq!(
            classify_worker_connection_event(Some(bluest::ConnectionEvent::Connected)),
            WorkerConnectionOutcome::Continue
        );
    }

    #[test]
    fn connection_worker_disconnected_stops() {
        assert_eq!(
            classify_worker_connection_event(Some(bluest::ConnectionEvent::Disconnected)),
            WorkerConnectionOutcome::Stop
        );
    }

    #[test]
    fn connection_worker_stream_end_stops() {
        assert_eq!(
            classify_worker_connection_event(None),
            WorkerConnectionOutcome::Stop
        );
    }

    #[tokio::test(start_paused = true)]
    async fn wait_for_retry_elapses_returns_false() {
        let (_tx, mut rx) = watch::channel(false);
        let result = wait_for_retry_or_stop(&mut rx, Duration::from_secs(5)).await;
        assert!(!result);
    }

    #[tokio::test(start_paused = true)]
    async fn wait_for_retry_stop_signal_returns_true() {
        let (tx, mut rx) = watch::channel(false);
        let handle =
            tokio::spawn(
                async move { wait_for_retry_or_stop(&mut rx, Duration::from_secs(60)).await },
            );
        tx.send(true).unwrap();
        assert!(handle.await.unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn wait_for_retry_sender_dropped_returns_true() {
        let (tx, mut rx) = watch::channel(false);
        let handle =
            tokio::spawn(
                async move { wait_for_retry_or_stop(&mut rx, Duration::from_secs(60)).await },
            );
        drop(tx);
        assert!(handle.await.unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn wait_for_retry_false_signal_returns_false_immediately() {
        let (tx, mut rx) = watch::channel(false);
        let handle =
            tokio::spawn(
                async move { wait_for_retry_or_stop(&mut rx, Duration::from_secs(60)).await },
            );
        tx.send(false).unwrap();
        tokio::task::yield_now().await;
        assert!(handle.is_finished());
        assert!(!handle.await.unwrap());
    }
}
