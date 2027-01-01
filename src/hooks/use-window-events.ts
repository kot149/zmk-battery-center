import { useEffect, useRef } from "react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { logger } from "@/utils/log";
import { Config } from "@/utils/config";
import {
  hideWindow,
  moveWindowTo,
  isProgrammaticMoveInProgress,
  setWindowAlwaysOnTop,
} from "@/utils/window";
import { platform } from "@tauri-apps/plugin-os";
import { currentMonitor } from "@tauri-apps/api/window";

interface UseWindowEventsOptions {
  config: Config;
  isConfigLoaded: boolean;
  onWindowPositionChange: (position: { x: number; y: number }) => void;
}

export function useWindowEvents({
  config,
  isConfigLoaded,
  onWindowPositionChange,
}: UseWindowEventsOptions) {
  const isWindowMovingRef = useRef(false);
  const isWindowFocusedRef = useRef(false);
  const moveTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const focusTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const hasRestoredPositionRef = useRef(false);
  const onWindowPositionChangeRef = useRef(onWindowPositionChange);
  // The focus listener is registered once, so these are read through refs rather
  // than captured at mount.
  const pinWindowRef = useRef(config.pinWindow);
  const isConfigLoadedRef = useRef(isConfigLoaded);

  useEffect(() => {
    onWindowPositionChangeRef.current = onWindowPositionChange;
    pinWindowRef.current = config.pinWindow;
    isConfigLoadedRef.current = isConfigLoaded;
  });

  // Restore window position on initial config load
  useEffect(() => {
    if (isConfigLoaded && !hasRestoredPositionRef.current && config.manualWindowPositioning) {
      hasRestoredPositionRef.current = true;
      moveWindowTo(config.windowPosition.x, config.windowPosition.y).catch((err) => {
        logger.error(`Failed to restore window position: ${err}`);
      });
    }
  }, [
    isConfigLoaded,
    config.manualWindowPositioning,
    config.windowPosition.x,
    config.windowPosition.y,
  ]);

  // A pinned window stays open, but also needs to stay above the focused window.
  useEffect(() => {
    if (!isConfigLoaded) {
      return;
    }
    setWindowAlwaysOnTop(config.pinWindow).catch((err) => {
      logger.error(`Failed to set always-on-top: ${err}`);
    });
  }, [isConfigLoaded, config.pinWindow]);

  // Handle window events
  useEffect(() => {
    const window = getCurrentWebviewWindow();
    let cancelled = false;
    const unlistens: Array<() => void> = [];
    // Listeners registered after cleanup (StrictMode first mount, fast
    // unmount) are unlistened immediately instead of leaking.
    const track = (unlisten: () => void) => {
      if (cancelled) {
        unlisten();
      } else {
        unlistens.push(unlisten);
      }
    };

    const saveWindowPosition = async (position: { x: number; y: number }) => {
      const [isVisible, isFocused] = await Promise.all([window.isVisible(), window.isFocused()]);
      if (!isVisible || !isFocused) {
        logger.debug(
          `Skipped saving window position: isVisible=${isVisible}, isFocused=${isFocused} (position: ${position.x}, ${position.y})`,
        );
        return;
      }

      if ((await platform()) === "macos") {
        // Convert logical position to physical position
        const monitor = await currentMonitor();
        const scaleFactor = monitor?.scaleFactor ?? 1;
        position = { x: position.x / scaleFactor, y: position.y / scaleFactor };
      }

      if (!isWindowMovingRef.current && !isProgrammaticMoveInProgress) {
        onWindowPositionChangeRef.current(position);
        logger.info(`Window position saved: ${position.x}, ${position.y}`);
      }
    };

    const setupListeners = async () => {
      track(
        await window.onMoved(async ({ payload: position }) => {
          logger.debug(`Window onMoved event received: x=${position.x}, y=${position.y}`);
          if (!isWindowMovingRef.current) {
            logger.debug("Window move start");
          }
          isWindowMovingRef.current = true;

          if (moveTimeoutRef.current) {
            clearTimeout(moveTimeoutRef.current);
          }

          moveTimeoutRef.current = setTimeout(async () => {
            isWindowMovingRef.current = false;
            logger.debug("Window move end");

            if (!isProgrammaticMoveInProgress) {
              await saveWindowPosition(position);
            }
          }, 200);
        }),
      );

      track(
        await window.onFocusChanged(({ payload: isFocused }) => {
          isWindowFocusedRef.current = isFocused;
          if (isFocused) {
            logger.debug("Window focused");
          } else {
            logger.debug("Window focus lost");
          }

          if (!isWindowFocusedRef.current && !isWindowMovingRef.current) {
            if (focusTimeoutRef.current) {
              clearTimeout(focusTimeoutRef.current);
            }

            focusTimeoutRef.current = setTimeout(() => {
              if (!isConfigLoadedRef.current) {
                logger.debug("Config not loaded yet, not hiding");
                return;
              }
              if (pinWindowRef.current) {
                logger.debug("Window pinned, staying open");
                return;
              }
              if (!isWindowFocusedRef.current && !isWindowMovingRef.current) {
                hideWindow();
                logger.debug("Hiding window");
              }
            }, 200);
          }
        }),
      );
    };

    setupListeners();

    return () => {
      cancelled = true;
      for (const unlisten of unlistens.splice(0)) unlisten();
      if (moveTimeoutRef.current) clearTimeout(moveTimeoutRef.current);
      if (focusTimeoutRef.current) clearTimeout(focusTimeoutRef.current);
    };
  }, []);
}
