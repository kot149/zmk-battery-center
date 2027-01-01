import React, {
  lazy,
  Suspense,
  useState,
  useRef,
  useEffect,
  useLayoutEffect,
  type RefObject,
  type MutableRefObject,
} from "react";
import BatteryIcon from "@/components/battery-icon";
import type { RegisteredDevice } from "@/utils/app-helpers";
import { Button } from "@/components/button";
import {
  ArrowUturnLeftIcon,
  ChevronDownIcon,
  EllipsisHorizontalIcon,
  EyeIcon,
  EyeSlashIcon,
  PencilSquareIcon,
  WifiIcon,
} from "@heroicons/react/24/outline";
import type { BatteryInfo } from "@/utils/ble";
import {
  batteryPartId,
  batteryPartLabelStorageKey,
  defaultBatteryPartDisplayName,
  descriptionFromPartId,
  getBatteryPartDisplayName,
} from "@/utils/battery-labels";
import { getRegisteredDeviceDisplayName, getVisibleBatteryInfos } from "@/utils/app-helpers";
import { cn } from "@/utils/cn";

const LazyBatteryHistoryChart = lazy(() => import("@/components/battery-history-chart"));

const WifiOffIcon: React.FC<{ className?: string }> = ({ className }) => (
  <span
    className={cn("relative inline-flex self-center", className)}
    aria-label="Disconnected"
    title="Disconnected"
  >
    <WifiIcon className="size-5" />
    <svg
      className="absolute inset-0 h-full w-full pointer-events-none"
      viewBox="0 0 24 24"
      aria-hidden="true"
    >
      <line
        x1="3"
        y1="3"
        x2="21"
        y2="21"
        stroke="currentColor"
        strokeWidth="2.5"
        strokeLinecap="round"
      />
    </svg>
  </span>
);

const ChartCurveIcon: React.FC<React.SVGProps<SVGSVGElement>> = (props) => (
  <svg
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth={1.5}
    strokeLinecap="round"
    strokeLinejoin="round"
    {...props}
  >
    <path d="M4 4 V20 H20" />
    <path d="M7 16 Q11 6, 13 12 Q15 18, 19 8" />
  </svg>
);

interface DeviceListProps {
  registeredDevices: RegisteredDevice[];
  setRegisteredDevices: React.Dispatch<React.SetStateAction<RegisteredDevice[]>>;
  onRemoveDevice?: (device: RegisteredDevice) => void | Promise<void>;
  onSetDeviceDisplayName?: (id: string, displayName: string | null) => void | Promise<void>;
  onSetPartLabel?: (
    id: string,
    sourceDescription: string | null,
    label: string | null,
  ) => void | Promise<void>;
  onSetPartHidden?: (id: string, part: string, hidden: boolean) => void | Promise<void>;
  onSetDeviceCollapsed?: (id: string, collapsed: boolean) => void | Promise<void>;
  onReorderDevices?: (ids: string[]) => void | Promise<void>;
  onChartOpenChange?: (isOpen: boolean) => void;
  onLayoutChange?: () => void;
}

type DeviceTopBarProps = {
  deviceIdx: number;
  deviceCount: number;
  isMenuOpen: boolean;
  onChart: React.MouseEventHandler<HTMLButtonElement>;
  onOpenMenu: () => void;
  onMoveUp: () => void;
  onMoveDown: () => void;
  onRemove: () => void | Promise<void>;
};

const DeviceTopBar: React.FC<DeviceTopBarProps> = ({
  deviceIdx,
  deviceCount,
  isMenuOpen,
  onChart,
  onOpenMenu,
  onMoveUp,
  onMoveDown,
  onRemove,
}) => {
  const menuClass =
    deviceIdx !== deviceCount - 1 || deviceCount === 1
      ? "absolute right-0"
      : "fixed bottom-4 right-4";

  return (
    <div className="absolute right-0 top-1/2 z-10 flex h-8 w-16 -translate-y-1/2 items-center justify-end -space-x-1">
      <Button
        className="w-8 h-8 text-muted-foreground group-hover:opacity-100 focus-visible:opacity-100 opacity-0 bg-transparent hover:text-foreground p-0! transition-opacity"
        onClick={onChart}
        aria-label="Show battery history chart"
      >
        <ChartCurveIcon className="size-5 mx-auto" />
      </Button>
      <Button
        className="w-8 h-8 text-muted-foreground group-hover:opacity-100 opacity-0 bg-transparent hover:text-foreground p-0! transition-opacity"
        onClick={onOpenMenu}
        aria-label="Open menu"
      >
        <EllipsisHorizontalIcon className="size-6 mx-auto" />
      </Button>
      {isMenuOpen && (
        <div
          className={`${menuClass} w-36 bg-popover text-popover-foreground border border-border rounded-lg shadow-lg z-20`}
        >
          {deviceIdx !== 0 && (
            <Button
              className="w-full text-left text-sm! px-3! py-2! bg-popover text-popover-foreground hover:bg-muted"
              onClick={onMoveUp}
            >
              Move Up
            </Button>
          )}
          {deviceIdx !== deviceCount - 1 && (
            <Button
              className="w-full text-left text-sm! px-3! py-2! bg-popover text-popover-foreground hover:bg-muted"
              onClick={onMoveDown}
            >
              Move Down
            </Button>
          )}
          <Button
            className="w-full text-left text-sm! px-3! py-2! bg-popover text-destructive hover:bg-muted"
            onClick={onRemove}
          >
            Remove
          </Button>
        </div>
      )}
    </div>
  );
};

type PartLabelEditProps = {
  value: string;
  onChange: (v: string) => void;
  onCommitBlur: () => void;
  onEnter: () => void;
  onEscape: () => void;
  onReset: () => void;
  inputRef: RefObject<HTMLInputElement | null>;
  skipLabelCommitOnBlurRef: MutableRefObject<boolean>;
  resetAriaLabel?: string;
  resetTitle?: string;
  inputClassName?: string;
  inputAriaLabel?: string;
};

const PartLabelEdit: React.FC<PartLabelEditProps> = ({
  value,
  onChange,
  onCommitBlur,
  onEnter,
  onEscape,
  onReset,
  inputRef,
  skipLabelCommitOnBlurRef,
  resetAriaLabel = "Reset label and close",
  resetTitle = "Reset label and close",
  inputClassName,
  inputAriaLabel = "Edit label",
}) => (
  <div className="relative w-full min-w-0">
    <input
      ref={inputRef}
      type="text"
      aria-label={inputAriaLabel}
      className={cn(
        "box-border w-full min-w-0 rounded border border-border bg-background py-0.5 pl-0.5 pr-7 text-sm text-card-foreground",
        inputClassName,
      )}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      onBlur={onCommitBlur}
      onKeyDown={(e) => {
        if (e.key === "Enter") onEnter();
        else if (e.key === "Escape") onEscape();
      }}
    />
    <button
      type="button"
      className="absolute right-0.5 top-1/2 z-10 flex h-5 w-5 -translate-y-1/2 items-center justify-center rounded text-muted-foreground transition-colors hover:text-foreground"
      aria-label={resetAriaLabel}
      title={resetTitle}
      onPointerDown={(e) => {
        e.preventDefault();
        skipLabelCommitOnBlurRef.current = true;
      }}
      onClick={onReset}
    >
      <ArrowUturnLeftIcon className="size-3.5" strokeWidth={1.5} />
    </button>
  </div>
);

type PartLabelViewProps = {
  displayName: string;
  defaultNameTitle: string;
  onStartEdit: () => void;
  editAriaLabel?: string;
};

const PartLabelView: React.FC<PartLabelViewProps> = ({
  displayName,
  defaultNameTitle,
  onStartEdit,
  editAriaLabel = "Edit battery part label",
}) => (
  <div className="flex w-full min-w-0 max-w-full flex-nowrap items-center justify-start gap-1.5">
    <span
      className="min-w-0 max-w-[calc(100%-1.875rem)] shrink truncate text-card-foreground/80"
      title={defaultNameTitle}
    >
      {displayName}
    </span>
    <Button
      type="button"
      className="h-6 w-6 shrink-0 p-0! text-muted-foreground opacity-0 transition-opacity hover:text-foreground group-hover/labelrow:opacity-100"
      aria-label={editAriaLabel}
      onClick={onStartEdit}
    >
      <PencilSquareIcon className="size-3.5" />
    </Button>
  </div>
);

type BatteryPartRowProps = {
  device: RegisteredDevice;
  b: BatteryInfo;
  onToggleVisibility?: React.MouseEventHandler<HTMLButtonElement>;
  hidden: boolean;
  isEditing: boolean;
  displayName: string;
  labelDraft: string;
  setLabelDraft: (v: string) => void;
  inputRef: RefObject<HTMLInputElement | null>;
  skipLabelCommitOnBlurRef: MutableRefObject<boolean>;
  onCommitPartLabel: (deviceId: string, userDescription: string | null, value: string) => void;
  setLabelEdit: React.Dispatch<React.SetStateAction<{ deviceId: string; partKey: string } | null>>;
  startLabelEdit: (device: RegisteredDevice, info: BatteryInfo) => void;
  resetLabelAndCloseEdit: (deviceId: string, userDescription: string | null) => void;
};

const BatteryPartRow: React.FC<BatteryPartRowProps> = ({
  device,
  b,
  onToggleVisibility,
  hidden,
  isEditing,
  displayName,
  labelDraft,
  setLabelDraft,
  inputRef,
  skipLabelCommitOnBlurRef,
  onCommitPartLabel,
  setLabelEdit,
  startLabelEdit,
  resetLabelAndCloseEdit,
}) => {
  const defaultTitle = defaultBatteryPartDisplayName(b.user_description);
  const partKey = batteryPartId(b);
  const VisibilityIcon = hidden ? EyeSlashIcon : EyeIcon;

  const commitBlur = () => {
    if (skipLabelCommitOnBlurRef.current) {
      skipLabelCommitOnBlurRef.current = false;
      return;
    }
    onCommitPartLabel(device.id, b.user_description, labelDraft);
    setLabelEdit(null);
  };

  return (
    <div
      className="group/labelrow relative flex w-full min-w-0 flex-nowrap items-center gap-4"
      data-testid={`device-battery-row-${device.id}-${partKey}`}
    >
      {onToggleVisibility && (
        <Button
          type="button"
          data-visibility={partKey}
          className="absolute -left-8 h-6 w-8 p-0! pr-0.5! text-muted-foreground opacity-0 transition-opacity hover:text-foreground group-hover/labelrow:opacity-100 focus-visible:opacity-100"
          aria-label={`${hidden ? "Show" : "Hide"} ${displayName}`}
          title={
            hidden
              ? "Show battery and unmute its notifications"
              : "Hide battery and mute its notifications"
          }
          onClick={onToggleVisibility}
        >
          <VisibilityIcon className="mx-auto size-4" />
        </Button>
      )}
      <div className="box-border -mr-4 flex w-30 min-w-0 max-w-full shrink-0 flex-none items-center justify-start overflow-hidden">
        {isEditing ? (
          <PartLabelEdit
            value={labelDraft}
            onChange={setLabelDraft}
            onCommitBlur={commitBlur}
            onEnter={() => inputRef.current?.blur()}
            onEscape={() => {
              skipLabelCommitOnBlurRef.current = true;
              setLabelEdit(null);
            }}
            onReset={() => resetLabelAndCloseEdit(device.id, b.user_description)}
            inputRef={inputRef}
            skipLabelCommitOnBlurRef={skipLabelCommitOnBlurRef}
            inputAriaLabel="Edit battery part label"
          />
        ) : (
          <PartLabelView
            displayName={displayName}
            defaultNameTitle={defaultTitle}
            onStartEdit={() => startLabelEdit(device, b)}
          />
        )}
      </div>
      <BatteryIcon percentage={b.battery_level ?? 0} className="shrink-0" />
      <span
        className="w-10 min-w-10 shrink-0 text-card-foreground/90 text-right text-sm"
        data-testid={`device-battery-level-${device.id}-${partKey}`}
      >
        {b.battery_level !== null ? `${b.battery_level}%` : "N/A"}
      </span>
    </div>
  );
};

type OpenChartOverlayProps = {
  chartOpenId: string | null;
  devices: RegisteredDevice[];
  onClose: () => void;
};

const OpenChartOverlay: React.FC<OpenChartOverlayProps> = ({ chartOpenId, devices, onClose }) => {
  if (chartOpenId == null) return null;
  const chartDevice = devices.find((d) => d.id === chartOpenId);
  if (!chartDevice) return null;
  return (
    <Suspense fallback={null}>
      <LazyBatteryHistoryChart device={chartDevice} onClose={onClose} />
    </Suspense>
  );
};

const RegisteredDevicesPanel: React.FC<DeviceListProps> = ({
  registeredDevices,
  setRegisteredDevices,
  onRemoveDevice,
  onSetDeviceDisplayName,
  onSetPartLabel,
  onSetPartHidden,
  onSetDeviceCollapsed,
  onReorderDevices,
  onChartOpenChange,
  onLayoutChange,
}) => {
  const [menuOpen, setMenuOpen] = useState<string | null>(null);
  const [chartOpen, setChartOpen] = useState<string | null>(null);
  const chartTrigger = useRef<HTMLButtonElement | null>(null);
  const pendingFocus = useRef<{
    button: HTMLButtonElement;
    card: HTMLElement;
    selector: string;
  } | null>(null);

  useLayoutEffect(() => {
    if (chartOpen === null) {
      chartTrigger.current?.focus();
      chartTrigger.current = null;
    }
  }, [chartOpen]);

  useLayoutEffect(() => {
    const pending = pendingFocus.current;
    if (!pending || pending.button.isConnected) return;
    pendingFocus.current = null;
    if (document.activeElement === document.body) {
      pending.card.querySelector<HTMLElement>(pending.selector)?.focus();
    }
  }, [registeredDevices]);

  const [labelEdit, setLabelEdit] = useState<{
    deviceId: string;
    partKey: string;
  } | null>(null);
  const [labelDraft, setLabelDraft] = useState("");
  const labelInputRef = useRef<HTMLInputElement>(null);
  const skipLabelCommitOnBlurRef = useRef(false);
  const [deviceNameEditId, setDeviceNameEditId] = useState<string | null>(null);
  const [deviceNameDraft, setDeviceNameDraft] = useState("");
  const deviceNameInputRef = useRef<HTMLInputElement>(null);
  const skipDeviceNameCommitOnBlur = useRef(false);
  useEffect(() => {
    if (labelEdit && labelInputRef.current) {
      labelInputRef.current.focus();
      labelInputRef.current.select();
    }
  }, [labelEdit]);

  useEffect(() => {
    if (deviceNameEditId && deviceNameInputRef.current) {
      deviceNameInputRef.current.focus();
      deviceNameInputRef.current.select();
    }
  }, [deviceNameEditId]);

  const handleMenuClose = () => setMenuOpen(null);

  const handleToggleChart = (id: string) => {
    const next = chartOpen === id ? null : id;
    setChartOpen(next);
    onChartOpenChange?.(next !== null);
    setMenuOpen(null);
  };

  const commitPartLabel = (deviceId: string, userDescription: string | null, value: string) => {
    const partKey = batteryPartLabelStorageKey(userDescription);
    const defaultName = defaultBatteryPartDisplayName(userDescription);
    const trimmed = value.trim();
    if (onSetPartLabel) {
      void onSetPartLabel(
        deviceId,
        userDescription,
        trimmed === "" || trimmed === defaultName ? null : trimmed,
      );
      return;
    }
    setRegisteredDevices((prev) =>
      prev.map((d) => {
        if (d.id !== deviceId) {
          return d;
        }
        const nextLabels: Record<string, string> = { ...d.batteryPartLabels };
        if (trimmed === "" || trimmed === defaultName) {
          delete nextLabels[partKey];
        } else {
          nextLabels[partKey] = trimmed;
        }
        if (Object.keys(nextLabels).length === 0) {
          const { batteryPartLabels: _removed, ...rest } = d;
          return rest;
        }
        return { ...d, batteryPartLabels: nextLabels };
      }),
    );
  };

  const commitDeviceDisplayName = (deviceId: string, value: string) => {
    const trimmed = value.trim();
    if (onSetDeviceDisplayName) {
      const device = registeredDevices.find((candidate) => candidate.id === deviceId);
      void onSetDeviceDisplayName(
        deviceId,
        trimmed === "" || trimmed === device?.name ? null : trimmed,
      );
      return;
    }
    setRegisteredDevices((prev) =>
      prev.map((d) => {
        if (d.id !== deviceId) {
          return d;
        }
        if (trimmed === "" || trimmed === d.name) {
          const { displayName: _removed, ...rest } = d;
          return rest;
        }
        return { ...d, displayName: trimmed };
      }),
    );
  };

  const startDeviceNameEdit = (device: RegisteredDevice) => {
    setLabelEdit(null);
    setDeviceNameDraft(getRegisteredDeviceDisplayName(device));
    setDeviceNameEditId(device.id);
  };

  const resetDeviceNameAndCloseEdit = (device: RegisteredDevice) => {
    commitDeviceDisplayName(device.id, device.name);
    setDeviceNameEditId(null);
  };

  const startLabelEdit = (device: RegisteredDevice, info: BatteryInfo) => {
    setDeviceNameEditId(null);
    setLabelDraft(getBatteryPartDisplayName(device.batteryPartLabels, info.user_description));
    setLabelEdit({ deviceId: device.id, partKey: batteryPartId(info) });
  };

  const toggleCollapse = (deviceId: string) => {
    const device = registeredDevices.find((candidate) => candidate.id === deviceId);
    if (!device) return;
    if (onSetDeviceCollapsed) {
      void onSetDeviceCollapsed(deviceId, !device.isCollapsed);
    } else {
      setRegisteredDevices((prev) =>
        prev.map((current) =>
          current.id === deviceId
            ? {
                ...current,
                isCollapsed: !current.isCollapsed,
              }
            : current,
        ),
      );
    }
    onLayoutChange?.();
  };

  const resetLabelAndCloseEdit = (deviceId: string, userDescription: string | null) => {
    const def = defaultBatteryPartDisplayName(userDescription);
    commitPartLabel(deviceId, userDescription, def);
    setLabelEdit(null);
  };

  const n = registeredDevices.length;

  return (
    <div className="max-w-3xl mx-auto rounded-xl overflow-hidden p-4 pt-2">
      {registeredDevices.map((device, deviceIdx) => (
        <div
          key={device.id}
          data-device-card
          inert={chartOpen !== null}
          className={cn(
            "relative group bg-card rounded-lg px-4",
            device.isCollapsed ? "py-2" : "py-4",
            deviceIdx > 0 && "mt-4",
          )}
        >
          {menuOpen === device.id && (
            <div className="fixed inset-0 z-0" onClick={handleMenuClose}></div>
          )}

          {(() => {
            const isCollapsed = device.isCollapsed === true;
            const visibleInfos = getVisibleBatteryInfos(device);
            const renderPart = (b: BatteryInfo) => {
              const partKey = batteryPartId(b);
              const hidden = device.hiddenBatteryParts?.includes(partKey) ?? false;
              return (
                <BatteryPartRow
                  key={partKey}
                  device={device}
                  b={b}
                  hidden={hidden}
                  isEditing={labelEdit?.deviceId === device.id && labelEdit.partKey === partKey}
                  onToggleVisibility={
                    onSetPartHidden &&
                    ((event) => {
                      const button = event.currentTarget;
                      const card = button.closest<HTMLElement>("[data-device-card]");
                      if (event.detail === 0 && card && document.activeElement === button) {
                        pendingFocus.current = {
                          button,
                          card,
                          selector: hidden
                            ? `[data-visibility="${CSS.escape(partKey)}"]`
                            : "summary",
                        };
                      }
                      void onSetPartHidden(device.id, partKey, !hidden);
                    })
                  }
                  displayName={getBatteryPartDisplayName(
                    device.batteryPartLabels,
                    b.user_description,
                  )}
                  labelDraft={labelDraft}
                  setLabelDraft={setLabelDraft}
                  inputRef={labelInputRef}
                  skipLabelCommitOnBlurRef={skipLabelCommitOnBlurRef}
                  onCommitPartLabel={commitPartLabel}
                  setLabelEdit={setLabelEdit}
                  startLabelEdit={startLabelEdit}
                  resetLabelAndCloseEdit={resetLabelAndCloseEdit}
                />
              );
            };
            return (
              <div className="flex flex-col gap-2">
                <div className="relative flex min-h-8 flex-wrap items-center gap-x-1 gap-y-1 pr-16">
                  <button
                    type="button"
                    className="-ml-1.5 shrink-0 rounded p-0.5 text-muted-foreground transition-colors hover:text-foreground"
                    onClick={() => toggleCollapse(device.id)}
                    aria-label={isCollapsed ? "Expand device" : "Collapse device"}
                  >
                    <ChevronDownIcon
                      className={cn(
                        "size-4 transition-transform duration-150",
                        isCollapsed && "-rotate-90",
                      )}
                    />
                  </button>
                  <div
                    className={cn(
                      "group/devicename gap-1 mr-1 flex min-w-0 items-center",
                      device.isDisconnected ? "max-w-45" : "max-w-60",
                    )}
                    data-testid={`device-display-name-${device.id}`}
                  >
                    {deviceNameEditId === device.id ? (
                      <PartLabelEdit
                        value={deviceNameDraft}
                        onChange={setDeviceNameDraft}
                        onCommitBlur={() => {
                          if (skipDeviceNameCommitOnBlur.current) {
                            skipDeviceNameCommitOnBlur.current = false;
                            return;
                          }
                          commitDeviceDisplayName(device.id, deviceNameDraft);
                          setDeviceNameEditId(null);
                        }}
                        onEnter={() => deviceNameInputRef.current?.blur()}
                        onEscape={() => {
                          skipDeviceNameCommitOnBlur.current = true;
                          setDeviceNameEditId(null);
                        }}
                        onReset={() => resetDeviceNameAndCloseEdit(device)}
                        inputRef={deviceNameInputRef}
                        skipLabelCommitOnBlurRef={skipDeviceNameCommitOnBlur}
                        resetAriaLabel="Reset device name and close"
                        resetTitle="Reset to advertised name and close"
                        inputClassName="text-lg font-semibold"
                        inputAriaLabel="Edit device display name"
                      />
                    ) : (
                      <>
                        <span
                          className="min-w-0 flex-1 truncate text-lg font-semibold text-card-foreground"
                          title={device.name}
                        >
                          {getRegisteredDeviceDisplayName(device)}
                        </span>
                        <Button
                          type="button"
                          className="h-5 w-0 group-hover/devicename:w-5 shrink-0 overflow-hidden p-0! text-muted-foreground opacity-0 pointer-events-none transition-[width,margin,opacity] duration-150 hover:text-foreground group-hover/devicename:ml-1  group-hover/devicename:opacity-100 group-hover/devicename:pointer-events-auto"
                          aria-label="Edit device display name"
                          onClick={() => startDeviceNameEdit(device)}
                        >
                          <PencilSquareIcon className="size-4" />
                        </Button>
                      </>
                    )}
                  </div>
                  {device.isDisconnected && <WifiOffIcon className="text-destructive" />}
                  <DeviceTopBar
                    deviceIdx={deviceIdx}
                    deviceCount={n}
                    isMenuOpen={menuOpen === device.id}
                    onChart={(event) => {
                      chartTrigger.current = event.currentTarget;
                      handleToggleChart(device.id);
                    }}
                    onOpenMenu={() => setMenuOpen(device.id)}
                    onMoveUp={() => {
                      if (deviceIdx > 0) {
                        if (onReorderDevices) {
                          const ids = registeredDevices.map((current) => current.id);
                          [ids[deviceIdx - 1], ids[deviceIdx]] = [
                            ids[deviceIdx],
                            ids[deviceIdx - 1],
                          ];
                          void onReorderDevices(ids);
                        } else {
                          setRegisteredDevices((prev) => {
                            const arr = [...prev];
                            [arr[deviceIdx - 1], arr[deviceIdx]] = [
                              arr[deviceIdx],
                              arr[deviceIdx - 1],
                            ];
                            return arr;
                          });
                        }
                      }
                      handleMenuClose();
                    }}
                    onMoveDown={() => {
                      if (deviceIdx < n - 1) {
                        if (onReorderDevices) {
                          const ids = registeredDevices.map((current) => current.id);
                          [ids[deviceIdx + 1], ids[deviceIdx]] = [
                            ids[deviceIdx],
                            ids[deviceIdx + 1],
                          ];
                          void onReorderDevices(ids);
                        } else {
                          setRegisteredDevices((prev) => {
                            const arr = [...prev];
                            [arr[deviceIdx + 1], arr[deviceIdx]] = [
                              arr[deviceIdx],
                              arr[deviceIdx + 1],
                            ];
                            return arr;
                          });
                        }
                      }
                      handleMenuClose();
                    }}
                    onRemove={async () => {
                      if (onRemoveDevice) {
                        await onRemoveDevice(device);
                      } else {
                        setRegisteredDevices((prev) => prev.filter((d) => d.id !== device.id));
                      }
                      handleMenuClose();
                    }}
                  />
                </div>

                {!isCollapsed &&
                  (device.batteryInfos.length === 0 ? (
                    <div className="text-muted-foreground mx-auto">No battery information</div>
                  ) : visibleInfos.length > 0 ? (
                    <div className="space-y-1 ml-7">{visibleInfos.map(renderPart)}</div>
                  ) : null)}
                {!isCollapsed && onSetPartHidden && !!device.hiddenBatteryParts?.length && (
                  <details className="group/hidden-parts ml-7 space-y-1" onToggle={onLayoutChange}>
                    <summary className="group/summary relative -left-px -ml-4 flex cursor-pointer list-none items-center pl-4 text-sm text-card-foreground/60 dark:text-muted-foreground hover:text-foreground dark:hover:text-foreground [&::-webkit-details-marker]:hidden">
                      <ChevronDownIcon className="absolute left-0 size-3 -rotate-90 opacity-0 transition-[opacity,rotate] duration-150 group-hover/summary:opacity-100 group-open/hidden-parts:rotate-0 group-open/hidden-parts:opacity-100" />
                      {device.hiddenBatteryParts.length} hidden{" "}
                      {device.hiddenBatteryParts.length === 1 ? "part" : "parts"}
                    </summary>
                    {device.hiddenBatteryParts.map((key) => {
                      const info = device.batteryInfos.find((b) => batteryPartId(b) === key);
                      return renderPart(
                        info ?? {
                          part_id: key,
                          user_description: descriptionFromPartId(key),
                          battery_level: null,
                        },
                      );
                    })}
                  </details>
                )}
              </div>
            );
          })()}
        </div>
      ))}
      <OpenChartOverlay
        chartOpenId={chartOpen}
        devices={registeredDevices}
        onClose={() => {
          setChartOpen(null);
          onChartOpenChange?.(false);
        }}
      />
    </div>
  );
};

export default RegisteredDevicesPanel;
