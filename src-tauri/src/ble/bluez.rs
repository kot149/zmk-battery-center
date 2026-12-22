//! Keep BlueZ calls for one peripheral independent of every other peripheral.
use super::*;
use futures_util::future::join_all;
use std::hash::{DefaultHasher, Hash, Hasher};
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout, timeout_at};

// BlueZ characteristic identity is only used within this process.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Source {
    pub(crate) id: u64,
    pub(crate) pending: bool,
    pub(crate) part_count: usize,
}

impl Source {
    pub(crate) fn unresolved(self) -> bool {
        self.part_count > 1 && self.pending
    }
}

pub(super) const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(8);

// A disconnect ends every operation that still owns handles from this link.
pub(super) async fn on_link<F: Future>(
    mut events: impl futures_util::Stream<Item = bluest::ConnectionEvent> + Unpin,
    operation: F,
) -> Option<F::Output> {
    tokio::select! {
        biased;
        _ = async {
            while let Some(bluest::ConnectionEvent::Connected) = events.next().await {}
        } => None,
        result = operation => Some(result),
    }
}

// Dropping the sender stops the passive listener. A closed receiver means the
// old handles cannot be trusted, even if BlueZ already reports Connected again.
pub(super) async fn track_link(adapter: Adapter, device: Device) -> oneshot::Sender<()> {
    let (ready, started) = oneshot::channel();
    let (link, end) = oneshot::channel();
    tokio::spawn(async move {
        if let Ok(events) = ble_call(adapter.device_connection_events(&device)).await {
            let _ = ready.send(());
            on_link(events, end).await;
        }
    });
    let _ = started.await;
    link
}

pub(super) async fn connected_device(
    adapter: &Adapter,
    id: &str,
) -> Result<Option<Device>, String> {
    // Bluest's Linux ID deserializes from the address stored by the app.
    let id = bluest::DeviceId::deserialize(serde_json::Value::String(id.to_owned()))
        .map_err(|_| "Device not found")?;
    let device = ble_call(adapter.open_device(&id)).await?;
    let connected = timeout(DISCOVERY_TIMEOUT, device.is_connected())
        .await
        .map_err(|e| e.to_string())?;
    Ok(connected.then_some(device))
}

pub(super) async fn get_target_device(adapter: &Adapter, id: &str) -> Result<Device, String> {
    connected_device(adapter, id)
        .await?
        .ok_or_else(|| "Device not found".into())
}

async fn battery_services(device: &Device) -> bluest::Result<Vec<bluest::Service>> {
    let mut services = Vec::new();
    for service in device.services().await? {
        if service.uuid_async().await? == BATTERY_SERVICE_UUID {
            services.push(service);
        }
    }
    Ok(services)
}

pub(super) async fn list_devices(adapter: &Adapter) -> Result<Vec<BleDeviceInfo>, String> {
    // Bluest checks Connected serially. Get the addresses first, then check in parallel.
    let session = bluer::Session::new().await.map_err(|e| e.to_string())?;
    let bluez = session.default_adapter().await.map_err(|e| e.to_string())?;
    let addresses = bluez.device_addresses().await.map_err(|e| e.to_string())?;
    let checks = addresses.into_iter().map(|address| async move {
        timeout(DISCOVERY_TIMEOUT, async {
            let id = address.to_string();
            let device = get_target_device(adapter, &id).await.ok()?;
            if battery_services(&device).await.ok()?.is_empty() {
                return None;
            }
            Some(BleDeviceInfo {
                id: format_device_id_for_store(&device),
                name: device.name_async().await.ok()?,
            })
        })
        .await
        .ok()
        .flatten()
    });
    Ok(join_all(checks).await.into_iter().flatten().collect())
}

async fn battery_levels(device: &Device, deadline: Instant) -> Result<Vec<Characteristic>, String> {
    let discover = async {
        let mut levels = Vec::new();
        for service in battery_services(device).await? {
            for characteristic in service.characteristics().await? {
                if characteristic.uuid_async().await? == BATTERY_LEVEL_UUID {
                    levels.push(characteristic);
                }
            }
        }
        Ok::<_, bluest::Error>(levels)
    };
    // Empty discovery is retryable on an already connected BlueZ link.
    let Ok(levels) = timeout_at(deadline, discover).await else {
        return Ok(Vec::new());
    };
    levels.map_err(|e| e.to_string())
}

pub(super) async fn get_battery_characteristic_contexts(
    device: &Device,
) -> Result<Vec<BatteryCharacteristicContext>, String> {
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    let levels = battery_levels(device, deadline).await?;
    let part_count = levels.len();
    let parts = levels.into_iter().map(|characteristic| async move {
        let description = timeout_at(deadline, read_user_description(device, &characteristic))
            .await
            .ok()
            .and_then(Result::ok);
        let mut hash = DefaultHasher::new();
        characteristic.hash(&mut hash);
        BatteryCharacteristicContext {
            characteristic,
            retry_level: false,
            source: Source {
                id: hash.finish(),
                pending: description.is_none(),
                part_count,
            },
            user_description: description.flatten(),
        }
    });
    Ok(join_all(parts).await)
}

pub(super) async fn read_battery_infos_strict(
    contexts: &[BatteryCharacteristicContext],
) -> Result<Vec<BatteryInfo>, String> {
    if contexts.is_empty() {
        return Err("Battery level characteristic not found".into());
    }
    let infos = read_battery_infos_best_effort(contexts).await;
    if infos
        .iter()
        .all(|info| !matches!(info.battery_level, Some(0..=100)))
    {
        return Err("Battery level unavailable".into());
    }
    Ok(infos)
}

// Poll only the affected characteristic until it reports a valid level again.
pub(super) async fn recover_level(part: &BatteryCharacteristicContext) -> Vec<u8> {
    let mut delay = Duration::from_secs(5);
    loop {
        sleep(delay).await;
        if let Ok(bytes) = ble_call(part.characteristic.read()).await
            && matches!(bytes.first(), Some(0..=100))
        {
            return bytes;
        }
        delay = (delay * 2).min(Duration::from_secs(30));
    }
}

// A missing split label must not block subscriptions for the other parts.
async fn resolve_part(
    mut args: BatteryNotificationWorkerArgs,
) -> Option<BatteryNotificationWorkerArgs> {
    let part = &mut args.context;
    if !part.source.pending {
        return Some(args);
    }
    loop {
        sleep(Duration::from_secs(5)).await;
        let read = read_user_description(&args.target_device, &part.characteristic);
        match timeout(DISCOVERY_TIMEOUT, read).await {
            Ok(Ok(name)) => {
                part.user_description = name;
                part.source.pending = false;
                break;
            }
            _ if part.source.part_count == 1 => return Some(args),
            _ => continue,
        }
    }
    publish_initial_readings(
        &args.app,
        &args.device_id,
        args.session_id,
        std::slice::from_mut(part),
    )
    .await;
    if matches!(ble_call(part.characteristic.properties()).await, Ok(p) if !p.notify && !p.indicate)
    {
        return None;
    }
    Some(args)
}

// Keep sibling subscriptions alive until the lost characteristic returns or moves.
pub(super) async fn watch_part(
    args: BatteryNotificationWorkerArgs,
    parts: &[BatteryCharacteristicContext],
) -> Result<(), ()> {
    let Some(args) = resolve_part(args).await else {
        return Ok(());
    };
    let device = args.target_device.clone();
    let lost = args.context.characteristic.clone();
    let stale = BatteryInfoNotificationEvent {
        id: args.device_id.clone(),
        session_id: args.session_id,
        battery_info: args.context.info(None),
    };
    battery_notification_worker(args).await;
    crate::monitor::on_battery_info_notification(stale);
    let mut delay = Duration::from_secs(2);
    loop {
        sleep(delay).await;
        if let Ok(levels) = battery_levels(&device, Instant::now() + DISCOVERY_TIMEOUT).await
            && levels.iter().any(|level| {
                level == &lost || !parts.iter().any(|part| part.characteristic == *level)
            })
        {
            // Restart the watcher so all handles and descriptions are resolved together.
            return Err(());
        }
        delay = (delay * 2).min(Duration::from_secs(30));
    }
}
