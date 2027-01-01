import type { BatteryInfo } from "./ble";
import { batteryPartId } from "./battery-labels";

export type RegisteredDevice = {
  id: string;
  /** Advertised BLE name; kept for history storage keys and device identity. */
  name: string;
  /** Optional user-defined label; falls back to {@link name} for display and notifications. */
  displayName?: string;
  batteryInfos: BatteryInfo[];
  isDisconnected: boolean;
  isCollapsed: boolean;
  /** Custom display names per part; keys match battery history user_description (null → "Central"). */
  batteryPartLabels?: Record<string, string>;
  hiddenBatteryParts?: string[];
};

export function getVisibleBatteryInfos({ batteryInfos, hiddenBatteryParts }: RegisteredDevice) {
  if (!hiddenBatteryParts?.length) return batteryInfos;
  return batteryInfos.filter((info) => !hiddenBatteryParts.includes(batteryPartId(info)));
}

export function getRegisteredDeviceDisplayName(device: {
  name: string;
  displayName?: string | null;
}): string {
  const custom = device.displayName?.trim();
  return custom && custom !== "" ? custom : device.name;
}
