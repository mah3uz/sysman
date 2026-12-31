use std::error::Error;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::Duration;

use gpui::{App, Window};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_token_v1::{self, XdgActivationTokenV1};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// Longer than a compositor takes to give the keys to a window it agreed to raise.
const SETTLE: Duration = Duration::from_millis(400);

/// Brings the window to the front if the desktop agrees, or else has it marked as asking for attention.
pub fn raise(token: Option<&str>, window: &mut Window, cx: &mut App) {
    let asked = match (surface(window), token) {
        (Some(Surface::Wayland { .. }), None) => return ask_for_attention(window),
        // SAFETY: both belong to `window`, which is borrowed until this returns.
        (Some(Surface::Wayland { display, surface }), token) => unsafe { on_wayland(display, surface, token) },
        (Some(Surface::X11(id)), token) => on_x11(id, token.and_then(started_at)),
        (None, _) => return window.activate_window(),
    };
    if let Err(e) = asked {
        eprintln!("sysman: could not bring the window to the front: {e}");
    }
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(SETTLE).await;
            cx.update(|window, _| ask_for_attention(window)).ok();
        })
        .detach();
}

fn ask_for_attention(window: &Window) {
    if window.is_window_active() {
        return;
    }
    match surface(window) {
        Some(Surface::Wayland { display, surface }) => {
            // SAFETY: both belong to `window`, which is borrowed until this returns.
            if let Err(e) = unsafe { on_wayland(display, surface, None) } {
                eprintln!("sysman: could not ask for attention: {e}");
            }
        }
        _ => window.request_attention(),
    }
}

enum Surface {
    Wayland {
        display: NonNull<c_void>,
        surface: NonNull<c_void>,
    },
    X11(u32),
}

fn surface(window: &Window) -> Option<Surface> {
    let display = HasDisplayHandle::display_handle(window).ok()?.as_raw();
    match (display, HasWindowHandle::window_handle(window).ok()?.as_raw()) {
        (RawDisplayHandle::Wayland(d), RawWindowHandle::Wayland(s)) => Some(Surface::Wayland {
            display: d.display,
            surface: s.surface,
        }),
        (RawDisplayHandle::Xcb(_), RawWindowHandle::Xcb(w)) => Some(Surface::X11(w.window.get())),
        _ => None,
    }
}

#[derive(Default)]
struct Answers {
    token: Option<String>,
}

impl Dispatch<WlRegistry, GlobalListContents> for Answers {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<XdgActivationTokenV1, ()> for Answers {
    fn event(
        this: &mut Self,
        _: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            this.token = Some(token);
        }
    }
}

delegate_noop!(Answers: ignore XdgActivationV1);

/// # Safety: `display` and `surface` must be the live `wl_display` and `wl_surface` of one connection.
unsafe fn on_wayland(
    display: NonNull<c_void>,
    surface: NonNull<c_void>,
    token: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    // SAFETY: the caller's promise. The connection made here has a queue of its own and leaves the display open.
    let (connection, surface) = unsafe {
        (
            Connection::from_backend(Backend::from_foreign_display(display.as_ptr().cast())),
            ObjectId::from_ptr(WlSurface::interface(), surface.as_ptr().cast())?,
        )
    };
    let surface = WlSurface::from_id(&connection, surface)?;
    let (globals, mut queue) = registry_queue_init::<Answers>(&connection)?;
    let activation: XdgActivationV1 = globals.bind(&queue.handle(), 1..=1, ())?;
    let token = match token {
        Some(token) => Some(token.to_owned()),
        // one that names no key press has the window marked; GPUI's names an old one, which some compositors ignore
        None => {
            let mut answers = Answers::default();
            let asked = activation.get_activation_token(&queue.handle(), ());
            asked.set_app_id("sysman".into());
            asked.commit();
            queue.roundtrip(&mut answers)?;
            asked.destroy();
            answers.token
        }
    };
    if let Some(token) = token {
        activation.activate(token, &surface);
    }
    activation.destroy();
    connection.flush()?;
    Ok(())
}

/// The X server's time at which the user asked, which startup ids end with.
fn started_at(id: &str) -> Option<u32> {
    id.rsplit_once("_TIME")?.1.parse().ok()
}

/// Window managers refuse a request older than the last use of the window in front, and one without a time.
fn on_x11(window: u32, time: Option<u32>) -> Result<(), Box<dyn Error>> {
    let (x, screen) = RustConnection::connect(None)?;
    let root = x.setup().roots[screen].root;
    let time = match time {
        Some(time) => time,
        None => now(&x, root)?,
    };
    let kind = x.intern_atom(false, b"_NET_ACTIVE_WINDOW")?.reply()?.atom;
    const FROM_AN_APPLICATION: u32 = 1;
    let message = ClientMessageEvent::new(32, window, kind, [FROM_AN_APPLICATION, time, 0, 0, 0]);
    let to = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    x.send_event(false, root, to, message)?;
    x.sync()?;
    Ok(())
}

/// The server tells its time only in events, so a change to a property of our own is made to get one.
fn now(x: &RustConnection, root: u32) -> Result<u32, Box<dyn Error>> {
    let window = x.generate_id()?;
    let events = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    x.create_window(0, window, root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &events)?;
    x.change_property8(PropMode::APPEND, window, AtomEnum::WM_NAME, AtomEnum::STRING, b"")?;
    x.flush()?;
    loop {
        if let x11rb::protocol::Event::PropertyNotify(e) = x.wait_for_event()? {
            return Ok(e.time);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_time_at_the_end_of_a_startup_id_counts() {
        assert_eq!(started_at("gnome-shell-1_TIME7-host-app-0_TIME123456"), Some(123_456));
        assert_eq!(started_at("app_TIMEsoon"), None);
        assert_eq!(started_at("7833de7bad186242b0f4cddd949c0fe1"), None);
    }
}
