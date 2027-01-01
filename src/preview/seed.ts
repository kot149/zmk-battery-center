import type { MockRegisteredDevice, MockSeed } from "../../e2e/types";
import batteryHistory from "./battery-history.json";

const params = new URLSearchParams(location.search);
const scenario = params.get("scenario");

// Each recorded pair is [milliseconds before the last reading, battery percentage].
const readings = Object.entries(
  scenario === "multiple"
    ? { Left: batteryHistory.Central, Right: batteryHistory["Peripheral 0"] }
    : batteryHistory,
);
const now = Date.now();
const history = readings.flatMap(([user_description, samples]) =>
  samples.map(([ageMs, battery_level]) => ({
    timestamp: new Date(now - ageMs).toISOString(),
    user_description,
    battery_level,
  })),
);
const withDongle = scenario === "multiple";
const split: MockRegisteredDevice = {
  id: withDongle ? "split-dongle" : "corne",
  name: withDongle ? "Split with Dongle" : "Corne",
  isDisconnected: false,
  batteryInfos: readings.map(([user_description, samples]) => ({
    user_description,
    battery_level: samples[samples.length - 1][1],
  })),
};
if (withDongle) {
  split.batteryInfos.unshift({ user_description: null, battery_level: 0 });
  split.hiddenBatteryParts = ["Central"];
}
const compact = {
  id: "planck",
  name: scenario === "multiple" ? "Disconnected" : "Planck",
  isDisconnected: true,
  batteryInfos: [{ user_description: "Central", battery_level: 48 }],
};
const devices: MockRegisteredDevice[] = [split, compact];
if (scenario === "multiple") {
  devices.push({
    id: "sofle",
    name: "Collapsed",
    isDisconnected: false,
    isCollapsed: true,
    batteryInfos: [
      { user_description: "Central", battery_level: 75 },
      { user_description: "Peripheral 1", battery_level: 53 },
    ],
  });
  devices.push({
    id: "dongle",
    name: "Many Peripherals",
    isDisconnected: false,
    batteryInfos: Array.from({ length: 11 }, (_, index) => ({
      user_description: index === 0 ? "Central" : `Peripheral ${index}`,
      battery_level: 100 - index * 10,
    })),
  });
}

window.__E2E_TAURI_SEED__ = {
  persist: false,
  config: {
    theme: params.get("theme") === "light" ? "light" : "dark",
    updateCheckEnabled: scenario === "update",
  },
  registeredDevices: scenario === "empty" ? [] : scenario === "multiple" ? devices : [split],
  availableDevices: [
    ...devices.map(({ id, name }) => ({ id, name })),
    { id: "lily58", name: "Lily58" },
  ],
  batteryById: {
    ...Object.fromEntries(devices.map(({ id, batteryInfos }) => [id, batteryInfos])),
    lily58: [{ user_description: "Central", battery_level: 96 }],
  },
  historyByKey: { [`${split.name}::${split.id}`]: history },
} satisfies MockSeed;

// Enter the screen once through the app's own controls, then allow normal navigation.
if (scenario === "settings" || scenario === "chart") {
  const label = scenario === "settings" ? "Settings" : "Show battery history chart";
  const observer = new MutationObserver(() => {
    const button = document.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
    if (!button) return;
    observer.disconnect();
    button.click();
  });
  observer.observe(document.getElementById("root")!, { childList: true, subtree: true });
}
