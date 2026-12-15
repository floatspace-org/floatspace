use crate::diagnostics::{fix_dialog, show_error};
use adw::prelude::*;
use floatspace_core::session::{self, VmState, LOCAL_IMAGE};
use floatspace_core::vm::{GraphicsMode, VmConfig};
use floatspace_core::{guest_tools, host, macos, paths::Paths};
use gtk::gio;
use std::{cell::Cell, cell::RefCell, rc::Rc};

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
        other => macos::VERSIONS
            .iter()
            .find(|version| version.os == other)
            .map_or(other, |version| version.title),
    }
}

struct MacosMedia {
    installer: adw::Banner,
    files: adw::Banner,
    copy: adw::ActionRow,
    spinner: gtk::Spinner,
    busy: Cell<bool>,
}

impl MacosMedia {
    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.spinner.set_spinning(busy);
        self.installer.set_sensitive(!busy);
        self.files.set_sensitive(!busy);
        self.copy.set_sensitive(!busy && !self.files.is_revealed());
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
    actions: gtk::glib::WeakRef<gio::SimpleActionGroup>,
    busy: Rc<Cell<bool>>,
    installing: Rc<Cell<bool>>,
    last_paused: Rc<Cell<Option<bool>>>,
    paths: Paths,
    toast: adw::ToastOverlay,
    vm: Rc<RefCell<VmConfig>>,
    media: Option<Rc<MacosMedia>>,
}

impl Ctx {
    fn set_enabled(&self, name: &str, enabled: bool) {
        if let Some(a) = self
            .actions
            .upgrade()
            .and_then(|actions| actions.lookup_action(name))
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
        let neptune = self.media.is_none() && self.vm.borrow().graphics == GraphicsMode::Neptune;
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
        if let Ok((state, media)) = gio::spawn_blocking(move || {
            let state = session::state(&paths, &vm);
            let media = vm.is_macos().then(|| {
                (
                    macos::installer_attached(&paths, &vm),
                    macos::files_attached(&paths, &vm),
                )
            });
            (state, media)
        })
        .await
        {
            ctx.apply(state, ctx.busy.get());
            if let (Some(media), Some((installer, files))) = (&ctx.media, media) {
                media
                    .copy
                    .set_visible(state == VmState::Running && !ctx.busy.get());
                if !media.busy.get() {
                    media.installer.set_revealed(installer);
                    media.files.set_revealed(files);
                    media.copy.set_sensitive(!files);
                }
            }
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
                |p, v| {
                    let image = if v.is_macos() {
                        macos::IMAGE
                    } else {
                        LOCAL_IMAGE
                    };
                    session::start(&p, &v, image)
                },
                move || cb(false),
            );
        }
    };
    if vm.is_macos() || vm.graphics != GraphicsMode::Neptune {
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
    let is_mac = ctx.vm.borrow().is_macos();
    d.set_body(if is_mac {
        "Unsaved data in macOS will be lost."
    } else {
        "Unsaved data in Windows will be lost."
    });
    d.add_responses(&[("cancel", "Cancel"), ("force", "Force Off")]);
    if is_mac {
        d.set_close_response("cancel");
    }
    d.set_response_appearance("force", adw::ResponseAppearance::Destructive);
    d.present(Some(page));
    let ctx = ctx.clone();
    d.connect_response(None, move |_, id| {
        if id == "force" {
            ctx.run(session::force_off);
        }
    });
}

fn run_media_op(
    ctx: &Ctx,
    op: impl FnOnce(Paths, VmConfig) -> anyhow::Result<()> + Send + 'static,
) {
    let Some(media) = &ctx.media else { return };
    if media.busy.get() {
        return;
    }
    media.set_busy(true);
    let (ctx, media) = (ctx.clone(), media.clone());
    let vm = ctx.vm.borrow().clone();
    run_vm_op(
        &ctx.toast.clone(),
        ctx.paths.clone(),
        vm,
        false,
        op,
        move || {
            media.set_busy(false);
            refresh(&ctx);
        },
    );
}

fn copy_files(page: &adw::NavigationPage, ctx: &Ctx) {
    let window = page.root().and_downcast::<gtk::Window>();
    let chooser = gtk::FileDialog::builder()
        .title("Copy Files to VM (less than 4 GiB per file)")
        .accept_label("Copy")
        .build();
    let ctx = ctx.clone();
    chooser.open_multiple(window.as_ref(), gio::Cancellable::NONE, move |result| {
        let files = match result {
            Ok(files) => files,
            Err(err)
                if err.matches(gtk::DialogError::Dismissed)
                    || err.matches(gtk::DialogError::Cancelled) =>
            {
                return
            }
            Err(err) => return show_error(&ctx.toast, &ctx.toast, &err.into()),
        };
        let paths: Option<Vec<_>> = files
            .iter::<gio::File>()
            .map(|file| file.ok()?.path())
            .collect();
        let Some(paths) = paths else {
            show_error(
                &ctx.toast,
                &ctx.toast,
                &anyhow::anyhow!("Choose files saved on this computer."),
            );
            return;
        };
        if !paths.is_empty() {
            run_media_op(&ctx, move |p, v| macos::attach_files(&p, &v, &paths));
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
    let is_mac = vm.is_macos();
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
    let resolution = if is_mac {
        format!("{}×{}", vm.width, vm.height)
    } else {
        format!("{}×{} @ {} Hz", vm.width, vm.height, vm.refresh_hz)
    };
    for (title, value) in [
        ("Operating system", os_label(&vm.os).to_owned()),
        ("vCPUs", vm.cpus.to_string()),
        ("Memory (GiB)", (vm.memory_mib / 1024).to_string()),
        ("Disk (GiB)", vm.disk_gib.to_string()),
        ("Graphics", gfx.to_owned()),
        ("Resolution", resolution),
        ("Installation media", media),
    ] {
        if is_mac && matches!(title, "Graphics" | "Installation media") {
            continue;
        }
        let r = adw::ActionRow::new();
        r.set_title(title);
        r.set_subtitle(&value);
        r.add_css_class("property");
        config.add(&r);
    }
    let guest_spinner = gtk::Spinner::new();
    if !is_mac && vm.graphics == GraphicsMode::Neptune {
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
    if !is_mac {
        other_menu.append(Some("Install Guest Drivers…"), Some("vm.install-drivers"));
    }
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
    let media = is_mac.then(|| {
        let installer = adw::Banner::new("Installer attached — remove it once macOS is installed");
        installer.set_button_label(Some("Remove Installer"));
        let files = adw::Banner::new(
            "Files attached as a USB drive named FLOATSPACE — eject it in macOS, then Unplug",
        );
        files.set_button_label(Some("Unplug"));
        toolbar.add_top_bar(&installer);
        toolbar.add_top_bar(&files);
        let copy = adw::ActionRow::builder()
            .title("Copy Files to VM…")
            .subtitle("Each file must be smaller than 4 GiB")
            .visible(false)
            .activatable(true)
            .build();
        copy.add_prefix(&gtk::Image::from_icon_name("drive-harddisk-usb-symbolic"));
        let spinner = gtk::Spinner::new();
        copy.add_suffix(&spinner);
        copy.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        status.add(&copy);
        Rc::new(MacosMedia {
            installer,
            files,
            copy,
            spinner,
            busy: Cell::new(false),
        })
    });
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
        actions: actions.downgrade(),
        busy: Rc::new(Cell::new(false)),
        installing: Rc::new(Cell::new(false)),
        last_paused: Rc::new(Cell::new(None)),
        paths: paths.clone(),
        toast: toast.clone(),
        vm: Rc::new(RefCell::new(vm.clone())),
        media,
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
    let (p, c) = (page.downgrade(), ctx.clone());
    reg(
        "force-off",
        Box::new(move || {
            if let Some(p) = p.upgrade() {
                force_off(&p, &c);
            }
        }),
    );
    if let Some(media) = &ctx.media {
        for (name, banner, op) in [
            (
                "eject-installer",
                &media.installer,
                macos::eject_installer as VmOp,
            ),
            ("unplug-files", &media.files, macos::detach_files),
        ] {
            let c = ctx.clone();
            reg(
                name,
                Box::new(move || run_media_op(&c, move |p, v| op(&p, &v))),
            );
            ctx.set_enabled(name, true);
            let actions = actions.downgrade();
            banner.connect_button_clicked(move |_| {
                if let Some(actions) = actions.upgrade() {
                    actions.activate_action(name, None);
                }
            });
        }
        let (p, c) = (page.downgrade(), ctx.clone());
        reg(
            "copy-files",
            Box::new(move || {
                if let Some(p) = p.upgrade() {
                    copy_files(&p, &c);
                }
            }),
        );
        ctx.set_enabled("copy-files", true);
        media.copy.set_action_name(Some("vm.copy-files"));
    } else {
        let (p, c) = (page.downgrade(), ctx.clone());
        reg(
            "install-drivers",
            Box::new(move || {
                if let Some(p) = p.upgrade() {
                    install_drivers(&p, &c);
                }
            }),
        );
    }
    let c = ctx.clone();
    reg(
        "display",
        Box::new(move || crate::display::open(&c.paths, &c.vm.borrow())),
    );
    let weak_actions = actions.downgrade();
    ctx.banner.connect_button_clicked(move |_| {
        if let Some(actions) = weak_actions.upgrade() {
            actions.activate_action("force-off", None);
        }
    });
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
