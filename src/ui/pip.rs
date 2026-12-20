//! Picture-in-picture: the player in a small always-on-top window that stays
//! visible over other apps.
use crate::player::controller::{KeyboardFeedback, Player, player};
use crate::player::view::PlayerView;
use crate::ui::*;

#[derive(Default)]
pub struct PipWindow(Option<(AnyWindowHandle, Entity<Player>)>);
impl Global for PipWindow {}

pub struct PipView {
    view: Entity<PlayerView>,
    player: Entity<Player>,
    focus: FocusHandle,
    ratio: f32,
    _sub: Subscription,
    _bounds: Subscription,
    _save_bounds: Option<Task<()>>,
}

const BOUNDS_KEY: &str = "pip_window";
const MIN_SHORT: f32 = 144.0;

fn save_bounds(window: &Window, cx: &App) {
    let b = window.bounds();
    if f32::from(b.size.width).min(f32::from(b.size.height)) < MIN_SHORT {
        return;
    }
    let display = window.display(cx).and_then(|d| d.uuid().ok()).map(|id| id.to_string());
    let v = serde_json::json!({
        "x": f32::from(b.origin.x), "y": f32::from(b.origin.y),
        "w": f32::from(b.size.width), "h": f32::from(b.size.height),
        "display": display,
    });
    crate::store::kv_set(BOUNDS_KEY, &v.to_string());
}

fn fit_saved_bounds(saved: Bounds<Pixels>, display_bounds: Bounds<Pixels>, ratio: f32, min_size: Size<Pixels>) -> Option<Bounds<Pixels>> {
    let (sw, sh): (f32, f32) = (saved.size.width.into(), saved.size.height.into());
    if sw.min(sh) < MIN_SHORT || !display_bounds.contains(&saved.center()) {
        return None;
    }
    if (sw / sh - ratio).abs() <= 0.01 {
        return Some(saved);
    }
    let (dw, dh): (f32, f32) = (display_bounds.size.width.into(), display_bounds.size.height.into());
    let min_w: f32 = min_size.width.into();
    let max_w = (dw * 0.85).min(dh * 0.85 * ratio).max(min_w);
    let w = (sw * sh * ratio).sqrt().clamp(min_w, max_w).round();
    let h = (w / ratio).round();
    let center = saved.center();
    let dx0: f32 = display_bounds.origin.x.into();
    let dy0: f32 = display_bounds.origin.y.into();
    let ox = (f32::from(center.x) - w / 2.0).clamp(dx0, (dx0 + dw - w).max(dx0));
    let oy = (f32::from(center.y) - h / 2.0).clamp(dy0, (dy0 + dh - h).max(dy0));
    Some(Bounds::new(point(px(ox), px(oy)), size(px(w), px(h))))
}

fn saved_bounds(cx: &App, ratio: f32, min_size: Size<Pixels>) -> Option<(Bounds<Pixels>, DisplayId)> {
    let v: serde_json::Value = serde_json::from_str(&crate::store::kv_get(BOUNDS_KEY)?).ok()?;
    let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).map(|x| px(x as f32));
    let b = Bounds::new(point(f("x")?, f("y")?), size(f("w")?, f("h")?));
    let display = match v.get("display").and_then(|d| d.as_str()) {
        Some(id) => cx.displays().into_iter().find(|d| d.uuid().is_ok_and(|u| u.to_string() == id))?,
        None => cx.primary_display()?,
    };
    fit_saved_bounds(b, display.bounds(), ratio, min_size).map(|fitted| (fitted, display.id()))
}

pub fn handle(cx: &App) -> Option<AnyWindowHandle> {
    cx.try_global::<PipWindow>().and_then(|p| p.0.as_ref().map(|(handle, _)| *handle))
}

/// The main app window: any open window that isn't the picture-in-picture one.
/// Works while the app is minimized, hidden to the tray or behind another app,
/// when `cx.active_window()` is `None`.
pub fn main_window(cx: &App) -> Option<AnyWindowHandle> {
    let pip = handle(cx);
    cx.windows().into_iter().find(|w| Some(*w) != pip)
}

pub(crate) fn owner(cx: &App) -> Option<Entity<Player>> {
    cx.try_global::<PipWindow>().and_then(|p| p.0.as_ref().map(|(_, player)| player.clone()))
}

fn video_ratio(pl: &Player) -> f32 {
    let (vw, vh) = pl.video_size;
    let is_short = pl.video.as_ref().is_some_and(|v| v.is_short);
    if vw > 0.0 && vh > 0.0 {
        (vw as f32 / vh as f32).clamp(0.4, 2.5)
    } else if is_short {
        9.0 / 16.0
    } else {
        16.0 / 9.0
    }
}

fn sizes_for_ratio(ratio: f32) -> (Size<Pixels>, Size<Pixels>) {
    if ratio >= 1.0 {
        let w = (270.0 * ratio).clamp(320.0, 560.0);
        (size(px(w), px(w / ratio)), gpui_kit::size(px(MIN_SHORT * ratio), px(MIN_SHORT)))
    } else {
        let h = (270.0 / ratio).clamp(360.0, 540.0);
        (size(px(h * ratio), px(h)), gpui_kit::size(px(MIN_SHORT), px(MIN_SHORT / ratio)))
    }
}

fn set_window_aspect_ratio(window: &Window, ratio: f32) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows::Win32::Foundation::{HANDLE, HWND};
        use windows::Win32::UI::WindowsAndMessaging::SetPropW;
        use windows::core::w;
        if let Ok(h) = HasWindowHandle::window_handle(window) {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                let hwnd = HWND(w.hwnd.get() as *mut core::ffi::c_void);
                let bits = ratio.max(0.1).to_bits() as usize as *mut core::ffi::c_void;
                unsafe {
                    let _ = SetPropW(hwnd, w!("StreamTube::PipAspectRatio"), Some(HANDLE(bits)));
                }
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (window, ratio);
}

pub fn open(cx: &mut App) {
    let active = player(cx);
    if let Some(h) = handle(cx) {
        if owner(cx).as_ref() == Some(&active) {
            if h.update(cx, |_, window, _| window.activate_window()).is_ok() { return; }
        } else {
            let _ = h.update(cx, |_, window, cx| close(window, cx));
        }
    }
    let ratio = video_ratio(active.read(cx));
    let (default_size, min_size) = sizes_for_ratio(ratio);
    let (bounds, display_id) = match saved_bounds(cx, ratio, min_size) {
        Some((b, display)) => (b, Some(display)),
        None => {
            let origin = cx
                .primary_display()
                .map(|d| {
                    let b = d.bounds();
                    point(
                        b.origin.x + b.size.width - default_size.width - px(24.),
                        b.origin.y + b.size.height - default_size.height - px(72.),
                    )
                })
                .unwrap_or(point(px(80.), px(80.)));
            (Bounds::new(origin, default_size), None)
        }
    };
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id,
        titlebar: None,
        kind: WindowKind::PopUp,
        is_resizable: true,
        is_minimizable: false,
        window_min_size: Some(min_size),
        // never the active window on macOS (see focus), which GPUI otherwise limits to ~30 fps
        inactive_frame_interval: None,
        ..Default::default()
    };
    let res = gpui_kit::open_window(opts, cx, |window, cx| {
        let pl = active.clone();
        let view = cx.new(|cx| {
            let mut v = PlayerView::new(pl.clone(), false, cx);
            v.pip = true;
            v
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        set_window_aspect_ratio(window, ratio);
        cx.new(|cx| {
            let sub = cx.observe(&pl, |_, _, cx| cx.notify());
            let _bounds = cx.observe_window_bounds(window, |this: &mut PipView, window, cx| {
                this._save_bounds = Some(cx.spawn_in(window, async move |_, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                    let _ = cx.update(|window, cx| save_bounds(window, cx));
                }));
            });
            PipView { view, player: pl, focus, ratio, _sub: sub, _bounds, _save_bounds: None }
        })
    });
    match res {
        Ok((h, _)) => {
            cx.set_global(PipWindow(Some((h, active.clone()))));
            active.update(cx, |p, cx| p.set_in_pip(true, cx));
            let _ = h.update(cx, |_, window, cx| {
                crate::idle_inhibit::set_pip_window(cx, Some(window));
            });
        }
        Err(e) => toast(cx, crate::ui::friendly_error(&e.to_string())),
    }
    cx.refresh_windows();
}

pub fn return_to_app(window: &mut Window, cx: &mut App) {
    let main = main_window(cx);
    close(window, cx);
    if let Some(main) = main {
        let _ = main.update(cx, |_, window, _| {
            super::app::restore_window(window);
            window.activate_window();
        });
    }
}

pub fn close(window: &mut Window, cx: &mut App) {
    save_bounds(window, cx);
    if cx
        .try_global::<super::app::OpenMenuWindow>()
        .and_then(|w| w.0)
        .is_some_and(|id| id == window.window_handle().window_id())
    {
        cx.set_global(super::app::OpenMenu(None));
    }
    clear(cx);
    window.remove_window();
    cx.refresh_windows();
}

fn clear(cx: &mut App) {
    let previous = owner(cx);
    cx.set_global(PipWindow(None));
    crate::idle_inhibit::set_pip_window(cx, None);
    if let Some(previous) = previous {
        previous.update(cx, |p, cx| p.set_in_pip(false, cx));
    }
    player(cx).update(cx, |p, cx| p.refresh_idle_guard(cx));
}

/// Starts moving the window under the pointer, as if its title bar was pressed.
/// GPUI's Windows backend has no `start_window_move`, so Windows asks the
/// system directly. The request is posted, not sent: the system's move loop
/// must start from the message loop, not inside this event handler (it calls
/// back into GPUI, which is busy handling the event).
pub(crate) fn begin_window_move(window: &Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[repr(C)]
        struct Pt {
            x: i32,
            y: i32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ReleaseCapture() -> i32;
            fn GetCursorPos(p: *mut Pt) -> i32;
            fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        }
        const WM_NCLBUTTONDOWN: u32 = 0x00A1;
        const HTCAPTION: usize = 2;
        if let Ok(h) = HasWindowHandle::window_handle(window) {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                // SAFETY: plain Win32 calls on a live window owned by this process
                unsafe {
                    let mut p = Pt { x: 0, y: 0 };
                    GetCursorPos(&mut p);
                    let lparam = ((p.y as u16 as isize) << 16) | (p.x as u16 as isize);
                    ReleaseCapture();
                    PostMessageW(w.hwnd.get(), WM_NCLBUTTONDOWN, HTCAPTION, lparam);
                }
            }
        }
    }
    #[cfg(not(windows))]
    window.start_window_move();
}

/// The PiP window was closed some other way (e.g. Alt+F4): forget it so the
/// main window shows the video again.
pub fn window_closed(id: WindowId, cx: &mut App) {
    if handle(cx).is_some_and(|h| h.window_id() == id) {
        clear(cx);
        cx.refresh_windows();
    }
}

/// What the main window shows where the player sits: the video, or while
/// the PiP window plays it, a placeholder (like YouTube) so the picture
/// isn't drawn twice.
pub(super) fn main_surface(view: &Entity<PlayerView>, cx: &App) -> super::slot::SlotFollower {
    let content = if handle(cx).is_some() {
        placeholder().into_any_element()
    } else {
        view.clone().into_any_element()
    };
    super::slot::SlotFollower::new(cx, content)
}

fn placeholder() -> impl IntoElement {
    div()
        .size_full()
        .px_4()
        .bg(black())
        .text_color(white())
        .text_center()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .child(icon("picture-in-picture").size_8().text_color(white()))
        .child(crate::i18n::t("Playing in picture-in-picture").to_string())
        .child(
            div()
                .id("return-from-pip")
                .px_4()
                .py_2()
                .rounded_full()
                .bg(hsla(0., 0., 1., 0.15))
                .hover(|s| s.bg(hsla(0., 0., 1., 0.25)))
                .cursor_pointer()
                .text_sm()
                .child(crate::i18n::t("Return to player").to_string())
                .on_click(|_, _, cx| {
                    if let Some(h) = handle(cx) {
                        let _ = h.update(cx, |_, window, cx| close(window, cx));
                    }
                }),
        )
}

impl PipView {
    /// The main window's playback keys, for when the PiP window has the focus.
    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        if m.control || m.platform || m.alt {
            return;
        }
        let k = super::app::shortcut_key(&ev.keystroke.key);
        if k == "escape" {
            if cx.try_global::<super::app::OpenMenu>().is_some_and(|m| m.0.is_some()) {
                cx.set_global(super::app::OpenMenu(None));
                cx.refresh_windows();
                return;
            }
            close(window, cx);
            return;
        }
        let key = match ev.keystroke.key_char.as_deref() {
            Some(c @ ("-" | "+" | "<" | ">")) => c,
            _ => k,
        };
        let step = crate::store::settings_snapshot().seek_step;
        let handled = self.player.update(cx, |pl, cx| {
            if pl.video.is_none() {
                return false;
            }
            match (key, m.shift) {
                ("space", _) | ("k", false) => {
                    if !ev.is_held {
                        pl.toggle_pause(cx);
                    }
                }
                ("j", false) => pl.seek_by(-10.0),
                ("l", false) => pl.seek_by(10.0),
                ("left" | "right", _) => {
                    let before = pl.time;
                    pl.seek_by(if key == "left" { -step } else { step });
                    pl.show_keyboard_feedback(KeyboardFeedback::Seek(pl.time - before), cx);
                }
                ("up" | "down", _) => {
                    pl.set_volume(pl.volume + if key == "up" { 5.0 } else { -5.0 });
                    pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                }
                ("m", false) => pl.toggle_mute(),
                ("," | "." | "=", true) | ("<" | ">" | "-" | "+", _) => {
                    pl.step_speed(matches!(key, "." | "=" | ">" | "+"));
                    crate::ui::toast(cx, crate::i18n::tf!("Speed {0}x", format_args!("{:.2}", pl.speed)));
                }
                _ => return false,
            }
            cx.notify();
            true
        });
        if handled {
            cx.stop_propagation();
        }
    }
}

impl Render for PipView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current_ratio = video_ratio(self.player.read(cx));
        if (current_ratio - self.ratio).abs() > 0.01 {
            self.ratio = current_ratio;
            set_window_aspect_ratio(window, current_ratio);
            let cur = window.viewport_size();
            let area = (f32::from(cur.width) * f32::from(cur.height)).max(320.0 * 180.0);
            let (_, min_size) = sizes_for_ratio(current_ratio);
            let min_w = f32::from(min_size.width);
            let max_size = window
                .display(cx)
                .map(|d| d.bounds().size)
                .unwrap_or_else(|| size(px(1920.), px(1080.)));
            let max_w = (f32::from(max_size.width) * 0.85)
                .min(f32::from(max_size.height) * 0.85 * current_ratio)
                .max(min_w);
            let new_w = (area * current_ratio).sqrt().clamp(min_w, max_w);
            window.resize(size(px(new_w.round()), px((new_w / current_ratio).round())));
        }
        let menu = cx
            .try_global::<super::app::OpenMenuWindow>()
            .and_then(|w| w.0)
            .filter(|id| *id == window.window_handle().window_id())
            .and_then(|_| cx.try_global::<super::app::OpenMenu>().and_then(|m| m.0.clone()))
            .and_then(|(pos, content)| match content {
                super::app::MenuContent::Player(items) => Some(super::app::player_menu(pos, items, window)),
                _ => None,
            });
        div()
            .id("pip")
            .group("pip")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)))
            .relative()
            .size_full()
            .bg(black())
            .child(self.view.clone())
            // top strip: drag to move, close button
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .invisible()
                    .group_hover("pip", |s| s.visible())
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(hsla(0., 0., 0., 0.6), 0.),
                        linear_color_stop(hsla(0., 0., 0., 0.), 1.),
                    ))
                    .child(
                        div()
                            .id("pip-drag")
                            .flex_1()
                            .h_full()
                            .window_control_area(WindowControlArea::Drag),
                    )
                    .child(
                        div()
                            .id("pip-return")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(32.))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
                            .child(icon("maximize-2").size_4().text_color(white()))
                            .on_click(|_, window, cx| {
                                cx.stop_propagation();
                                return_to_app(window, cx);
                            }),
                    )
                    .child(
                        div()
                            .id("pip-close")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(32.))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
                            .child(icon("x").size_4().text_color(white()))
                            .on_click(|_, window, cx| {
                                cx.stop_propagation();
                                close(window, cx);
                            }),
                    ),
            )
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::{fit_saved_bounds, sizes_for_ratio};
    use gpui_kit::{Bounds, point, px, size};

    #[test]
    fn ratio_sizes_preserve_aspect_for_landscape_portrait_and_arbitrary_videos() {
        for ratio in [16.0 / 9.0, 9.0 / 16.0, 4.0 / 3.0, 21.0 / 9.0, 1.0] {
            let (sz, min_sz) = sizes_for_ratio(ratio);
            assert!((f32::from(sz.width) / f32::from(sz.height) - ratio).abs() < 0.01);
            assert!((f32::from(min_sz.width) / f32::from(min_sz.height) - ratio).abs() < 0.01);
        }
    }

    #[test]
    fn saved_bounds_preserve_matching_ratio_and_relock_when_ratio_changes() {
        let display = Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.)));
        let (_, min_land) = sizes_for_ratio(16.0 / 9.0);
        let saved = Bounds::new(point(px(200.), px(150.)), size(px(480.), px(270.)));
        assert_eq!(fit_saved_bounds(saved, display, 16.0 / 9.0, min_land), Some(saved));

        let (_, min_port) = sizes_for_ratio(9.0 / 16.0);
        let relocked = fit_saved_bounds(saved, display, 9.0 / 16.0, min_port).expect("relocked");
        assert!((f32::from(relocked.size.width) / f32::from(relocked.size.height) - 9.0 / 16.0).abs() < 0.01);
        assert!(display.contains(&relocked.center()));

        let offscreen = Bounds::new(point(px(2400.), px(100.)), size(px(480.), px(270.)));
        assert_eq!(fit_saved_bounds(offscreen, display, 16.0 / 9.0, min_land), None);

        let too_small = Bounds::new(point(px(100.), px(100.)), size(px(120.), px(68.)));
        assert_eq!(fit_saved_bounds(too_small, display, 16.0 / 9.0, min_land), None);
    }
}
