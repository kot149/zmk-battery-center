(function () {
  const seed =
    typeof window.__E2E_TAURI_SEED__ === "object" && window.__E2E_TAURI_SEED__
      ? window.__E2E_TAURI_SEED__
      : {};

  const MONITOR_STATE_KEY = "__e2e_monitor_state__";

  function clone(value) {
    return structuredClone(value);
  }

  function readSavedMonitorState() {
    if (seed.persist === false) return null;
    const raw = window.localStorage.getItem(MONITOR_STATE_KEY);
    if (!raw) return null;
    try {
      return JSON.parse(raw);
    } catch {
      return null;
    }
  }

  window.__TAURI_OS_PLUGIN_INTERNALS__ = {
    platform: seed.platform ?? "windows",
    eol: "\r\n",
    version: "10.0.22631",
    family: "windows",
    os_type: "windows",
    arch: "x86_64",
    exe_extension: "exe",
  };

  const saved = readSavedMonitorState();
  const defaultConfig = {
    theme: "dark",
    fetchInterval: "auto",
    autoStart: false,
    updateCheckEnabled: false,
    autoCollapseDisconnectedDevices: false,
    externalBatterySnapshot: false,
    pushNotification: false,
    pushNotificationWhen: {
      low_battery: true,
      high_battery: true,
      connected: true,
      disconnected: true,
    },
    lowBatteryThreshold: 20,
    ignoreZeroPercent: true,
    highBatteryThreshold: 80,
    manualWindowPositioning: false,
    pinWindow: false,
    windowPosition: { x: 0, y: 0 },
    chartRangeMs: 0,
    chartSmoothingWindowSize: 1_800_000,
    chartCustomRange: null,
    trayIconComponents: ["roleLabel", "batteryIcon", "batteryPercent"],
  };

  const state = {
    nextEventId: 1,
    dismissedVersions: saved?.dismissedVersions ?? [],
    invocations: [],
    revision: saved?.revision ?? 0,
    config: clone({ ...defaultConfig, ...(saved?.config ?? seed.config) }),
    registeredDevices: clone(saved?.devices ?? seed.registeredDevices ?? []),
    devices: clone(
      seed.availableDevices ?? [
        { id: "kbd-1", name: "MockBoard One" },
        { id: "kbd-2", name: "MockBoard Two" },
      ],
    ),
    batteryById: clone(
      seed.batteryById ?? {
        "kbd-1": [{ battery_level: 87, user_description: "Central" }],
        "kbd-2": [{ battery_level: 64, user_description: "Central" }],
      },
    ),
    historyByKey: clone(seed.historyByKey ?? {}),
    historyEpoch: "e2e-epoch",
    historySequence: 0,
  };

  function historyKey(deviceName, bleId) {
    return `${deviceName}::${bleId}`;
  }

  function writeSnapshotToStorage() {
    if (seed.persist === false) return;
    window.localStorage.setItem(
      MONITOR_STATE_KEY,
      JSON.stringify({
        revision: state.revision,
        config: state.config,
        devices: state.registeredDevices,
        dismissedVersions: state.dismissedVersions,
      }),
    );
  }

  window.__E2E_TAURI_MOCK_BUILD__ = { state, clone, historyKey, writeSnapshotToStorage };
})();
