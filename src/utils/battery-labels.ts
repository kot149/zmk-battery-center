import type { BatteryInfo } from "./ble";

export function batteryPartId(info: BatteryInfo): string {
  return info.part_id ?? batteryPartLabelStorageKey(info.user_description);
}

export function descriptionFromPartId(id: string): string | null {
  return id.replace(/^~\d+:/, "") || null;
}

export function batteryPartLabelStorageKey(userDescription: string | null | undefined): string {
  return userDescription ?? "Central";
}

export function defaultBatteryPartDisplayName(userDescription: string | null | undefined): string {
  return userDescription ?? "Central";
}

export function getBatteryPartDisplayName(
  batteryPartLabels: Record<string, string> | undefined | null,
  userDescription: string | null | undefined,
): string {
  const key = batteryPartLabelStorageKey(userDescription);
  const custom = batteryPartLabels?.[key];
  const label = typeof custom === "string" ? custom.trim() : "";
  return label || defaultBatteryPartDisplayName(userDescription);
}
