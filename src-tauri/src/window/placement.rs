use tauri::{PhysicalPosition, PhysicalRect, PhysicalSize, WebviewWindow};

type Rect = PhysicalRect<i32, u32>;

pub(super) fn position_at_tray(window: &WebviewWindow, tray: Option<Rect>) -> tauri::Result<()> {
    let Some(tray) = tray else {
        return window.center();
    };
    #[cfg(target_os = "macos")]
    let click = {
        use tauri::Manager;
        *window
            .state::<super::WindowState>()
            .tray_click
            .lock()
            .unwrap()
    };
    #[cfg(target_os = "macos")]
    let monitor = menu_bar_monitor(
        click,
        |x, y| window.monitor_from_point(x, y),
        || window.current_monitor(),
    )?;
    #[cfg(not(target_os = "macos"))]
    let monitor = {
        let x = tray.position.x + tray.size.width as i32 / 2;
        let y = tray.position.y + tray.size.height as i32 / 2;
        window.monitor_from_point(x.into(), y.into())?
    };
    let Some(monitor) = monitor else {
        return window.center();
    };
    let area = *monitor.work_area();
    let size = window.outer_size()?;

    #[cfg(target_os = "macos")]
    {
        let logical_size = size.to_logical(window.scale_factor()?);
        window.set_position(menu_bar_position(
            tray,
            area,
            logical_size,
            monitor.scale_factor(),
            click,
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        window.set_position(popup_position(tray, area, size))?;
        // Crossing monitors can change the window's physical size on Windows.
        let moved_size = window.outer_size()?;
        if moved_size != size {
            window.set_position(popup_position(tray, area, moved_size))?;
        }
        Ok(())
    }
}

#[cfg(any(target_os = "macos", test))]
fn menu_bar_monitor<T>(
    click: Option<tauri::LogicalPosition<f64>>,
    at_point: impl FnOnce(f64, f64) -> T,
    current: impl FnOnce() -> T,
) -> T {
    click.map_or_else(current, |point| at_point(point.x, point.y))
}

#[cfg(any(target_os = "macos", test))]
fn menu_bar_position(
    tray: Rect,
    area: Rect,
    size: tauri::LogicalSize<f64>,
    scale: f64,
    click: Option<tauri::LogicalPosition<f64>>,
) -> tauri::LogicalPosition<f64> {
    let size: PhysicalSize<u32> = size.to_physical(scale);
    let left = tray.position.x;
    let right = left + tray.size.width as i32;
    let top = tray.position.y;
    let bottom = top + tray.size.height as i32;
    // A mirrored menu bar can report the status item's frame on another screen.
    let (center, y) = match click.map(|p| p.to_physical::<i32>(scale)) {
        Some(p) if !(left..right).contains(&p.x) || !(top..bottom).contains(&p.y) => {
            (p.x, area.position.y.max(p.y))
        }
        _ => (left + tray.size.width as i32 / 2, bottom),
    };
    let x = center - size.width as i32 / 2;
    fit_in_work_area(x, y, area, size).to_logical(scale)
}

#[cfg(any(not(target_os = "macos"), test))]
fn popup_position(tray: Rect, area: Rect, size: PhysicalSize<u32>) -> PhysicalPosition<i32> {
    let x = tray.position.x;
    let y = tray.position.y;
    let w = tray.size.width as i32;
    let h = tray.size.height as i32;
    let width = size.width as i32;
    let height = size.height as i32;

    // The closest edge also works for auto-hidden taskbars that reserve no space.
    let left = x - area.position.x;
    let top = y - area.position.y;
    let right = area.size.width as i32 - left - w;
    let bottom = area.size.height as i32 - top - h;
    let (x, y) = if left.min(right) < top.min(bottom) {
        let x = if left < right { x + w } else { x - width };
        (x, y + h / 2 - height / 2)
    } else {
        let y = if top < bottom { y + h } else { y - height };
        (x + w / 2 - width / 2, y)
    };

    fit_in_work_area(x, y, area, size)
}

fn fit_in_work_area(x: i32, y: i32, area: Rect, size: PhysicalSize<u32>) -> PhysicalPosition<i32> {
    let min = area.position;
    let max_x = min.x + area.size.width.saturating_sub(size.width) as i32;
    let max_y = min.y + area.size.height.saturating_sub(size.height) as i32;
    PhysicalPosition::new(x.clamp(min.x, max_x), y.clamp(min.y, max_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            position: PhysicalPosition::new(x, y),
            size: PhysicalSize::new(width, height),
        }
    }

    #[test]
    fn selects_the_clicked_screen_in_points_instead_of_the_previous_screen() {
        let primary = (rect(0, 62, 6016, 3322), 2.0);
        let secondary = (rect(3008, 201, 1920, 1049), 1.0);
        let at_point = |x: f64, y: f64| {
            if (3008.0..4928.0).contains(&x) && (170.0..1250.0).contains(&y) {
                secondary
            } else {
                primary
            }
        };
        let position = |click| {
            let (area, scale) = menu_bar_monitor(click, at_point, || primary);
            menu_bar_position(
                rect(4660, 0, 80, 62),
                area,
                tauri::LogicalSize::new(400.0, 300.0),
                scale,
                click,
            )
        };
        assert_eq!(
            position(Some(tauri::LogicalPosition::new(4270.0, 185.0))),
            tauri::LogicalPosition::new(4070.0, 201.0)
        );
        assert_eq!(position(None), tauri::LogicalPosition::new(2150.0, 31.0));
    }

    #[test]
    fn follows_a_retina_click_when_only_the_horizontal_coordinate_matches() {
        let click = Some(tauri::LogicalPosition::new(-390.0, 12.0));
        assert_eq!(
            menu_bar_position(
                rect(-800, 1800, 80, 50),
                rect(-2880, 50, 2760, 1750),
                tauri::LogicalSize::new(400.0, 300.0),
                2.0,
                click,
            ),
            tauri::LogicalPosition::new(-590.0, 25.0)
        );
    }

    #[test]
    fn follows_the_click_when_the_menu_bar_frame_is_on_the_primary_display() {
        let area = rect(3008, 194, 1920, 1056);
        let size = tauri::LogicalSize::new(400.0, 300.0);
        let click = Some(tauri::LogicalPosition::new(4600.0, 182.0));
        assert_eq!(
            menu_bar_position(rect(5500, 0, 80, 48), area, size, 1.0, click),
            tauri::LogicalPosition::new(4400.0, 194.0)
        );
        assert_eq!(
            menu_bar_position(rect(4590, 170, 40, 24), area, size, 1.0, click),
            tauri::LogicalPosition::new(4410.0, 194.0)
        );
    }

    #[test]
    fn opens_below_the_menu_bar_in_points_and_avoids_the_dock() {
        let area = rect(-2880, 50, 2760, 1750);
        let size = tauri::LogicalSize::new(400.0, 300.0);
        assert_eq!(
            menu_bar_position(rect(-800, 0, 80, 50), area, size, 2.0, None),
            tauri::LogicalPosition::new(-580.0, 25.0)
        );
        assert_eq!(
            menu_bar_position(rect(-160, 0, 80, 50), area, size, 2.0, None),
            tauri::LogicalPosition::new(-460.0, 25.0)
        );
    }

    #[test]
    fn opens_beside_vertical_taskbars_and_keeps_clear_of_the_whole_bar() {
        let size = PhysicalSize::new(400, 500);
        let left = rect(64, 0, 1856, 1080);
        let right = rect(0, 0, 1856, 1080);
        assert_eq!(
            popup_position(rect(12, 550, 40, 40), left, size),
            PhysicalPosition::new(64, 320)
        );
        assert_eq!(
            popup_position(rect(1856, 940, 64, 100), right, size),
            PhysicalPosition::new(1456, 580)
        );
    }

    #[test]
    fn respects_horizontal_taskbars_on_offset_monitors() {
        let size = PhysicalSize::new(400, 500);
        assert_eq!(
            popup_position(
                rect(-420, -60, 120, 60),
                rect(-1920, -1080, 1920, 1020),
                size
            ),
            PhysicalPosition::new(-560, -560)
        );
        assert_eq!(
            popup_position(rect(1890, 1084, 24, 24), rect(0, 1128, 1920, 1032), size),
            PhysicalPosition::new(1520, 1128)
        );
    }

    #[test]
    fn avoids_an_overlay_bar_and_handles_an_oversized_popup() {
        let area = rect(0, 0, 800, 600);
        let tray = rect(752, 300, 48, 100);
        assert_eq!(
            popup_position(tray, area, PhysicalSize::new(400, 200)),
            PhysicalPosition::new(352, 250)
        );
        assert_eq!(
            popup_position(tray, area, PhysicalSize::new(900, 700)),
            PhysicalPosition::new(0, 0)
        );
    }
}
