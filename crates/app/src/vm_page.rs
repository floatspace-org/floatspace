use crate::diagnostics::{err_dialog, fix_dialog};
use adw::prelude::*;
use std::{cell::Cell, rc::Rc};
use winfloat_core::host;
use winfloat_core::paths::Paths;
use winfloat_core::session::{self, VmState, LOCAL_IMAGE};
use winfloat_core::vm::{GraphicsMode, VmConfig};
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
    vm: VmConfig,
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
        let (paths, vm) = (ctx.paths.clone(), ctx.vm.clone());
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
        let (paths, vm) = (ctx.paths.clone(), ctx.vm.clone());
        let res = gtk::gio::spawn_blocking(move || f(paths, vm)).await;
        let res = res.map_err(|e| anyhow::anyhow!("{e:?}")).and_then(|r| r);
        match res {
            Ok(()) if is_start => crate::display::open(&ctx.paths, &ctx.vm),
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
    if ctx.vm.graphics != GraphicsMode::Neptune {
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
    let ctx = Ctx { state_row, buttons, banner, spinner, busy: Rc::new(Cell::new(false)), paths: paths.clone(), vm: vm.clone() };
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
    ctx.buttons[4].connect_clicked(move |_| crate::display::open(&c.paths, &c.vm));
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
