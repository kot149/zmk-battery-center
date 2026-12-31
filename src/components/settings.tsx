import React from "react";
import Button from "./button";
import {
  FETCH_INTERVAL_AUTO,
  NotificationType,
  TrayIconComponent,
  MIN_BATTERY_THRESHOLD,
  MAX_BATTERY_THRESHOLD,
  clampBatteryThreshold,
  defaultConfig,
  isWindows11OrLater,
} from "../utils/config";
import { useTheme, type Theme } from "@/providers/theme-provider";
import {
  Select,
  SelectTrigger,
  SelectContent,
  SelectItem,
  SelectValue,
} from "@/components/shadcn/select";
import { Switch } from "@/components/shadcn/switch";
import {
  ArrowTopRightOnSquareIcon,
  FolderOpenIcon,
  XMarkIcon,
  MoonIcon,
  SunIcon,
} from "@heroicons/react/24/outline";
import { useConfigContext } from "@/providers/config-provider";
import TopRightButtons from "./top-right-buttons";
import { platform, version } from "@tauri-apps/plugin-os";

import { cn } from "@/utils/cn";
import { getLogLevelState, openSnapshotFolder, setLogLevel } from "@/utils/diagnostics";
import type { LogLevel } from "@/utils/log";

function LoggingSettings() {
  const [level, setLevel] = React.useState<LogLevel | null>(null);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  React.useEffect(() => {
    let cancelled = false;
    void getLogLevelState()
      .then((state) => {
        if (!cancelled) setLevel(state.level);
      })
      .catch(() => {
        if (!cancelled) setError("Failed to load log level.");
      });
    return () => {
      cancelled = true;
    };
  }, []);
  const run = async (operation: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await operation();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };
  return (
    <SettingsGroup>
      <div className="flex items-center justify-between gap-3">
        <span>Log level</span>
        <Select
          value={level ?? ""}
          disabled={busy || level === null}
          onValueChange={(value) =>
            void run(async () => {
              const state = await setLogLevel(value as LogLevel);
              setLevel(state.level);
            })
          }
        >
          <SelectTrigger aria-label="Log level" className="w-28">
            <SelectValue placeholder="Loading" />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="warn">Warn</SelectItem>
            <SelectItem value="info">Info</SelectItem>
            <SelectItem value="debug">Debug</SelectItem>
          </SelectContent>
        </Select>
      </div>
      {error && (
        <p role="alert" className="mt-2 text-sm text-destructive">
          {error}
        </p>
      )}
    </SettingsGroup>
  );
}

type SettingsGroupProps = {
  children: React.ReactNode;
  className?: string;
};

export const SettingsGroup: React.FC<SettingsGroupProps> = ({ children, className }) => (
  <div className={cn("rounded-lg border border-card bg-card/90 p-3", className)}>{children}</div>
);

interface SettingsScreenProps {
  onExit: () => void | Promise<void>;
}

const Dot = () => (
  <span aria-hidden="true" className="mr-1 font-bold">
    •
  </span>
);

interface BatteryThresholdInputProps {
  value: number;
  disabled: boolean;
  disabledTitle?: string;
  fallback: number;
  min?: number;
  max?: number;
  onCommit: (value: number) => void;
  ariaLabel: string;
}

function BatteryThresholdInput({
  value,
  disabled,
  disabledTitle,
  fallback,
  min = MIN_BATTERY_THRESHOLD,
  max = MAX_BATTERY_THRESHOLD,
  onCommit,
  ariaLabel,
}: BatteryThresholdInputProps) {
  const [draft, setDraft] = React.useState<string>(String(value));
  const [prevValue, setPrevValue] = React.useState(value);
  if (prevValue !== value) {
    setPrevValue(value);
    setDraft(String(value));
  }

  const commit = () => {
    if (draft.trim() === "") {
      setDraft(String(value));
      return;
    }
    const parsed = Number(draft);
    const next = clampBatteryThreshold(parsed, fallback, { min, max });
    setDraft(String(next));
    if (next !== value) {
      onCommit(next);
    }
  };

  return (
    <input
      type="number"
      min={min}
      max={max}
      step={1}
      value={draft}
      disabled={disabled}
      aria-label={ariaLabel}
      title={disabled ? disabledTitle : undefined}
      onChange={(e) => setDraft(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          e.currentTarget.blur();
        }
      }}
      className={cn(
        "mx-1 h-7 w-12 rounded border border-input bg-background px-1 text-center text-sm",
        "focus:outline-none focus:ring-1 focus:ring-ring",
        "disabled:cursor-not-allowed disabled:opacity-50",
      )}
    />
  );
}

const fetchIntervalOptions = [
  { label: "Auto", value: FETCH_INTERVAL_AUTO },
  { label: "10 sec", value: 10_000 },
  { label: "30 sec", value: 30_000 },
  { label: "1 min", value: 60_000 },
  { label: "3 min", value: 180_000 },
  { label: "5 min", value: 300_000 },
  { label: "10 min", value: 600_000 },
  { label: "20 min", value: 1_200_000 },
  { label: "30 min", value: 1_800_000 },
];

const trayIconComponentOptions = [
  { label: "App icon", value: TrayIconComponent.AppIcon },
  { label: "Role label", value: TrayIconComponent.RoleLabel },
  { label: "Battery icon", value: TrayIconComponent.BatteryIcon },
  { label: "Battery percentage", value: TrayIconComponent.BatteryPercent },
];

const Settings: React.FC<SettingsScreenProps> = ({ onExit }) => {
  const { setTheme, theme } = useTheme();
  const { config, setConfig } = useConfigContext();
  const [folderError, setFolderError] = React.useState(false);
  const os = platform();
  const isMac = os === "macos";
  const isWindows11 = os === "windows" && isWindows11OrLater(version());

  const handleTrayIconComponentChange = (component: TrayIconComponent, checked: boolean) => {
    setConfig((c) => {
      const current = c.trayIconComponents;
      const next = checked ? [...current, component] : current.filter((item) => item !== component);
      return {
        ...c,
        trayIconComponents: next.length > 0 ? next : current,
      };
    });
  };

  return (
    <div className="fixed inset-0 z-50 flex h-full w-full min-h-0 flex-col p-2">
      <div className="shrink-0 flex justify-end">
        <TopRightButtons
          buttons={[
            {
              icon: <XMarkIcon className="size-5 text-foreground" />,
              onClick: onExit,
              ariaLabel: "Close",
            },
          ]}
        />
      </div>

      {/* Scroll area */}
      <div className="app-scrollbar min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-y-contain">
        <div className="ml-4 mr-2 mb-4 flex min-w-0 max-w-md flex-col gap-3 pt-1">
          {/* Auto start at login */}
          <SettingsGroup>
            <div className="flex items-center justify-between gap-3">
              <span className="shrink-0">Auto start at login</span>
              <Switch
                checked={config.autoStart}
                onCheckedChange={(checked) => setConfig((c) => ({ ...c, autoStart: checked }))}
              />
            </div>
          </SettingsGroup>

          {/* Theme */}
          <SettingsGroup>
            <div className="flex justify-between items-center">
              <span>Theme</span>
              <div className="flex-1 flex justify-end gap-2">
                {[
                  {
                    key: "light",
                    icon: (
                      <div className="flex flex-col items-center justify-center">
                        <SunIcon className="w-6 h-6" />
                        <span className="text-xs">Light</span>
                      </div>
                    ),
                    label: "Light",
                  },
                  {
                    key: "dark",
                    icon: (
                      <div className="flex flex-col items-center justify-center">
                        <MoonIcon className="w-6 h-6" />
                        <span className="text-xs">Dark</span>
                      </div>
                    ),
                    label: "Dark",
                  },
                  {
                    key: "system",
                    icon: (
                      <div className="flex flex-col items-center justify-center">
                        <span className="relative w-6 h-6 flex items-center justify-center">
                          <SunIcon className="absolute w-4 h-4 left-[-7%] top-[-7%]" />
                          <MoonIcon className="absolute w-4 h-4 right-[-7%] bottom-[-7%]" />
                          <svg
                            className="absolute left-0 top-0 w-6 h-6 pointer-events-none"
                            width="24"
                            height="24"
                          >
                            <line
                              x1="0"
                              y1="20"
                              x2="20"
                              y2="0"
                              stroke="currentColor"
                              strokeWidth="0.5"
                              strokeLinecap="round"
                            />
                          </svg>
                        </span>
                        <span className="text-xs">System</span>
                      </div>
                    ),
                    label: "System",
                  },
                ].map((opt) => (
                  <Button
                    key={opt.key}
                    onClick={() => {
                      setTheme(opt.key as Theme);
                      setConfig((c) => ({ ...c, theme: opt.key as Theme }));
                    }}
                    className={`relative w-12 h-12 flex items-center justify-center rounded-lg transition-colors
										${theme === opt.key ? "bg-muted-foreground/30" : "bg-transparent hover:bg-secondary"}
									`}
                    aria-label={opt.label}
                  >
                    {opt.icon}
                  </Button>
                ))}
              </div>
            </div>
          </SettingsGroup>

          {/* Battery refresh interval */}
          <SettingsGroup>
            <div className="flex min-w-0 items-center justify-between gap-3">
              <span className="shrink-0">Battery refresh interval</span>
              <div className="flex min-w-0 max-w-full flex-1 basis-0 justify-end">
                <Select
                  value={config.fetchInterval.toString()}
                  onValueChange={(value) =>
                    setConfig((c) => ({
                      ...c,
                      fetchInterval:
                        value === FETCH_INTERVAL_AUTO ? FETCH_INTERVAL_AUTO : Number(value),
                    }))
                  }
                >
                  <SelectTrigger
                    size="sm"
                    className={cn(
                      "data-[size=sm]:h-auto h-auto min-h-8 w-fit min-w-0 max-w-full whitespace-normal",
                      "*:data-[slot=select-value]:block! *:data-[slot=select-value]:line-clamp-2! *:data-[slot=select-value]:whitespace-normal! *:data-[slot=select-value]:text-left",
                    )}
                  >
                    <SelectValue placeholder="Select" />
                  </SelectTrigger>
                  <SelectContent>
                    {fetchIntervalOptions.map((opt) => (
                      <SelectItem key={opt.value.toString()} value={opt.value.toString()}>
                        {opt.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </div>
          </SettingsGroup>

          {/* Auto collapse disconnected devices */}
          <SettingsGroup>
            <div className="flex items-center justify-between gap-3">
              <span className="shrink-0">Auto collapse disconnected devices</span>
              <Switch
                checked={config.autoCollapseDisconnectedDevices}
                onCheckedChange={(checked) =>
                  setConfig((c) => ({ ...c, autoCollapseDisconnectedDevices: checked }))
                }
              />
            </div>
          </SettingsGroup>

          {/* Tray icon components */}
          {(isMac || isWindows11) && (
            <SettingsGroup className="flex w-full flex-col gap-2">
              <span>{isWindows11 ? "Taskbar components" : "Tray icon components"}</span>
              <ul className="w-full space-y-0.5 pl-2">
                {trayIconComponentOptions.map((option) => {
                  const checked = config.trayIconComponents.includes(option.value);
                  const isLastChecked = checked && config.trayIconComponents.length === 1;
                  return (
                    <li
                      key={option.value}
                      className="flex min-h-[24px] items-center justify-between gap-3"
                    >
                      <label htmlFor={`tray-${option.value}`}>
                        <Dot /> {option.label}
                      </label>
                      <Switch
                        id={`tray-${option.value}`}
                        checked={checked}
                        onCheckedChange={(nextChecked) =>
                          handleTrayIconComponentChange(option.value, nextChecked)
                        }
                        disabled={isLastChecked}
                      />
                    </li>
                  );
                })}
              </ul>
            </SettingsGroup>
          )}

          {/* Push notifications */}
          <SettingsGroup className="flex w-full flex-col gap-2">
            <div className="flex items-center justify-between gap-3">
              <span className="shrink-0">Push notifications</span>
              <Switch
                checked={config.pushNotification}
                onCheckedChange={(checked) =>
                  setConfig((c) => ({ ...c, pushNotification: checked }))
                }
              />
            </div>
            <ul
              className={`w-full space-y-0.5 pl-2 ${!config.pushNotification ? " text-muted-foreground" : "text-card-foreground"}`}
            >
              <li className="flex items-center justify-between gap-3">
                <div className="flex items-center gap-1">
                  <Dot /> when battery level ≤
                  <BatteryThresholdInput
                    value={config.lowBatteryThreshold}
                    disabled={
                      !config.pushNotification ||
                      !config.pushNotificationWhen[NotificationType.LowBattery]
                    }
                    disabledTitle={
                      !config.pushNotification
                        ? "Enable push notifications to edit"
                        : "Enable the toggle on the right to edit"
                    }
                    fallback={defaultConfig.lowBatteryThreshold}
                    max={config.highBatteryThreshold - 1}
                    onCommit={(value) => setConfig((c) => ({ ...c, lowBatteryThreshold: value }))}
                    ariaLabel="Low battery threshold"
                  />
                  %
                </div>
                <Switch
                  checked={config.pushNotificationWhen[NotificationType.LowBattery]}
                  onCheckedChange={(checked) =>
                    setConfig((c) => ({
                      ...c,
                      pushNotificationWhen: {
                        ...c.pushNotificationWhen,
                        [NotificationType.LowBattery]: checked,
                      },
                    }))
                  }
                  disabled={!config.pushNotification}
                />
              </li>
              <li className="ml-4 flex items-center justify-between gap-3">
                <div>
                  <Dot /> Ignore 0%
                </div>
                <Switch
                  checked={config.ignoreZeroPercent}
                  onCheckedChange={(checked) =>
                    setConfig((c) => ({ ...c, ignoreZeroPercent: checked }))
                  }
                  disabled={
                    !config.pushNotification ||
                    !config.pushNotificationWhen[NotificationType.LowBattery]
                  }
                />
              </li>
              <li className="flex items-center justify-between gap-3">
                <div className="flex items-center gap-1">
                  <Dot /> when battery level ≥
                  <BatteryThresholdInput
                    value={config.highBatteryThreshold}
                    disabled={
                      !config.pushNotification ||
                      !config.pushNotificationWhen[NotificationType.HighBattery]
                    }
                    disabledTitle={
                      !config.pushNotification
                        ? "Enable push notifications to edit"
                        : "Enable the toggle on the right to edit"
                    }
                    fallback={defaultConfig.highBatteryThreshold}
                    min={config.lowBatteryThreshold + 1}
                    onCommit={(value) => setConfig((c) => ({ ...c, highBatteryThreshold: value }))}
                    ariaLabel="High battery threshold"
                  />
                  %
                </div>
                <Switch
                  checked={config.pushNotificationWhen[NotificationType.HighBattery]}
                  onCheckedChange={(checked) =>
                    setConfig((c) => ({
                      ...c,
                      pushNotificationWhen: {
                        ...c.pushNotificationWhen,
                        [NotificationType.HighBattery]: checked,
                      },
                    }))
                  }
                  disabled={!config.pushNotification}
                />
              </li>
              <li className="flex items-center justify-between gap-3">
                <div>
                  <Dot /> when device connected
                </div>
                <Switch
                  checked={config.pushNotificationWhen[NotificationType.Connected]}
                  onCheckedChange={(checked) =>
                    setConfig((c) => ({
                      ...c,
                      pushNotificationWhen: {
                        ...c.pushNotificationWhen,
                        [NotificationType.Connected]: checked,
                      },
                    }))
                  }
                  disabled={!config.pushNotification}
                />
              </li>
              <li className="flex items-center justify-between gap-3">
                <div>
                  <Dot /> when device disconnected
                </div>
                <Switch
                  checked={config.pushNotificationWhen[NotificationType.Disconnected]}
                  onCheckedChange={(checked) =>
                    setConfig((c) => ({
                      ...c,
                      pushNotificationWhen: {
                        ...c.pushNotificationWhen,
                        [NotificationType.Disconnected]: checked,
                      },
                    }))
                  }
                  disabled={!config.pushNotification}
                />
              </li>
            </ul>
          </SettingsGroup>

          <SettingsGroup>
            <div className="flex items-center justify-between gap-3">
              <span>Check for zmk-battery-center update</span>
              <Switch
                aria-label="Check for zmk-battery-center update"
                checked={config.updateCheckEnabled}
                onCheckedChange={(checked) =>
                  setConfig((current) => ({ ...current, updateCheckEnabled: checked }))
                }
              />
            </div>
          </SettingsGroup>

          {/* External battery snapshot */}
          <SettingsGroup>
            <div className="flex items-center justify-between gap-3">
              <label htmlFor="external-battery-snapshot">External battery snapshot</label>
              <Switch
                id="external-battery-snapshot"
                aria-describedby="external-battery-snapshot-description"
                checked={config.externalBatterySnapshot}
                onCheckedChange={(checked) => {
                  setFolderError(false);
                  setConfig((c) => ({ ...c, externalBatterySnapshot: checked }));
                }}
              />
            </div>
            <p className="mt-1 text-sm">
              <span id="external-battery-snapshot-description" className="text-muted-foreground">
                Saves the latest battery levels to a local JSON file for other apps to read.
              </span>{" "}
              <span className="inline-flex items-center gap-2 whitespace-nowrap">
                <a
                  href="https://github.com/kot149/zmk-battery-center/blob/HEAD/docs/external_integration.md"
                  target="_blank"
                  rel="noopener noreferrer"
                  title="Open documentation on GitHub"
                  className="inline-flex items-center gap-1 underline underline-offset-2 hover:text-primary"
                >
                  Docs
                  <ArrowTopRightOnSquareIcon className="size-4" />
                </a>
                <button
                  type="button"
                  aria-label="Show in folder"
                  title={
                    config.externalBatterySnapshot
                      ? "Show in folder"
                      : "Enable snapshots to show the file in its folder"
                  }
                  className="inline-flex items-center gap-1 underline underline-offset-2 enabled:cursor-pointer enabled:hover:text-primary disabled:opacity-50"
                  disabled={!config.externalBatterySnapshot}
                  onClick={() => {
                    setFolderError(false);
                    void openSnapshotFolder().catch(() => setFolderError(true));
                  }}
                >
                  Folder
                  <FolderOpenIcon className="size-4" />
                </button>
              </span>
            </p>
            {folderError && (
              <p role="alert" className="mt-2 text-sm text-destructive">
                Could not open the snapshot folder.
              </p>
            )}
          </SettingsGroup>
          <LoggingSettings />
        </div>
      </div>
    </div>
  );
};

export default Settings;
