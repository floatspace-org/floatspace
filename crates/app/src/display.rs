use crate::mks;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::{cell::RefCell, path::PathBuf, rc::Rc};
use winfloat_core::{paths::Paths, vm::VmConfig};

fn toplevel(win: &glib::WeakRef<adw::ApplicationWindow>) -> Option<gdk::Toplevel> {
    win.upgrade()
        .and_then(|w| w.surface())
        .and_downcast::<gdk::Toplevel>()
}

fn status(title: &str, description: &str) -> adw::StatusPage {
    let page = adw::StatusPage::new();
    page.set_icon_name(Some("video-display-symbolic"));
    page.set_title(title);
    page.set_description(Some(description));
    page
}

fn attach(view: &adw::ToolbarView, sock: PathBuf, auto_resize: bool) {
    let spinner: gtk::Widget = adw::Spinner::new().upcast();
    view.set_content(Some(&spinner));
    let view = view.clone();
    glib::spawn_future_local(async move {
        let res = mks::connect(&sock, auto_resize).await;
        if view.content().as_ref() != Some(&spinner) {
            return;
        }
        match res {
            Ok((display, conn)) => {
                let weak = glib::SendWeakRef::from(view.downgrade());
                let disp = glib::SendWeakRef::from(display.downgrade());
                conn.connect_closed(move |_, _, _| {
                    if let (Some(v), Some(d)) = (weak.upgrade(), disp.upgrade()) {
                        if v.content().as_ref() == Some(&d) {
                            v.set_content(Some(&status("The virtual machine is off", "")));
                        }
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
        if let Ok(win) = win.downcast::<adw::ApplicationWindow>() {
            let auto_resize = win
                .lookup_action("auto-resize")
                .and_then(|a| a.state()?.get::<bool>())
                .unwrap_or(vm.auto_resize);
            if let Some(view) = win
                .content()
                .and_downcast::<adw::ToolbarView>()
                .filter(|v| v.content().is_some_and(|c| c.is::<adw::StatusPage>()))
            {
                attach(&view, sock, auto_resize);
            }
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
    let kb = gtk::ToggleButton::new();
    kb.set_icon_name("input-keyboard-symbolic");
    kb.set_tooltip_text(Some(
        "Send keyboard shortcuts to the VM (Ctrl+Alt+G releases)",
    ));
    let menu = gio::Menu::new();
    menu.append(
        Some("Resize Windows to fit the window"),
        Some("win.auto-resize"),
    );
    let menu_btn = gtk::MenuButton::new();
    menu_btn.set_icon_name("open-menu-symbolic");
    menu_btn.set_menu_model(Some(&menu));
    let header = adw::HeaderBar::new();
    header.pack_end(&menu_btn);
    header.pack_end(&fullscreen);
    header.pack_end(&kb);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    win.set_content(Some(&view));
    let w = win.downgrade();
    kb.connect_toggled(move |b| {
        if let Some(top) = toplevel(&w) {
            if b.is_active() {
                top.inhibit_system_shortcuts(gdk::Event::NONE);
            } else {
                top.restore_system_shortcuts();
            }
        }
    });
    let ctrl = gtk::EventControllerLegacy::new();
    ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (kb2, w2) = (kb.clone(), win.downgrade());
    ctrl.connect_event(move |_, ev| {
        if ev.event_type() == gdk::EventType::ButtonPress && !kb2.is_active() {
            let (kb3, w3) = (kb2.clone(), w2.clone());
            glib::idle_add_local_once(move || {
                if let Some(top) = (!kb3.is_active()).then(|| toplevel(&w3)).flatten() {
                    top.restore_system_shortcuts();
                }
            });
        }
        glib::Propagation::Proceed
    });
    view.add_controller(ctrl);
    let vm = Rc::new(RefCell::new(
        VmConfig::load(&paths.vm_dir(vm.uuid)).unwrap_or_else(|_| vm.clone()),
    ));
    let auto_resize = vm.borrow().auto_resize;
    let (paths, v2, s2, vm2) = (paths.clone(), view.clone(), sock.clone(), vm.clone());
    win.add_action_entries([
        gio::ActionEntry::builder("fullscreen")
            .activate(|w: &adw::ApplicationWindow, _, _| w.set_fullscreened(!w.is_fullscreen()))
            .build(),
        gio::ActionEntry::builder("auto-resize")
            .state(auto_resize.into())
            .activate(move |_, action, _| {
                let mut vm = vm2.borrow_mut();
                vm.auto_resize = !vm.auto_resize;
                action.set_state(&vm.auto_resize.into());
                if let Err(e) = vm.save(&paths) {
                    eprintln!("save vm config: {e:#}");
                }
                attach(&v2, s2.clone(), vm.auto_resize);
            })
            .build(),
    ]);
    app.set_accels_for_action("win.fullscreen", &["F11"]);
    let v = view.clone();
    win.connect_fullscreened_notify(move |w| v.set_reveal_top_bars(!w.is_fullscreen()));
    attach(&view, sock, auto_resize);
    win.present();
}
