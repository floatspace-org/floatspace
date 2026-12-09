//! Minimal libmks bindings: a `MksDisplay` widget fed by a QEMU D-Bus display socket.
use gtk::glib::{self, ffi::gpointer, gobject_ffi::GObject, translate::*};
use gtk::{ffi::GtkWidget, gio, prelude::*};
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
