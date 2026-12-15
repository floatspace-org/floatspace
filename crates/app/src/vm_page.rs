use crate::diagnostics::{fix_dialog, show_error};
use adw::prelude::*;
use gtk::gio;
use std::{cell::Cell, cell::RefCell, rc::Rc};
use floatspace_core::session::{self, VmState, LOCAL_IMAGE};
use floatspace_core::vm::{GraphicsMode, VmConfig};
use floatspace_core::{guest_tools, host, paths::Paths};

pub(crate) fn state_label(s: VmState) -> &'static str {
    [
        "Off",
        "Starting…",
        "Running",
        "Paused",
        "Shutting down",
        "Not responding",
    ][s as usize]
}

pub(crate) fn os_label(os: &str) -> &str {
    match os {
        "win11" => "Windows 11",
        "win10" => "Windows 10",
        "windows" => "Windows",
        other => other,
    }
}

#[derive(Clone)]
struct Ctx {
    state_row: adw::ActionRow,
    banner: adw::Banner,
    spinner: gtk::Spinner,
    guest_spinner: gtk::Spinner,
    btns: [gtk::Button; 3],
    pause_menu: gio::Menu,
    actions: gio::SimpleActionGroup,
    busy: Rc<Cell<bool>>,
    installing: Rc<Cell<bool>>,
    last_paused: Rc<Cell<Option<bool>>>,
    paths: Paths,
    toast: adw::ToastOverlay,
    vm: Rc<RefCell<VmConfig>>,
}

impl Ctx {
    fn set_enabled(&self, name: &str, enabled: bool) {
        if let Some(a) = self
            .actions
            .lookup_action(name)
            .and_downcast::<gio::SimpleAction>()
        {
            a.set_enabled(enabled);
        }
    }

    fn run(&self, f: fn(&Paths, &VmConfig) -> anyhow::Result<()>) {
        let c = self.clone();
        let (paths, vm) = (c.paths.clone(), c.vm.borrow().clone());
        run_vm_op(
            &self.toast,
            paths,
            vm,
            false,
            move |p, v| f(&p, &v),
            move || refresh(&c),
        );
    }

    fn apply(&self, state: VmState, busy: bool) {
        let state = if busy { VmState::Starting } else { state };
        self.state_row.set_subtitle(state_label(state));
        self.set_enabled("start", !busy && state == VmState::Stopped);
        self.set_enabled("shutdown", !busy && state == VmState::Running);
        self.set_enabled("pause", !busy && state == VmState::Running);
        self.set_enabled("resume", !busy && state == VmState::Paused);
        self.set_enabled("force-off", !busy && state != VmState::Stopped);
        self.set_enabled(
            "display",
            !busy && matches!(state, VmState::Running | VmState::Paused),
        );
        let neptune = self.vm.borrow().graphics == GraphicsMode::Neptune;
        self.set_enabled("install-drivers", neptune && !self.installing.get());
        let show_start = matches!(state, VmState::Stopped | VmState::Starting);
        self.btns[0].set_visible(show_start);
        self.btns[1].set_visible(!show_start);
        self.btns[2].set_visible(!show_start);
        let paused = state == VmState::Paused;
        if self.last_paused.get() != Some(paused) {
            self.last_paused.set(Some(paused));
            self.pause_menu.remove_all();
            let item = if paused {
                ("Resume", "vm.resume")
            } else {
                ("Pause", "vm.pause")
            };
            self.pause_menu.append(Some(item.0), Some(item.1));
        }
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

pub(crate) fn run_vm_op(
    toast: &adw::ToastOverlay,
    paths: Paths,
    vm: VmConfig,
    is_start: bool,
    f: impl FnOnce(Paths, VmConfig) -> anyhow::Result<()> + Send + 'static,
    on_done: impl FnOnce() + 'static,
) {
    let toast = toast.clone();
    gtk::glib::spawn_future_local(async move {
        let (p, v) = (paths.clone(), vm.clone());
        let res = gtk::gio::spawn_blocking(move || f(p, v)).await;
        match res.map_err(|e| anyhow::anyhow!("{e:?}")).and_then(|r| r) {
            Ok(()) if is_start => crate::display::open(&paths, &vm),
            Ok(()) => {}
            Err(err) => show_error(&toast, &toast, &err),
        }
        on_done();
    });
}

pub(crate) fn start_vm(
    toast: &adw::ToastOverlay,
    paths: Paths,
    vm: VmConfig,
    on_busy: impl Fn(bool) + 'static,
) {
    let on_busy = Rc::new(on_busy);
    let launch = {
        let (toast, paths, vm, on_busy) = (toast.clone(), paths, vm.clone(), on_busy.clone());
        move || {
            on_busy(true);
            let cb = on_busy.clone();
            run_vm_op(
                &toast,
                paths.clone(),
                vm.clone(),
                true,
                |p, v| session::start(&p, &v, LOCAL_IMAGE),
                move || cb(false),
            );
        }
    };
    if vm.graphics != GraphicsMode::Neptune {
        return launch();
    }
    on_busy(true);
    let toast = toast.clone();
    gtk::glib::spawn_future_local(async move {
        if !matches!(
            gtk::gio::spawn_blocking(|| host::udmabuf_usable(LOCAL_IMAGE)).await,
            Ok(Some(false))
        ) {
            return launch();
        }
        on_busy(false);
        let d = adw::AlertDialog::new(
            Some("Accelerated graphics will not work"),
            Some("SELinux blocks containers from /dev/udmabuf, so this Neptune VM will show a black screen."),
        );
        d.add_responses(&[
            ("cancel", "Cancel"),
            ("basic", "Start Anyway"),
            ("fix", "Fix…"),
        ]);
        d.set_response_appearance("fix", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("fix"));
        d.present(Some(&toast));
        d.connect_response(None, move |_, id| {
            if id == "basic" {
                launch();
            } else if id == "fix" {
                let launch2 = launch.clone();
                fix_dialog(&toast, move |ok| {
                    if ok {
                        launch2();
                    }
                });
            }
        });
    });
}

fn guest_dialog(parent: &impl IsA<gtk::Widget>, running: bool) {
    let extra = if running {
        "\n\nShut down and start the VM again to insert the disc."
    } else {
        ""
    };
    let body = format!(
        "1. In Windows, open File Explorer → the \"UTM\" CD drive → run the guest tools installer.\n\
         2. IMPORTANT: tick \"Experimental GPU acceleration\" (it is off by default).\n\
         3. Finish the installer, then SHUT DOWN Windows (do not restart).\n\
         4. Start the VM again here.{extra}"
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

fn install_drivers(page: &adw::NavigationPage, ctx: &Ctx) {
    ctx.installing.set(true);
    ctx.set_enabled("install-drivers", false);
    ctx.guest_spinner.start();
    let (page, ctx) = (page.clone(), ctx.clone());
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
        ctx.guest_spinner.stop();
        ctx.installing.set(false);
        ctx.set_enabled("install-drivers", true);
        match res.map_err(|e| anyhow::anyhow!("{e:?}")).and_then(|r| r) {
            Ok((vm, running)) => {
                *ctx.vm.borrow_mut() = vm;
                guest_dialog(&page, running);
            }
            Err(err) => show_error(&page, &ctx.toast, &err),
        }
    });
}

fn force_off(page: &adw::NavigationPage, ctx: &Ctx) {
    let d = adw::AlertDialog::new(None, None);
    d.set_heading(Some("Force off this VM?"));
    d.set_body("Unsaved data in Windows will be lost.");
    d.add_responses(&[("cancel", "Cancel"), ("force", "Force Off")]);
    d.set_response_appearance("force", adw::ResponseAppearance::Destructive);
    d.present(Some(page));
    let ctx = ctx.clone();
    d.connect_response(None, move |_, id| {
        if id == "force" {
            ctx.run(session::force_off);
        }
    });
}

fn action_btn(label: Option<&str>, icon: Option<&str>, act: &str, suggested: bool) -> gtk::Button {
    let b = match (label, icon) {
        (Some(l), _) => gtk::Button::with_label(l),
        (_, Some(i)) => gtk::Button::from_icon_name(i),
        _ => gtk::Button::new(),
    };
    b.set_action_name(Some(act));
    if suggested {
        b.add_css_class("suggested-action");
    }
    b
}

pub fn build(paths: &Paths, vm: &VmConfig, toast: &adw::ToastOverlay) -> adw::NavigationPage {
    let banner = adw::Banner::new("The virtual machine is not responding");
    banner.set_button_label(Some("Force Off"));
    let prefs = adw::PreferencesPage::new();
    prefs.set_banner(Some(&banner));
    let status = adw::PreferencesGroup::new();
    status.set_title("Status");
    let state_row = adw::ActionRow::new();
    state_row.set_title("State");
    state_row.set_subtitle("Off");
    let spinner = gtk::Spinner::new();
    state_row.add_suffix(&spinner);
    status.add(&state_row);
    prefs.add(&status);
    let config = adw::PreferencesGroup::new();
    config.set_title("Configuration");
    prefs.add(&config);
    let names: Vec<_> = vm
        .isos
        .iter()
        .filter_map(|p| p.file_name())
        .map(|n| n.to_string_lossy())
        .collect();
    let media = if names.is_empty() {
        "None".into()
    } else {
        names.join(", ")
    };
    let gfx = if vm.graphics == GraphicsMode::Neptune {
        "Neptune accelerated"
    } else {
        "Basic"
    };
    for (title, value) in [
        ("Operating system", os_label(&vm.os).to_owned()),
        ("vCPUs", vm.cpus.to_string()),
        ("Memory (GiB)", (vm.memory_mib / 1024).to_string()),
        ("Disk (GiB)", vm.disk_gib.to_string()),
        ("Graphics", gfx.to_owned()),
        (
            "Resolution",
            format!("{}×{} @ {} Hz", vm.width, vm.height, vm.refresh_hz),
        ),
        ("Installation media", media),
    ] {
        let r = adw::ActionRow::new();
        r.set_title(title);
        r.set_subtitle(&value);
        r.add_css_class("property");
        config.add(&r);
    }
    let guest_spinner = gtk::Spinner::new();
    if vm.graphics == GraphicsMode::Neptune {
        let guest = adw::PreferencesGroup::new();
        guest.set_title("Guest Drivers");
        let row = adw::ActionRow::new();
        row.set_title("Install GPU drivers");
        row.set_subtitle("Attaches the guest tools disc and shows the steps");
        let btn = action_btn(Some("Install…"), None, "vm.install-drivers", false);
        btn.set_valign(gtk::Align::Center);
        row.add_suffix(&guest_spinner);
        row.add_suffix(&btn);
        guest.add(&row);
        prefs.add(&guest);
    }
    let start_btn = action_btn(Some("Start"), None, "vm.start", true);
    let display_btn = action_btn(Some("Show Display"), None, "vm.display", true);
    let shutdown_btn = action_btn(None, Some("system-shutdown-symbolic"), "vm.shutdown", false);
    shutdown_btn.set_tooltip_text(Some("Shut Down"));
    display_btn.set_visible(false);
    shutdown_btn.set_visible(false);
    let pause_menu = gio::Menu::new();
    let other_menu = gio::Menu::new();
    other_menu.append(Some("Force Off…"), Some("vm.force-off"));
    other_menu.append(Some("Install Guest Drivers…"), Some("vm.install-drivers"));
    let more_menu = gio::Menu::new();
    more_menu.append_section(None, &pause_menu);
    more_menu.append_section(None, &other_menu);
    let more_btn = gtk::MenuButton::new();
    more_btn.set_icon_name("view-more-symbolic");
    more_btn.set_menu_model(Some(&more_menu));
    more_btn.set_tooltip_text(Some("More Actions"));
    let header = adw::HeaderBar::new();
    header.pack_end(&more_btn);
    header.pack_end(&shutdown_btn);
    header.pack_end(&display_btn);
    header.pack_end(&start_btn);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&prefs));
    let page = adw::NavigationPage::new(&toolbar, &vm.name);
    let actions = gio::SimpleActionGroup::new();
    page.insert_action_group("vm", Some(&actions));
    let ctx = Ctx {
        state_row,
        banner,
        spinner,
        guest_spinner,
        btns: [start_btn, display_btn, shutdown_btn],
        pause_menu,
        actions: actions.clone(),
        busy: Rc::new(Cell::new(false)),
        installing: Rc::new(Cell::new(false)),
        last_paused: Rc::new(Cell::new(None)),
        paths: paths.clone(),
        toast: toast.clone(),
        vm: Rc::new(RefCell::new(vm.clone())),
    };
    let reg = |name: &str, f: Box<dyn Fn()>| {
        let a = gio::SimpleAction::new(name, None);
        a.set_enabled(false);
        a.connect_activate(move |_, _| f());
        actions.add_action(&a);
    };
    type VmOp = fn(&Paths, &VmConfig) -> anyhow::Result<()>;
    for (name, op) in [
        ("shutdown", session::shutdown as VmOp),
        ("pause", session::pause),
        ("resume", session::resume),
    ] {
        let c = ctx.clone();
        reg(name, Box::new(move || c.run(op)));
    }
    let c = ctx.clone();
    reg(
        "start",
        Box::new(move || {
            let (c2, vm) = (c.clone(), c.vm.borrow().clone());
            start_vm(&c.toast, c.paths.clone(), vm, move |b| {
                c2.busy.set(b);
                if b {
                    c2.apply(VmState::Starting, true);
                } else {
                    refresh(&c2);
                }
            });
        }),
    );
    let (p, c) = (page.clone(), ctx.clone());
    reg("force-off", Box::new(move || force_off(&p, &c)));
    let (p, c) = (page.clone(), ctx.clone());
    reg("install-drivers", Box::new(move || install_drivers(&p, &c)));
    let c = ctx.clone();
    reg(
        "display",
        Box::new(move || crate::display::open(&c.paths, &c.vm.borrow())),
    );
    let (p, c) = (page.clone(), ctx.clone());
    ctx.banner
        .connect_button_clicked(move |_| force_off(&p, &c));
    ctx.apply(VmState::Stopped, false);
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
