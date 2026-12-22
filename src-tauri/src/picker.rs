//! The small "open with" window for a .blend file opened from the system.
//!
//! It asks which Blender opens the file right at the mouse pointer, so a
//! double-click in a file manager never brings up (or hides the question in)
//! the main window. It also works without the main window: a file opened
//! while Blend Stack isn't running starts only this window, and the app quits
//! with it.

use crate::error::{msg, Result};
use crate::state::AppState;
use crate::{tray, window};
use std::sync::{Mutex, MutexGuard};
use tauri::utils::config::WindowConfig;
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalRect, PhysicalSize,
    WebviewUrl, WebviewWindow,
};

const LABEL: &str = "picker";
/// The page is laid out at this width and reports the height it needs.
const WIDTH: f64 = 400.0;
const HEIGHT: f64 = 320.0;

/// Files waiting for the window to pick them up.
static FILES: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Held while the window is created, so files opened together share one.
/// Never taken on the main thread once the app runs: creating a window waits for it.
static CREATING: Mutex<()> = Mutex::new(());

fn files() -> MutexGuard<'static, Vec<String>> {
    FILES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Asks which Blender opens `paths`. While the app runs, call it off the main
/// thread: there a WebView created from an event handler deadlocks.
pub fn open(app: &AppHandle, paths: Vec<String>) -> Result<()> {
    files().extend(paths);
    let _creating = CREATING.lock().unwrap_or_else(|e| e.into_inner());
    if app.get_webview_window(LABEL).is_some() {
        app.emit_to(LABEL, "picker:files", ())?;
        return Ok(());
    }
    let state = app.state::<AppState>();
    let settings = state.settings();
    let main = window::main_config(app)?;
    let config = window::styled(
        WindowConfig {
            label: LABEL.into(),
            url: WebviewUrl::App("picker.html".into()),
            width: WIDTH,
            height: HEIGHT,
            min_width: None,
            min_height: None,
            center: false,
            decorations: false,
            resizable: false,
            maximizable: false,
            minimizable: false,
            always_on_top: true,
            skip_taskbar: true,
            // Shown by `picker_fit` once the page knows its height.
            visible: false,
            drag_drop_enabled: false,
            ..main
        },
        &settings,
    );
    window::builder(app, &config, &state.paths, &settings)?.build()?;
    Ok(())
}

#[tauri::command]
pub fn take_picker_files() -> Vec<String> {
    std::mem::take(&mut *files())
}

/// Fits the window to its content; the first time also shows it at the pointer.
#[tauri::command]
pub fn picker_fit(app: AppHandle, height: f64) -> Result<()> {
    let window = picker(&app)?;
    if window.is_visible()? {
        window.set_size(LogicalSize::new(WIDTH, height))?;
        return Ok(());
    }
    place(&app, &window, height)?;
    window.show()?;
    tray::focus(&window);
    log::info!("picker shown {} ms after start", crate::since_start());
    Ok(())
}

/// Closes the window, unless another file has arrived for it meanwhile.
#[tauri::command]
pub fn close_picker(app: AppHandle) -> Result<()> {
    if files().is_empty() {
        picker(&app)?.destroy()?;
    }
    Ok(())
}

fn picker(app: &AppHandle) -> Result<WebviewWindow> {
    app.get_webview_window(LABEL)
        .ok_or_else(|| msg("picker window not found"))
}

fn place(app: &AppHandle, window: &WebviewWindow, height: f64) -> Result<()> {
    let pointer = app.cursor_position().ok();
    let monitor = pointer
        .and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten())
        .or(app.primary_monitor()?);
    let (Some(pointer), Some(monitor)) = (pointer, monitor) else {
        // No pointer position on this system (Wayland).
        window.set_size(LogicalSize::new(WIDTH, height))?;
        window.center()?;
        return Ok(());
    };
    let size = LogicalSize::new(WIDTH, height).to_physical::<u32>(monitor.scale_factor());
    let position = beside(pointer.cast(), size, monitor.work_area());
    // Moved first: on a monitor with another scale the move itself resizes the window.
    window.set_position(position)?;
    window.set_size(size)?;
    window.set_position(position)?;
    Ok(())
}

/// Like a context menu: the corner at the pointer, on its other side where
/// there is no room, and always inside the work area.
fn beside(
    pointer: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    area: &PhysicalRect<i32, u32>,
) -> PhysicalPosition<i32> {
    let axis = |at: i32, len: u32, start: i32, room: u32| {
        let (len, end) = (len as i32, start + room as i32);
        let from = if at + len <= end { at } else { at - len };
        from.min(end - len).max(start)
    };
    PhysicalPosition::new(
        axis(pointer.x, size.width, area.position.x, area.size.width),
        axis(pointer.y, size.height, area.position.y, area.size.height),
    )
}

#[cfg(test)]
mod tests {
    use super::beside;
    use tauri::{PhysicalPosition, PhysicalRect, PhysicalSize};

    #[test]
    fn stays_on_the_monitor_of_the_pointer() {
        // A portrait monitor to the right of the main one, with a taskbar.
        let area = PhysicalRect {
            position: PhysicalPosition::new(2560, -683),
            size: PhysicalSize::new(1440, 2512),
        };
        let at = |x, y| {
            let p = beside(
                PhysicalPosition::new(x, y),
                PhysicalSize::new(400, 300),
                &area,
            );
            (p.x, p.y)
        };
        assert_eq!(at(2600, 0), (2600, 0));
        // No room on the right or below: on the other side of the pointer.
        assert_eq!(at(3900, 0), (3500, 0));
        assert_eq!(at(2600, 1800), (2600, 1500));
        // Over the taskbar: pushed back into the work area.
        assert_eq!(at(2600, 1870), (2600, 1529));
        // A window larger than the monitor starts at its corner.
        let huge = beside(
            PhysicalPosition::new(3000, 0),
            PhysicalSize::new(2000, 3000),
            &area,
        );
        assert_eq!((huge.x, huge.y), (2560, -683));
    }
}
