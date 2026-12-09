//! Minimal libmks bindings: a `MksDisplay` widget fed by a QEMU D-Bus display socket.
use gtk::glib::{self, ffi::gpointer, gobject_ffi::GObject, translate::*};
use gtk::{ffi::GtkWidget, gdk, gio, graphene, prelude::*};
use std::{path::Path, ptr};

#[link(name = "mks-1")]
extern "C" {
    fn mks_session_new_for_connection(
        conn: *mut gio::ffi::GDBusConnection,
        io_priority: i32,
        cancellable: *mut gio::ffi::GCancellable,
        callback: gio::ffi::GAsyncReadyCallback,
        user_data: gpointer,
    );
    // (transfer full)
    fn mks_session_new_for_connection_finish(
        result: *mut gio::ffi::GAsyncResult,
        error: *mut *mut glib::ffi::GError,
    ) -> *mut GObject;
    // (transfer full, nullable)
    fn mks_session_ref_screen(session: *mut GObject) -> *mut GObject;
    // (transfer none, floating)
    fn mks_display_new() -> *mut GtkWidget;
    fn mks_display_set_screen(display: *mut GtkWidget, screen: *mut GObject);
    fn mks_display_set_auto_resize(display: *mut GtkWidget, auto_resize: glib::ffi::gboolean);
    fn mks_mouse_get_is_absolute(mouse: *mut GObject) -> glib::ffi::gboolean;
    fn mks_mouse_move_to(
        mouse: *mut GObject,
        x: u32,
        y: u32,
        cancellable: *mut gio::ffi::GCancellable,
        callback: gio::ffi::GAsyncReadyCallback,
        user_data: gpointer,
    );
}

/// GTK merges pointer motion into one event per frame and libmks forwards only that position, so
/// the guest gets ~165 positions/s whose timing drifts against its own vblank: some guest frames
/// see no new position, the next two (uneven window movement). Also send the merged positions
/// (1000 Hz mice), so every guest frame gets a fresh one. `picture` is libmks' MksDisplayPicture.
pub fn forward_motion_history(picture: &gtk::Widget) {
    let ctrl = gtk::EventControllerLegacy::new();
    ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = picture.downgrade();
    ctrl.connect_event(move |_, event| {
        if let Some(picture) = weak.upgrade() {
            send_history(&picture, event);
        }
        glib::Propagation::Proceed // libmks still sends the newest position itself
    });
    picture.add_controller(ctrl);
}

/// Same mapping as mks_display_picture_event_get_guest_position().
fn send_history(picture: &gtk::Widget, event: &gdk::Event) -> Option<()> {
    let event = event.downcast_ref::<gdk::MotionEvent>()?;
    let mouse = picture.property::<Option<glib::Object>>("mouse")?;
    let image = picture.property::<Option<gdk::Paintable>>("paintable")?;
    if unsafe { mks_mouse_get_is_absolute(mouse.as_ptr()) } == 0 {
        return None;
    }
    let native = picture.native()?;
    let (tx, ty) = native.surface_transform();
    let (w, h) = (i64::from(picture.width()), i64::from(picture.height()));
    let (gw, gh) = (
        i64::from(image.intrinsic_width()),
        i64::from(image.intrinsic_height()),
    );
    if w <= 0 || h <= 0 {
        return None;
    }
    for coord in event.history() {
        let axes = coord.axes();
        let (x, y) = (
            axes[gdk::AxisUse::X.into_glib() as usize],
            axes[gdk::AxisUse::Y.into_glib() as usize],
        );
        let point = graphene::Point::new((x - tx) as f32, (y - ty) as f32);
        let Some(p) = native.compute_point(picture, &point) else {
            continue;
        };
        let x = (p.x() as i64 * gw / w).clamp(0, gw) as u32;
        let y = (p.y() as i64 * gh / h).clamp(0, gh) as u32;
        unsafe { mks_mouse_move_to(mouse.as_ptr(), x, y, ptr::null_mut(), None, ptr::null_mut()) };
    }
    Some(())
}

async fn new_session(conn: &gio::DBusConnection) -> Result<glib::Object, glib::Error> {
    unsafe extern "C" fn done(_: *mut GObject, res: *mut gio::ffi::GAsyncResult, data: gpointer) {
        let send =
            Box::from_raw(data as *mut gio::GioFutureResult<Result<glib::Object, glib::Error>>);
        let mut err = ptr::null_mut();
        let session = mks_session_new_for_connection_finish(res, &mut err);
        send.resolve(if err.is_null() {
            Ok(from_glib_full(session))
        } else {
            Err(from_glib_full(err))
        });
    }
    gio::GioFuture::new(conn, |conn, cancellable, send| unsafe {
        let data = Box::into_raw(Box::new(send)) as gpointer;
        let (c, k) = (conn.to_glib_none(), cancellable.to_glib_none());
        mks_session_new_for_connection(c.0, glib::ffi::G_PRIORITY_DEFAULT, k.0, Some(done), data);
    })
    .await
}

/// Connects to the D-Bus display socket; the widget owns the session, the connection is returned
/// so callers can watch its `closed` signal.
pub async fn connect(
    sock: &Path,
    auto_resize: bool,
) -> Result<(gtk::Widget, gio::DBusConnection), glib::Error> {
    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
        | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
    let addr = format!("unix:path={}", sock.display());
    let conn = gio::DBusConnection::for_address_future(&addr, flags, None).await?;
    conn.set_exit_on_close(false);
    let session = new_session(&conn).await?;
    unsafe {
        let screen = mks_session_ref_screen(session.as_ptr());
        if screen.is_null() {
            return Err(glib::Error::new(
                gio::IOErrorEnum::NotFound,
                "no screen exported",
            ));
        }
        let screen: glib::Object = from_glib_full(screen);
        let display = mks_display_new();
        mks_display_set_screen(display, screen.as_ptr());
        mks_display_set_auto_resize(display, auto_resize.into_glib());
        let widget: gtk::Widget = from_glib_none(display);
        widget.set_data("mks-session", session);
        Ok((widget, conn))
    }
}
