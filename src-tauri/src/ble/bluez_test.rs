use super::*;
use std::future::pending;
use tokio::time::timeout;
use zbus::{fdo::ObjectManager, message::Header};

const ADAPTER: &str = "/org/bluez/hci0";
const HEALTHY: &str = "12:23:34:45:56:01";
const STALLED: &str = "12:23:34:45:56:02";
const UNRESOLVED: &str = "12:23:34:45:56:03";
const SLOW_UUID: &str = "12:23:34:45:56:04";
const SPLIT: &str = "12:23:34:45:56:05";
const WRONG_SERVICE: &str = "12:23:34:45:56:06";
const WRONG_LEVEL: &str = "12:23:34:45:56:07";

struct MockAdapter;

#[zbus::interface(name = "org.bluez.Adapter1")]
impl MockAdapter {
    #[zbus(property)]
    fn powered(&self) -> bool {
        true
    }
}

struct MockDevice(&'static str);

#[zbus::interface(name = "org.bluez.Device1")]
impl MockDevice {
    fn connect(&self) {}

    #[zbus(property)]
    fn alias(&self) -> &str {
        "Keyboard"
    }

    // ObjectManager reads the entire tree without a header. Stall only direct queries.
    #[zbus(property)]
    async fn connected(&self, #[zbus(header)] request: Option<Header<'_>>) -> bool {
        if self.0 == STALLED && request.is_some() {
            pending().await
        } else {
            true
        }
    }

    #[zbus(property)]
    fn services_resolved(&self) -> bool {
        self.0 != UNRESOLVED
    }
}

struct Service(&'static str);

#[zbus::interface(name = "org.bluez.GattService1")]
impl Service {
    #[zbus(property, name = "UUID")]
    async fn uuid(&self, #[zbus(header)] request: Option<Header<'_>>) -> String {
        match self.0 {
            SLOW_UUID if request.is_some() => pending().await,
            WRONG_SERVICE => Uuid::nil().to_string(),
            _ => BATTERY_SERVICE_UUID.to_string(),
        }
    }
}

struct Level(Uuid);

#[zbus::interface(name = "org.bluez.GattCharacteristic1")]
impl Level {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> String {
        self.0.to_string()
    }

    fn read_value(&self, _options: HashMap<String, zbus::OwnedVariant>) -> Vec<u8> {
        vec![84]
    }
}

struct StalledDescription;

#[zbus::interface(name = "org.bluez.GattDescriptor1")]
impl StalledDescription {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> String {
        CHARACTERISTIC_USER_DESCRIPTION.to_string()
    }

    async fn read_value(&self, _options: HashMap<String, zbus::OwnedVariant>) -> Vec<u8> {
        pending().await
    }
}

#[tokio::test]
async fn reconnect_does_not_revive_a_read_from_the_old_link() {
    use bluest::ConnectionEvent::{Connected, Disconnected};
    use futures_util::stream;

    let events = stream::iter([Connected, Disconnected, Connected]);
    assert_eq!(bluez::on_link(events, async { 10 }).await, None);
    let events = stream::iter([Connected]).chain(stream::pending());
    assert_eq!(bluez::on_link(events, async { 10 }).await, Some(10));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bluez_discovery() {
    const CHILD: &str = "ZMK_GATT_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new("dbus-run-session")
            .args([
                "--",
                "sh",
                "-c",
                r#"DBUS_SYSTEM_BUS_ADDRESS="$DBUS_SESSION_BUS_ADDRESS" exec "$@""#,
                "sh",
            ])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "ble::bluez_test::bluez_discovery", "--nocapture"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let mut bus = zbus::connection::Builder::session()
        .name("org.bluez")
        .serve_at("/", ObjectManager)
        .serve_at(ADAPTER, MockAdapter);
    for id in [
        HEALTHY,
        STALLED,
        UNRESOLVED,
        SLOW_UUID,
        SPLIT,
        WRONG_SERVICE,
        WRONG_LEVEL,
    ] {
        let device = format!("{ADAPTER}/dev_{}", id.replace(':', "_"));
        let service = format!("{device}/service0001");
        let level = if id == WRONG_LEVEL {
            Uuid::nil()
        } else {
            BATTERY_LEVEL_UUID
        };
        bus = bus
            .serve_at(device, MockDevice(id))
            .serve_at(service.clone(), Service(id))
            .serve_at(format!("{service}/char0001"), Level(level));
        if id == SPLIT {
            bus = bus
                .serve_at(format!("{service}/char0001/desc0001"), StalledDescription)
                .serve_at(format!("{service}/char0002"), Level(level));
        }
    }
    let _bluez = bus.build().await.unwrap();
    let adapter = get_adapter().await.unwrap();
    let discover = async |id: &str| {
        let device = get_target_device(&adapter, id).await.unwrap();
        get_battery_characteristic_contexts(&device).await.unwrap()
    };
    let (listed, battery, unresolved, slow, split) = tokio::join!(
        timeout(Duration::from_secs(15), list_battery_devices()),
        timeout(Duration::from_secs(5), get_battery_info(HEALTHY.into())),
        discover(UNRESOLVED),
        discover(SLOW_UUID),
        discover(SPLIT),
    );
    let mut ids: Vec<_> = listed.unwrap().unwrap().into_iter().map(|d| d.id).collect();
    ids.sort_unstable();
    assert_eq!(ids, [HEALTHY, SPLIT, WRONG_LEVEL]);
    assert_eq!(battery.unwrap().unwrap()[0].battery_level, Some(84));
    assert!(unresolved.is_empty() && slow.is_empty());
    let infos = read_battery_infos_strict(&split).await.unwrap();
    assert_eq!(infos.len(), 2);
    assert!(infos.iter().all(|i| i.battery_level == Some(84)));
    assert_eq!(infos.iter().filter(|i| i.identified()).count(), 1);

    // Both wrong UUIDs have readable values, so either missing filter fails the test.
    for id in [WRONG_SERVICE, WRONG_LEVEL] {
        assert_eq!(
            get_battery_info(id.into()).await.unwrap_err(),
            "Battery level characteristic not found"
        );
    }
}
