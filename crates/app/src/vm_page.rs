use crate::diagnostics::{err_dialog, fix_dialog};
use adw::prelude::*;
use std::{cell::Cell, cell::RefCell, rc::Rc};
use winfloat_core::session::{self, VmState, LOCAL_IMAGE};
use winfloat_core::vm::{GraphicsMode, VmConfig};
use winfloat_core::{guest_tools, host, paths::Paths};
#[rustfmt::skip]
fn state_label(s: VmState) -> &'static str { ["Stopped", "Starting…", "Running", "Paused", "Shutting down", "Not responding"][s as usize] }
fn button(label: &str, class: Option<&str>) -> gtk::Button {
    let b = gtk::Button::with_label(label);
    if let Some(class) = class {
        b.add_css_class(class);
    }
    b.set_sensitive(false);
    b
}
#[derive(Clone)]
struct Ctx {
    state_row: adw::ActionRow,
    buttons: [gtk::Button; 5],
    banner: adw::Banner,
    spinner: gtk::Spinner,
    busy: Rc<Cell<bool>>,
    paths: Paths,
    vm: Rc<RefCell<VmConfig>>,
}
impl Ctx {
    fn apply(&self, state: VmState, busy: bool) {
        let state = if busy { VmState::Starting } else { state };
        self.state_row.set_subtitle(state_label(state));
        self.buttons[0].set_sensitive(!busy && state == VmState::Stopped);
        self.buttons[1].set_sensitive(!busy && state == VmState::Running);
        self.buttons[2].set_sensitive(!busy && matches!(state, VmState::Running | VmState::Paused));
        self.buttons[3].set_sensitive(!busy && state != VmState::Stopped);
        let show = &self.buttons[4];
        show.set_sensitive(!busy && matches!(state, VmState::Running | VmState::Paused));
        if state == VmState::Running {
            show.add_css_class("suggested-action");
        } else {
            show.remove_css_class("suggested-action");
        }
        self.buttons[2].set_label(["Pause", "Resume"][(state == VmState::Paused) as usize]);
        self.banner.set_revealed(state == VmState::NotResponding);
        self.spinner
            .set_spinning(busy || state == VmState::Starting);
    }
}
fn refresh(ctx: &Ctx) {
    let ctx = ctx.clone();
    gtk::glib::spawn_future_local(async move {
        let (paths, vm) = (ctx.paths.clone(), ctx.vm.borrow().clone());
        if let Ok(state) = gtk::gio::spawn_blocking(move || session::state(&paths, &vm)).await {
            ctx.apply(state, ctx.busy.get());
        }
    });
}
#[rustfmt::skip]
fn run_op<F>(page: &adw::NavigationPage, ctx: &Ctx, is_start: bool, f: F) where F: FnOnce(Paths, VmConfig) -> anyhow::Result<()> + Send + 'static {
    ctx.busy.set(is_start);
    is_start.then(|| ctx.apply(VmState::Starting, true));
    let (ctx, page) = (ctx.clone(), page.clone());
    gtk::glib::spawn_future_local(async move {
        let (paths, vm) = (ctx.paths.clone(), ctx.vm.borrow().clone());
        let res = gtk::gio::spawn_blocking(move || f(paths, vm)).await;
        let res = res.map_err(|e| anyhow::anyhow!("{e:?}")).and_then(|r| r);
        match res {
            Ok(()) if is_start => crate::display::open(&ctx.paths, &ctx.vm.borrow()),
            Ok(()) => {}
            Err(err) => err_dialog(&page, &err),
        }
        ctx.busy.set(false);
        refresh(&ctx);
    });
}
fn start_clicked(page: &adw::NavigationPage, ctx: &Ctx) {
    let start = |p: &adw::NavigationPage, c: &Ctx| {
        run_op(p, c, true, |p, v| session::start(&p, &v, LOCAL_IMAGE))
    };
    if ctx.vm.borrow().graphics != GraphicsMode::Neptune {
        return start(page, ctx);
    }
    ctx.busy.set(true);
    ctx.apply(VmState::Starting, true);
    let (page, ctx) = (page.clone(), ctx.clone());
    gtk::glib::spawn_future_local(async move {
        let res = gtk::gio::spawn_blocking(|| host::udmabuf_usable(LOCAL_IMAGE)).await;
        if !matches!(res, Ok(Some(false))) {
            return start(&page, &ctx);
        }
        ctx.busy.set(false);
        ctx.apply(VmState::Stopped, false);
        let body = "SELinux blocks containers from /dev/udmabuf, so this Neptune VM will show a black screen.";
        let d = adw::AlertDialog::new(Some("Accelerated graphics will not work"), Some(body));
        d.add_response("cancel", "Cancel");
        d.add_response("basic", "Start Anyway");
        d.add_response("fix", "Fix…");
        d.set_response_appearance("fix", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("fix"));
        d.present(Some(&page));
        d.connect_response(None, move |_, id| {
            if id == "basic" {
                start(&page, &ctx);
            } else if id == "fix" {
                let (p, c) = (page.clone(), ctx.clone());
                fix_dialog(&page, move |ok| {
                    if ok {
                        start(&p, &c);
                    }
                });
            }
        });
    });
}

fn guest_dialog(parent: &impl IsA<gtk::Widget>, running: bool) {
    let body = format!(
        "1. In Windows, open File Explorer → the \"UTM\" CD drive → run the guest tools installer.\n\
         2. IMPORTANT: tick \"Experimental GPU acceleration\" (it is off by default).\n\
         3. Finish the installer, then SHUT DOWN Windows (do not restart).\n\
         4. Start the VM again here.{}",
        if running { "\n\nShut down and start the VM again to insert the disc." } else { "" }
    );
    let d = adw::AlertDialog::new(Some("Install the GPU driver in Windows"), Some(&body));
    d.set_can_close(false);
    d.add_response("ok", "I understand (15)");
    d.set_response_enabled("ok", false);
    d.present(Some(parent));
    let (weak, mut left) = (d.downgrade(), 15u32);
    gtk::glib::timeout_add_seconds_local(1, move || {
        let Some(d) = weak.upgrade() else {
            return gtk::glib::ControlFlow::Break;
        };
        left -= 1;
        if left == 0 {
            d.set_response_label("ok", "I understand");
            d.set_response_enabled("ok", true);
            d.set_can_close(true);
            return gtk::glib::ControlFlow::Break;
        }
        d.set_response_label("ok", &format!("I understand ({left})"));
        gtk::glib::ControlFlow::Continue
    });
}
fn add_guest_group(page: adw::NavigationPage, prefs: &adw::PreferencesPage, ctx: Ctx) {
    let guest = adw::PreferencesGroup::new();
    guest.set_title("Guest Drivers");
    let row = adw::ActionRow::new();
    row.set_title("Install GPU drivers");
    row.set_subtitle("Attaches the guest tools disc and shows the steps");
    let spin = gtk::Spinner::new();
    let btn = gtk::Button::with_label("Install…");
    btn.set_valign(gtk::Align::Center);
    row.add_suffix(&spin);
    row.add_suffix(&btn);
    guest.add(&row);
    prefs.add(&guest);
    btn.connect_clicked(move |b| {
        b.set_sensitive(false);
        spin.start();
        let (page, ctx, b, spin) = (page.clone(), ctx.clone(), b.clone(), spin.clone());
        gtk::glib::spawn_future_local(async move {
            let (paths, cached) = (ctx.paths.clone(), ctx.vm.borrow().clone());
            // Reload: the display window may have changed settings (e.g. auto_resize) since this page was built.
            let mut vm = VmConfig::load(&paths.vm_dir(cached.uuid)).unwrap_or(cached);
            let res = gtk::gio::spawn_blocking(move || -> anyhow::Result<(VmConfig, bool)> {
                let iso = guest_tools::ensure(&paths, &guest_tools::pinned(LOCAL_IMAGE)?)?;
                if !vm.isos.contains(&iso) {
                    vm.isos.push(iso);
                    vm.save(&paths)?;
                }
                Ok((vm.clone(), session::state(&paths, &vm) != VmState::Stopped))
            })
            .await;
            spin.stop();
            b.set_sensitive(true);
            match res.map_err(|e| anyhow::anyhow!("{e:?}")).and_then(|r| r) {
                Ok((vm, running)) => {
                    *ctx.vm.borrow_mut() = vm;
                    guest_dialog(&page, running);
                }
                Err(err) => err_dialog(&page, &err),
            }
        });
    });
}
fn force_off(page: &adw::NavigationPage, ctx: &Ctx) {
    let d = adw::AlertDialog::new(None, None);
    d.set_heading(Some("Force off this VM?"));
    d.set_body("Unsaved data in Windows will be lost.");
    d.add_response("cancel", "Cancel");
    d.add_response("force", "Force Off");
    d.set_response_appearance("force", adw::ResponseAppearance::Destructive);
    d.present(Some(page));
    let (ctx, page) = (ctx.clone(), page.clone());
    d.connect_response(None, move |_, id| {
        if id == "force" {
            run_op(&page, &ctx, false, |p, v| session::force_off(&p, &v));
        }
    });
}
pub fn build(paths: &Paths, vm: &VmConfig) -> adw::NavigationPage {
    let banner = adw::Banner::new("The virtual machine is not responding");
    banner.set_button_label(Some("Force Off"));
    let prefs = adw::PreferencesPage::new();
    prefs.set_banner(Some(&banner));
    let status = adw::PreferencesGroup::new();
    status.set_title("Status");
    let config = adw::PreferencesGroup::new();
    config.set_title("Configuration");
    prefs.add(&status);
    prefs.add(&config);
    let state_row = adw::ActionRow::new();
    state_row.set_title("State");
    state_row.set_subtitle("Stopped");
    let spinner = gtk::Spinner::new();
    state_row.add_suffix(&spinner);
    status.add(&state_row);
    #[rustfmt::skip]
    let buttons = [button("Start", Some("suggested-action")), button("Shut Down", None), button("Pause", None), button("Force Off", Some("destructive-action")), button("Show Display", None)];
    let box_ = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    for btn in &buttons {
        box_.append(btn);
    }
    box_.set_margin_start(12);
    box_.set_margin_end(12);
    box_.set_margin_top(12);
    box_.set_margin_bottom(12);
    status.add(&box_);
    let mut media = String::new();
    for p in &vm.isos {
        media.push_str(if media.is_empty() { "" } else { ", " });
        media.push_str(&p.file_name().unwrap_or_default().to_string_lossy());
    }
    media = if media.is_empty() {
        "None".to_owned()
    } else {
        media
    };
    #[rustfmt::skip]
    let gfx = if vm.graphics == GraphicsMode::Neptune { "Neptune accelerated" } else { "Basic" };
    #[rustfmt::skip]
    let rows = [("Operating system", vm.os.clone()), ("vCPUs", vm.cpus.to_string()), ("Memory (GiB)", (vm.memory_mib / 1024).to_string()), ("Disk (GiB)", vm.disk_gib.to_string()), ("Graphics", gfx.to_owned()), ("Resolution", format!("{}×{} @ {} Hz", vm.width, vm.height, vm.refresh_hz)), ("Installation media", media)];
    for (title, value) in rows {
        let r = adw::ActionRow::new();
        r.set_title(title);
        r.set_subtitle(&value);
        config.add(&r);
    }
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&prefs));
    let page = adw::NavigationPage::new(&toolbar, &vm.name);
    #[rustfmt::skip]
    let ctx = Ctx { state_row, buttons, banner, spinner, busy: Rc::new(Cell::new(false)), paths: paths.clone(), vm: Rc::new(RefCell::new(vm.clone())) };
    if vm.graphics == GraphicsMode::Neptune {
        add_guest_group(page.clone(), &prefs, ctx.clone());
    }
    let (c, p) = (ctx.clone(), page.clone());
    ctx.buttons[0].connect_clicked(move |_| start_clicked(&p, &c));
    let (c, p) = (ctx.clone(), page.clone());
    ctx.buttons[1]
        .connect_clicked(move |_| run_op(&p, &c, false, |p, v| session::shutdown(&p, &v)));
    let (c, p) = (ctx.clone(), page.clone());
    let pause = ctx.buttons[2].clone();
    pause.clone().connect_clicked(move |_| {
        let resume = pause.label().as_deref() == Some("Resume");
        let op = if resume {
            session::resume
        } else {
            session::pause
        };
        run_op(&p, &c, false, move |p, v| op(&p, &v));
    });
    let (c, p) = (ctx.clone(), page.clone());
    ctx.buttons[3].connect_clicked(move |_| force_off(&p, &c));
    let c = ctx.clone();
    ctx.buttons[4].connect_clicked(move |_| crate::display::open(&c.paths, &c.vm.borrow()));
    let (c, p) = (ctx.clone(), page.clone());
    ctx.banner
        .connect_button_clicked(move |_| force_off(&p, &c));
    refresh(&ctx);
    let weak = page.downgrade();
    gtk::glib::timeout_add_seconds_local(2, move || {
        if !weak.upgrade().is_some_and(|p| p.is_mapped()) {
            return gtk::glib::ControlFlow::Break;
        }
        refresh(&ctx);
        gtk::glib::ControlFlow::Continue
    });
    page
}
