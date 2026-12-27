//! Linux: `xdg_activation_v1` on Wayland, `_NET_ACTIVE_WINDOW` and the
//! startup notification messages on X11.

use super::Activation;
use eframe::egui_wgpu::wgpu::rwh::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;

pub enum Window {
    Wayland(Wayland),
    X11(u32),
}

pub struct Wayland {
    connection: Connection,
    activation: XdgActivationV1,
    surface: WlSurface,
}

impl Window {
    /// `None` when the desktop has no such protocol.
    pub fn new(cc: &eframe::CreationContext<'_>) -> Option<Self> {
        let window = cc.window_handle().ok()?.as_raw();
        match (cc.display_handle().ok()?.as_raw(), window) {
            (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) => {
                // SAFETY: winit made this wl_display and keeps the connection
                // open while its event loop runs. `Raiser::detach` drops this
                // value before that ends: `App::on_exit` calls it, and eframe
                // calls that before it destroys the window.
                let backend =
                    unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
                let connection = Connection::from_backend(backend);
                // SAFETY: the pointer is winit's wl_surface of the window on
                // that same display. It is alive until the window is
                // destroyed, which is after `Raiser::detach` as above.
                let id = unsafe {
                    ObjectId::from_ptr(WlSurface::interface(), window.surface.as_ptr().cast())
                };
                let surface = WlSurface::from_id(&connection, id.ok()?).ok()?;
                // Its own queue, so winit's events stay winit's.
                let (globals, queue) = registry_queue_init::<Ignore>(&connection).ok()?;
                let activation = globals.bind(&queue.handle(), 1..=1, ()).ok()?;
                connection.flush().ok()?;
                Some(Self::Wayland(Wayland {
                    connection,
                    activation,
                    surface,
                }))
            }
            (_, RawWindowHandle::Xlib(window)) => u32::try_from(window.window).ok().map(Self::X11),
            (_, RawWindowHandle::Xcb(window)) => Some(Self::X11(window.window.get())),
            _ => None,
        }
    }

    pub fn raise(&mut self, activation: &Activation) -> Result<(), String> {
        match self {
            Self::Wayland(window) => {
                if let Some(token) = &activation.wayland {
                    window.activation.activate(token.clone(), &window.surface);
                    window.connection.flush().map_err(|e| e.to_string())?;
                }
                Ok(())
            }
            Self::X11(window) => match &activation.x11 {
                Some(id) => raise_x11(*window, id).map_err(|e| e.to_string()),
                None => Ok(()),
            },
        }
    }

    pub fn is_wayland(&self) -> bool {
        matches!(self, Self::Wayland(_))
    }
}

impl Drop for Wayland {
    fn drop(&mut self) {
        self.activation.destroy();
        let _ = self.connection.flush();
    }
}

/// Nothing here has events that matter.
struct Ignore;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Ignore {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(Ignore: ignore XdgActivationV1);

/// Asks the window manager for the focus with the time of the user's click,
/// then ends the "starting" cursor that the launcher shows.
fn raise_x11(window: u32, id: &str) -> Result<(), Box<dyn std::error::Error>> {
    let (connection, screen) = x11rb::connect(None)?;
    let root = connection
        .setup()
        .roots
        .get(screen)
        .ok_or("no X11 screen")?
        .root;
    let atom = |name: &str| -> Result<u32, Box<dyn std::error::Error>> {
        Ok(connection
            .intern_atom(false, name.as_bytes())?
            .reply()?
            .atom)
    };
    // 1: an application asks, not a pager.
    let data = [1, click_time(id).unwrap_or(0), 0, 0, 0];
    let active = ClientMessageEvent::new(32, window, atom("_NET_ACTIVE_WINDOW")?, data);
    let managers = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    connection.send_event(false, root, managers, active)?;

    // The messages need a window of the sender's own.
    let sender = connection.generate_id()?;
    let aux = CreateWindowAux::new().override_redirect(1);
    let copy = x11rb::COPY_FROM_PARENT;
    let class = WindowClass::INPUT_ONLY;
    connection.create_window(0, sender, root, -1, -1, 1, 1, 0, class, copy, &aux)?;
    let (mut kind, more) = (atom("_NET_STARTUP_INFO_BEGIN")?, atom("_NET_STARTUP_INFO")?);
    for part in removal(id).chunks(20) {
        let mut data = [0u8; 20];
        for (to, from) in data.iter_mut().zip(part) {
            *to = *from;
        }
        let message = ClientMessageEvent::new(8, sender, kind, data);
        connection.send_event(false, root, EventMask::PROPERTY_CHANGE, message)?;
        kind = more;
    }
    connection.destroy_window(sender)?;
    connection.sync()?;
    Ok(())
}

/// The X server's time of the click, at the end of a startup ID.
fn click_time(id: &str) -> Option<u32> {
    id.rsplit_once("_TIME")?.1.parse().ok()
}

/// The text that says the program has started, with its closing NUL.
fn removal(id: &str) -> Vec<u8> {
    let mut text = b"remove: ID=\"".to_vec();
    for b in id.bytes() {
        if matches!(b, b'"' | b'\\') {
            text.push(b'\\');
        }
        text.push(b);
    }
    text.extend(b"\"\0");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_of_the_click_is_at_the_end() {
        assert_eq!(click_time("kwin-1-2_TIME98765"), Some(98765));
        assert_eq!(click_time("a_TIME1_TIME2"), Some(2));
        for none in [
            "",
            "x",
            "x_TIME",
            "x_TIME-1",
            "x_TIME99999999999",
            "x_TIME1 ",
        ] {
            assert_eq!(click_time(none), None, "{none}");
        }
    }

    #[test]
    fn the_end_of_a_start_is_quoted() {
        assert_eq!(removal(r#"a "b\"#), b"remove: ID=\"a \\\"b\\\\\"\0");
    }
}
