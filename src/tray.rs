//! The tray (menu bar) icon and its menu. Lives on the UI thread.

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Show,
    Mute,
    Deafen,
    Leave,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    mute: CheckMenuItem,
    deafen: CheckMenuItem,
    leave: MenuItem,
    /// The icon's picture (RGBA, width, height), to put the dot on
    picture: Option<(Vec<u8>, u32, u32)>,
    /// What the icon shows now: messages not read (0: none)
    unread: std::cell::Cell<u32>,
}

fn rgba(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    if info.color_type != png::ColorType::Rgba {
        return None;
    }
    Some((buf, info.width, info.height))
}

fn decode(bytes: &[u8]) -> Option<Icon> {
    let (buf, w, h) = rgba(bytes)?;
    Icon::from_rgba(buf, w, h).ok()
}

/// The icon with the unread dot: the Zrzur raspberry, in the bottom right
/// corner, with a dark ring so it stands out on a light or a dark taskbar
pub fn with_dot(picture: &[u8], w: u32, h: u32) -> Vec<u8> {
    let mut out = picture.to_vec();
    let side = w.min(h) as f32;
    let r = side * 0.27;
    let ring = (side * 0.07).max(1.0);
    let (cx, cy) = (w as f32 - r - ring, h as f32 - r - ring);
    for y in 0..h {
        for x in 0..w {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let i = ((y * w + x) * 4) as usize;
            // a soft edge of one pixel
            let dot = (r + 0.5 - d).clamp(0.0, 1.0);
            let edge = (r + ring + 0.5 - d).clamp(0.0, 1.0);
            if edge <= 0.0 {
                continue;
            }
            let mix = |under: u8, over: u8, a: f32| (under as f32 * (1.0 - a) + over as f32 * a).round() as u8;
            // the ring: the dark of the app
            let (mut px, mut a) = ([out[i], out[i + 1], out[i + 2]], out[i + 3] as f32 / 255.0);
            px = [mix(px[0], 0x0D, edge), mix(px[1], 0x0E, edge), mix(px[2], 0x16, edge)];
            a = a + (1.0 - a) * edge;
            // the dot: the accent
            px = [mix(px[0], 0xE0, dot), mix(px[1], 0x19, dot), mix(px[2], 0x5F, dot)];
            out[i..i + 4].copy_from_slice(&[px[0], px[1], px[2], (a * 255.0).round() as u8]);
        }
    }
    out
}

impl Tray {
    pub fn new(on_action: impl Fn(Action) + Send + Sync + 'static) -> Option<Self> {
        // Linux trays need GTK running; until then there is no tray there,
        // and closing the window quits the app
        #[cfg(target_os = "linux")]
        {
            let _ = on_action;
            return None;
        }
        #[cfg_attr(target_os = "linux", allow(unreachable_code))]
        let show = MenuItem::new("Open Zrzur Voice", true, None);
        let mute = CheckMenuItem::new("Mute", true, false, None);
        let deafen = CheckMenuItem::new("Deafen", true, false, None);
        let leave = MenuItem::new("Leave call", false, None);
        let quit = MenuItem::new("Quit Zrzur Voice", true, None);
        let menu = Menu::new();
        menu.append(&show).ok()?;
        menu.append(&PredefinedMenuItem::separator()).ok()?;
        menu.append(&mute).ok()?;
        menu.append(&deafen).ok()?;
        menu.append(&leave).ok()?;
        menu.append(&PredefinedMenuItem::separator()).ok()?;
        menu.append(&quit).ok()?;

        let ids = [
            (show.id().clone(), Action::Show),
            (mute.id().clone(), Action::Mute),
            (deafen.id().clone(), Action::Deafen),
            (leave.id().clone(), Action::Leave),
            (quit.id().clone(), Action::Quit),
        ];
        let on_action = std::sync::Arc::new(on_action);
        let menu_action = on_action.clone();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            if let Some((_, action)) = ids.iter().find(|(id, _)| *id == event.id) {
                menu_action(*action);
            }
        })));
        // Windows: a left click opens the window (the menu is on the right)
        #[cfg(windows)]
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: tray_icon::MouseButton::Left,
                button_state: tray_icon::MouseButtonState::Up,
                ..
            } = event
            {
                on_action(Action::Show);
            }
        }));
        #[cfg(not(windows))]
        {
            let _ = on_action;
            TrayIconEvent::set_event_handler(None::<fn(TrayIconEvent)>);
        }

        #[cfg(target_os = "macos")]
        let icon = decode(include_bytes!("../assets/tray-mac.png"));
        #[cfg(not(target_os = "macos"))]
        let icon = decode(include_bytes!("../assets/tray.png"));
        // the menu bar's template icon is one colour: no dot there (the Dock
        // icon jumps instead)
        #[cfg(target_os = "macos")]
        let picture = None;
        #[cfg(not(target_os = "macos"))]
        let picture = rgba(include_bytes!("../assets/tray.png"));

        let builder = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("Zrzur Voice");
        // macOS: a template icon follows the menu bar's light or dark look
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(icon?);
        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(icon?);
        let icon = builder.build().map_err(|e| log::warn!("tray: {e}")).ok()?;
        Some(Self { icon, mute, deafen, leave, picture, unread: std::cell::Cell::new(0) })
    }

    /// Messages not read: a dot on the icon and the count in its tip
    pub fn set_unread(&self, unread: u32) {
        if self.unread.replace(unread) == unread {
            return;
        }
        let tip = match unread {
            0 => "Zrzur Voice".to_string(),
            1 => "Zrzur Voice — 1 new message".to_string(),
            n => format!("Zrzur Voice — {n} new messages"),
        };
        let _ = self.icon.set_tooltip(Some(tip));
        if let Some((picture, w, h)) = &self.picture {
            let pixels = if unread > 0 { with_dot(picture, *w, *h) } else { picture.clone() };
            if let Ok(icon) = Icon::from_rgba(pixels, *w, *h) {
                let _ = self.icon.set_icon(Some(icon));
            }
        }
    }

    pub fn update(&self, in_call: bool, muted: bool, deafened: bool) {
        self.mute.set_checked(muted);
        self.deafen.set_checked(deafened);
        self.leave.set_enabled(in_call);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dot sits in the bottom right corner in the accent, with a dark
    /// ring; the rest of the icon is left as it was
    #[test]
    fn the_dot_marks_the_corner_only() {
        let (w, h) = (32u32, 32u32);
        let plain = vec![255u8; (w * h * 4) as usize];
        let dotted = with_dot(&plain, w, h);
        let px = |x: u32, y: u32| &dotted[((y * w + x) * 4) as usize..((y * w + x) * 4 + 4) as usize];
        assert_eq!(px(2, 2), &[255, 255, 255, 255]);
        assert_eq!(px(22, 22), &[0xE0, 0x19, 0x5F, 255]);
        let ring = px(31, 22);
        assert!(ring[0] < 0x40 && ring[3] == 255, "{ring:?}");
    }
}
