import { Theme } from "@/providers/theme-provider";
import { platform, version } from "@tauri-apps/plugin-os";

export enum NotificationType {
  LowBattery = "low_battery",
  HighBattery = "high_battery",
  Disconnected = "disconnected",
  Connected = "connected",
}

export const MIN_BATTERY_THRESHOLD = 1;
export const MAX_BATTERY_THRESHOLD = 99;

export enum TrayIconComponent {
  AppIcon = "appIcon",
  RoleLabel = "roleLabel",
  BatteryIcon = "batteryIcon",
  BatteryPercent = "batteryPercent",
}

export const FETCH_INTERVAL_AUTO = "auto" as const;
export type FetchInterval = number | typeof FETCH_INTERVAL_AUTO;

export type Config = {
  logLevel: import("./log").LogLevel;
  theme: Theme;
  fetchInterval: FetchInterval;
  autoStart: boolean;
  updateCheckEnabled: boolean;
  autoCollapseDisconnectedDevices: boolean;
  externalBatterySnapshot: boolean;
  pushNotification: boolean;
  pushNotificationWhen: Record<NotificationType, boolean>;
  lowBatteryThreshold: number;
  ignoreZeroPercent: boolean;
  highBatteryThreshold: number;
  manualWindowPositioning: boolean;
  pinWindow: boolean;
  windowPosition: {
    x: number;
    y: number;
  };
  chartRangeMs: number;
  chartSmoothingWindowSize: number;
  chartCustomRange: { start: string; end: string } | null;
  trayIconComponents: TrayIconComponent[];
};

export function isWindows11OrLater(osVersion: string): boolean {
  // Windows 11 still reports version 10.0, starting at build 22000.
  const [major, , build] = osVersion.split(".").map(Number);
  return major >= 11 || (major === 10 && build >= 22000);
}

export const defaultConfig: Config = {
  logLevel: import.meta.env.DEV ? "debug" : "warn",
  theme: "dark" as Theme,
  fetchInterval: FETCH_INTERVAL_AUTO,
  autoStart: false,
  updateCheckEnabled: false,
  autoCollapseDisconnectedDevices: false,
  externalBatterySnapshot: false,
  pushNotification: false,
  pushNotificationWhen: {
    [NotificationType.LowBattery]: true,
    [NotificationType.HighBattery]: true,
    [NotificationType.Connected]: true,
    [NotificationType.Disconnected]: true,
  },
  lowBatteryThreshold: 20,
  ignoreZeroPercent: true,
  highBatteryThreshold: 80,
  manualWindowPositioning: false,
  pinWindow: false,
  windowPosition: {
    x: 0,
    y: 0,
  },
  chartRangeMs: 0, // default: "All"
  chartSmoothingWindowSize: 30 * 60 * 1000, // 30 minutes in ms
  chartCustomRange: null,
  trayIconComponents:
    platform() === "windows" && !isWindows11OrLater(version())
      ? [TrayIconComponent.AppIcon]
      : [
          TrayIconComponent.RoleLabel,
          TrayIconComponent.BatteryIcon,
          TrayIconComponent.BatteryPercent,
        ],
};

interface ClampBatteryThresholdBounds {
  min?: number;
  max?: number;
}

export function clampBatteryThreshold(
  value: number,
  fallback: number,
  bounds: ClampBatteryThresholdBounds = {},
): number {
  if (!Number.isFinite(value)) return fallback;
  const min = bounds.min ?? MIN_BATTERY_THRESHOLD;
  const max = bounds.max ?? MAX_BATTERY_THRESHOLD;
  const rounded = Math.round(value);
  if (rounded < min) return min;
  if (rounded > max) return max;
  return rounded;
}
