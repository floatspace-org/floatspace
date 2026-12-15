use crate::mks;
use adw::prelude::*;
use floatspace_core::{paths::Paths, vm::VmConfig};
use gtk::{gdk, gio, glib};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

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

/// The guest image (the `paintable` of libmks' MksDisplayPicture) below `widget`.
fn picture(widget: &gtk::Widget) -> Option<gtk::Widget> {
    if widget.type_().name() == "MksDisplayPicture" {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        if let Some(p) = picture(&c) {
            return Some(p);
        }
        child = c.next_sibling();
    }
    None
}

/// With VRR (adaptive sync) the panel only refreshes early when a client commits new content. Guest frames arrive
/// unsynchronised to the host, so whenever one lands just after a refresh opportunity the panel waits for its
/// maximum frame time (~16 ms on a 165 Hz monitor): visible judder. While the guest produces frames, commit a 1 px
/// change every frame-clock cycle so the panel keeps refreshing at full rate (measured: ~90 → 164 frames/s).
fn with_keepalive(display: &gtk::Widget) -> gtk::Overlay {
    let dot = gtk::DrawingArea::builder()
        .width_request(1)
        .height_request(1)
        .halign(gtk::Align::End)
        .valign(gtk::Align::End)
        .can_target(false)
        .build();
    let flip = Rc::new(Cell::new(false));
    let f = flip.clone();
    dot.set_draw_func(move |_, cr, _, _| {
        cr.set_source_rgba(0., 0., 0., if f.get() { 1. / 255. } else { 0. });
        let _ = cr.paint();
    });
    let last_frame = Rc::new(Cell::new(0i64));
    let ticking = Rc::new(Cell::new(false));
    let start = {
        let (dot, last_frame, ticking) = (dot.clone(), last_frame.clone(), ticking.clone());
        move || {
            last_frame.set(glib::monotonic_time());
            if ticking.replace(true) {
                return;
            }
            let (flip, last_frame, ticking) = (flip.clone(), last_frame.clone(), ticking.clone());
            dot.add_tick_callback(move |dot, _| {
                if glib::monotonic_time() - last_frame.get() > 250_000 {
                    ticking.set(false);
                    return glib::ControlFlow::Break;
                }
                flip.set(!flip.get());
                dot.queue_draw();
                glib::ControlFlow::Continue
            });
        }
    };
    if let Some(pic) = picture(display) {
        let hook = move |pic: &gtk::Widget| {
            if let Some(p) = pic.property::<Option<gdk::Paintable>>("paintable") {
                let start = start.clone();
                p.connect_invalidate_contents(move |_| start());
            }
        };
        hook(&pic);
        pic.connect_notify_local(Some("paintable"), move |pic, _| hook(pic));
    }
    let overlay = gtk::Overlay::builder().child(display).build();
    overlay.add_overlay(&dot);
    overlay
}

fn attach(
    view: &adw::ToolbarView,
    win: glib::WeakRef<adw::ApplicationWindow>,
    sock: PathBuf,
    auto_resize: bool,
) {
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
                if let Some(picture) = picture(&display) {
                    mks::forward_motion_history(&picture);
                    if let Some(w) = win.upgrade() {
                        mks::release_keys_on_focus_loss(&picture, &w);
                    }
                    // libmks' picture is focusable but never takes the focus itself: with other focusable
                    // widgets in the window (header buttons) the keys went to those. Take it now and on clicks.
                    let click = gtk::GestureClick::new();
                    click.set_propagation_phase(gtk::PropagationPhase::Capture);
                    click.connect_pressed(|g, _, _, _| {
                        if let Some(w) = g.widget() {
                            w.grab_focus();
                        }
                    });
                    picture.add_controller(click);
                    let p = picture.clone();
                    glib::idle_add_local_once(move || {
                        p.grab_focus();
                    });
                }
                let display: gtk::Widget = with_keepalive(&display).upcast();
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
                attach(&view, win.downgrade(), sock, auto_resize);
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
    for b in [kb.upcast_ref::<gtk::Widget>(), fullscreen.upcast_ref(), menu_btn.upcast_ref()] {
        b.set_focus_on_click(false); // keep the keyboard focus on the guest display
    }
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
    let (paths, v2, w2, s2, vm2) = (
        paths.clone(),
        view.clone(),
        win.downgrade(),
        sock.clone(),
        vm.clone(),
    );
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
                attach(&v2, w2.clone(), s2.clone(), vm.auto_resize);
            })
            .build(),
    ]);
    app.set_accels_for_action("win.fullscreen", &["F11"]);
    let v = view.clone();
    win.connect_fullscreened_notify(move |w| v.set_reveal_top_bars(!w.is_fullscreen()));
    attach(&view, win.downgrade(), sock, auto_resize);
    win.present();
}
