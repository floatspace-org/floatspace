use crate::mks;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::path::PathBuf;
use winfloat_core::{paths::Paths, vm::VmConfig};

fn status(title: &str, description: &str) -> adw::StatusPage {
    let page = adw::StatusPage::new();
    page.set_icon_name(Some("video-display-symbolic"));
    page.set_title(title);
    page.set_description(Some(description));
    page
}

fn attach(view: &adw::ToolbarView, sock: PathBuf) {
    view.set_content(Some(&adw::Spinner::new()));
    let view = view.clone();
    glib::spawn_future_local(async move {
        match mks::connect(&sock).await {
            Ok((display, conn)) => {
                let weak = glib::SendWeakRef::from(view.downgrade());
                conn.connect_closed(move |_, _, _| {
                    if let Some(view) = weak.upgrade() {
                        view.set_content(Some(&status("The virtual machine is off", "")));
                    }
                });
                view.set_content(Some(&display));
            }
            Err(e) => view.set_content(Some(&status("Display not available", e.message()))),
        }
    });
}

/// Opens the display window of `vm`, or re-presents it (reconnecting if it lost its display).
pub fn open(paths: &Paths, vm: &VmConfig) {
    let Some(app) = gio::Application::default().and_downcast::<gtk::Application>() else {
        return;
    };
    let id = vm.uuid.to_string();
    let sock = paths.vm_run_dir(vm.uuid).join("dbus.sock");
    if let Some(win) = app.windows().into_iter().find(|w| w.widget_name() == id) {
        win.present();
        let view = win.downcast::<adw::ApplicationWindow>().ok();
        let view = view.and_then(|w| w.content()?.downcast::<adw::ToolbarView>().ok());
        if let Some(view) = view.filter(|v| v.content().is_some_and(|c| c.is::<adw::StatusPage>()))
        {
            attach(&view, sock);
        }
        return;
    }
    let (mw, mh) = gdk::Display::default()
        .and_then(|d| d.monitors().item(0))
        .and_downcast::<gdk::Monitor>()
        .map_or((1920, 1080), |m| {
            (m.geometry().width(), m.geometry().height())
        });
    let fit = |m: i32, v: u32| 0.8 * f64::from(m) / f64::from(v);
    let scale = fit(mw, vm.width).min(fit(mh, vm.height)).min(1.0);
    let size = |v: u32| (f64::from(v) * scale) as i32;
    let win = adw::ApplicationWindow::builder()
        .application(&app)
        .title(&vm.name)
        .name(&id)
        .default_width(size(vm.width))
        .default_height(size(vm.height))
        .build();
    let fullscreen = gtk::Button::from_icon_name("view-fullscreen-symbolic");
    fullscreen.set_tooltip_text(Some("Fullscreen (F11)"));
    fullscreen.set_action_name(Some("win.fullscreen"));
    let header = adw::HeaderBar::new();
    header.pack_end(&fullscreen);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    win.set_content(Some(&view));
    win.add_action_entries([gio::ActionEntry::builder("fullscreen")
        .activate(|w: &adw::ApplicationWindow, _, _| w.set_fullscreened(!w.is_fullscreen()))
        .build()]);
    app.set_accels_for_action("win.fullscreen", &["F11"]);
    let v = view.clone();
    win.connect_fullscreened_notify(move |w| v.set_reveal_top_bars(!w.is_fullscreen()));
    attach(&view, sock);
    win.present();
}
