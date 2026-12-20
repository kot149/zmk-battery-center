import { load, type Store, getStorePath } from "@/utils/storage";
import { Theme } from "@/providers/theme-provider";
import {
  enable as enableAutostart,
  isEnabled as isAutostartEnabled,
  disable as disableAutostart,
} from "@tauri-apps/plugin-autostart";
import { platform, version } from "@tauri-apps/plugin-os";
import { requestNotificationPermission } from "./notification";
import { logger } from "./log";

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

let configStoreInstance: Store | null = null;

async function getConfigStore() {
  if (!configStoreInstance) {
    const storePath = await getStorePath("config.json");
    configStoreInstance = await load(storePath, { autoSave: true, defaults: {} });
  }
  return configStoreInstance;
}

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

export async function loadSavedConfig(): Promise<Config> {
  const config = await getConfigStore().then((store: Store) =>
    store.get<Partial<Config>>("config"),
  );
  logger.info(() => ["Loaded config", config]);
  const merged: Config = {
    ...defaultConfig,
    ...config,
    pushNotificationWhen: {
      ...defaultConfig.pushNotificationWhen,
      ...config?.pushNotificationWhen,
    },
    windowPosition: {
      ...defaultConfig.windowPosition,
      ...config?.windowPosition,
    },
  };
  const candidateLow = clampBatteryThreshold(
    merged.lowBatteryThreshold,
    defaultConfig.lowBatteryThreshold,
    { max: MAX_BATTERY_THRESHOLD - 1 },
  );
  const candidateHigh = clampBatteryThreshold(
    merged.highBatteryThreshold,
    defaultConfig.highBatteryThreshold,
  );
  const hasValidOrdering = candidateLow < candidateHigh;
  const lowBatteryThreshold = hasValidOrdering ? candidateLow : defaultConfig.lowBatteryThreshold;
  const highBatteryThreshold = hasValidOrdering
    ? candidateHigh
    : defaultConfig.highBatteryThreshold;
  return { ...merged, lowBatteryThreshold, highBatteryThreshold };
}

export async function setConfig(config: Config) {
  const [, isEnabled] = await Promise.all([
    getConfigStore().then((store: Store) => store.set("config", config)),
    isAutostartEnabled(),
  ]);

  // Set/Unset autostart
  if (config.autoStart && !isEnabled) {
    await enableAutostart();
  } else if (!config.autoStart && isEnabled) {
    await disableAutostart();
  }

  // Set/Unset notification permission
  if (config.pushNotification) {
    const isGranted = await requestNotificationPermission();
    if (isGranted) {
      logger.info("Notification permission granted");
    } else {
      logger.warn("Notification permission not granted");
    }
  }

  logger.info(() => ["Set config", config]);
}
