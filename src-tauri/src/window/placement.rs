use tauri::{PhysicalPosition, PhysicalRect, PhysicalSize, WebviewWindow};

type Rect = PhysicalRect<i32, u32>;

pub(super) fn position_at_tray(window: &WebviewWindow, tray: Option<Rect>) -> tauri::Result<()> {
    let Some(tray) = tray else {
        return window.center();
    };
    let x = tray.position.x + tray.size.width as i32 / 2;
    let y = tray.position.y + tray.size.height as i32 / 2;
    // macOS monitor_from_point expects points, but tray events use physical pixels.
    #[cfg(target_os = "macos")]
    let monitor = window.available_monitors()?.into_iter().find(|m| {
        let origin = m.position();
        (origin.x..origin.x + m.size().width as i32).contains(&x)
            && (origin.y..origin.y + m.size().height as i32).contains(&y)
    });
    #[cfg(not(target_os = "macos"))]
    let monitor = window.monitor_from_point(x.into(), y.into())?;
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
fn menu_bar_position(
    tray: Rect,
    area: Rect,
    size: tauri::LogicalSize<f64>,
    scale: f64,
) -> tauri::LogicalPosition<f64> {
    let size: PhysicalSize<u32> = size.to_physical(scale);
    let x = tray.position.x + tray.size.width as i32 / 2 - size.width as i32 / 2;
    let y = tray.position.y + tray.size.height as i32;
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
    fn opens_below_the_menu_bar_in_points_and_avoids_the_dock() {
        let area = rect(-2880, 50, 2760, 1750);
        let size = tauri::LogicalSize::new(400.0, 300.0);
        assert_eq!(
            menu_bar_position(rect(-800, 0, 80, 50), area, size, 2.0),
            tauri::LogicalPosition::new(-580.0, 25.0)
        );
        assert_eq!(
            menu_bar_position(rect(-160, 0, 80, 50), area, size, 2.0),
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
