import { invoke } from "@tauri-apps/api/core";

export type BatteryHistoryRecord = {
  timestamp: string;
  user_description: string;
  battery_level: number;
};

export type BatteryHistorySnapshot = {
  records: BatteryHistoryRecord[];
  epoch: string;
  throughSequence: string;
};

export type BatteryHistoryEvent = {
  deviceId: string;
  epoch?: string;
  records?: (BatteryHistoryRecord & { sequence?: string })[];
};

export async function readBatteryHistorySnapshot(
  deviceName: string,
  bleId: string,
  since?: string,
): Promise<BatteryHistorySnapshot> {
  return invoke<BatteryHistorySnapshot>("read_battery_history_snapshot", {
    deviceName,
    bleId,
    since: since ?? null,
  });
}
