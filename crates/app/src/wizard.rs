use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{mpsc, Arc},
    time::Duration,
};

use adw::prelude::*;
use floatspace_core::{
    macos,
    paths::Paths,
    settings::Settings,
    vm::{GraphicsMode, VmConfig},
};
use gtk::{gio, glib};

const WINDOWS: [(&str, &str); 3] = [
    ("win11", "Windows 11"),
    ("win10", "Windows 10"),
    ("windows", "Other Windows"),
];

fn host_threads() -> u32 {
    std::thread::available_parallelism().map_or(1, |n| n.get() as u32)
}

fn host_memory_gib() -> u64 {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kb = text.lines().find(|l| l.starts_with("MemTotal:"));
    let kb = kb.and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok());
    kb.map_or(8, |kb| kb / 1024 / 1024).max(2)
}

fn monitor_size(parent: &impl IsA<gtk::Widget>) -> (u32, u32, u32) {
    let display = parent.display();
    let surface = parent
        .root()
        .and_downcast::<gtk::Window>()
        .and_then(|w| w.surface());
    let first = display
        .monitors()
        .item(0)
        .and_downcast::<gtk::gdk::Monitor>();
    let monitor = surface
        .and_then(|s| display.monitor_at_surface(&s))
        .or(first);
    monitor.map_or((1920, 1080, 60), |m| {
        let (g, scale) = (m.geometry(), m.scale_factor());
        let hz = (m.refresh_rate() + 500).max(1000) / 1000;
        let (w, h) = ((g.width() * scale) as u32, (g.height() * scale) as u32);
        (w, h, hz as u32)
    })
}

fn spin(title: &str, min: f64, max: f64, value: f64) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(min, max, 1.0);
    row.set_title(title);
    row.set_value(value);
    row
}

fn progress_dialog(
    parent: &adw::Dialog,
    title: &str,
    activity: &'static str,
    operation: impl Fn(macos::Progress<'_>) -> anyhow::Result<()> + Send + Sync + 'static,
    on_success: impl Fn() + 'static,
    on_cancel: impl Fn() + 'static,
) {
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(560)
        .content_height(380)
        .build();
    let header = adw::HeaderBar::new();
    let cancel = gtk::Button::with_label("Cancel");
    let retry = gtk::Button::with_label("Retry");
    retry.add_css_class("suggested-action");
    header.pack_start(&cancel);
    header.pack_end(&retry);
    let status = gtk::Label::builder().halign(gtk::Align::Start).build();
    let log = gtk::TextView::builder()
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .build();
    log.update_property(&[gtk::accessible::Property::Label("Progress log")]);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&log)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .has_frame(true)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(12);
    content.set_margin_bottom(16);
    content.set_margin_start(16);
    content.set_margin_end(16);
    content.append(&status);
    content.append(&scroll);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    dialog.set_child(Some(&toolbar));

    let succeeded = Rc::new(Cell::new(false));
    let operation = Arc::new(operation);
    let buffer = log.buffer();
    let end = buffer.create_mark(None, &buffer.end_iter(), false);
    let run = {
        let (dialog, retry, cancel) = (dialog.downgrade(), retry.downgrade(), cancel.clone());
        let succeeded = succeeded.clone();
        let on_success = Rc::new(on_success);
        move || {
            let (Some(dialog), Some(retry)) = (dialog.upgrade(), retry.upgrade()) else {
                return;
            };
            dialog.set_can_close(false);
            dialog.set_default_widget(gtk::Widget::NONE);
            cancel.set_sensitive(false);
            retry.set_visible(false);
            status.set_text(activity);
            status.remove_css_class("error");
            buffer.set_text("");
            let append = {
                let log = log.clone();
                let (buffer, end) = (buffer.clone(), end.clone());
                move |lines: &str| {
                    if lines.is_empty() {
                        return;
                    }
                    buffer.insert(&mut buffer.end_iter(), lines);
                    if buffer.line_count() > 500 {
                        if let Some(mut keep) = buffer.iter_at_line(buffer.line_count() - 500) {
                            buffer.delete(&mut buffer.start_iter(), &mut keep);
                        }
                    }
                    log.scroll_mark_onscreen(&end);
                }
            };
            let (sender, receiver) = mpsc::channel::<String>();
            let operation = operation.clone();
            let worker = gio::spawn_blocking(move || {
                operation(&mut |line| {
                    let _ = sender.send(format!("{line}\n"));
                })
            });
            let receiver = Rc::new(receiver);
            let (live, append_live) = (receiver.clone(), append.clone());
            let source = glib::timeout_add_local(Duration::from_millis(75), move || {
                append_live(&live.try_iter().take(500).collect::<String>());
                glib::ControlFlow::Continue
            });
            let (cancel, status, succeeded) = (cancel.clone(), status.clone(), succeeded.clone());
            let on_success = on_success.clone();
            glib::spawn_future_local(async move {
                let result = worker
                    .await
                    .map_err(|_| anyhow::anyhow!("The background task ended unexpectedly"))
                    .and_then(|result| result);
                source.remove();
                append(&receiver.try_iter().collect::<String>());
                dialog.set_can_close(true);
                match result {
                    Ok(()) => {
                        succeeded.set(true);
                        dialog.close();
                        on_success();
                    }
                    Err(err) => {
                        status.set_text("The operation failed");
                        status.add_css_class("error");
                        append(&format!("\n{err:#}\n"));
                        cancel.set_sensitive(true);
                        retry.set_visible(true);
                        dialog.set_default_widget(Some(&retry));
                        retry.grab_focus();
                    }
                }
            });
        }
    };
    retry.connect_clicked({
        let run = run.clone();
        move |_| run()
    });
    cancel.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        }
    });
    dialog.connect_closed(move |_| {
        if !succeeded.get() {
            on_cancel();
        }
    });
    dialog.present(Some(parent));
    run();
}

pub fn open(
    parent: &impl IsA<gtk::Widget>,
    paths: &Paths,
    on_created: impl Fn(&VmConfig) + 'static,
) {
    let settings = Settings::load(paths).unwrap_or_default();
    let (width, height, refresh) = monitor_size(parent);
    let (threads, memory) = (host_threads(), host_memory_gib());
    let dialog = adw::Dialog::builder()
        .title("New Virtual Machine")
        .content_width(560)
        .build();
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let cancel = gtk::Button::with_label("Cancel");
    let create = gtk::Button::with_label("Create");
    create.add_css_class("suggested-action");
    create.set_sensitive(false);
    header.pack_start(&cancel);
    header.pack_end(&create);
    toolbar.add_top_bar(&header);
    let prefs = adw::PreferencesPage::new();
    let system = adw::PreferencesGroup::builder().title("System").build();
    let name = adw::EntryRow::builder()
        .title("Name")
        .text("Windows 11")
        .build();
    let versions: Vec<_> = WINDOWS
        .into_iter()
        .chain(
            macos::VERSIONS
                .iter()
                .map(|version| (version.os, version.title)),
        )
        .collect();
    let os_names =
        gtk::StringList::new(&versions.iter().map(|(_, title)| *title).collect::<Vec<_>>());
    let os = adw::ComboRow::builder()
        .title("Operating system")
        .model(&os_names)
        .build();
    system.add(&name);
    system.add(&os);
    let media = adw::PreferencesGroup::builder()
        .title("Installation media")
        .build();
    let iso = adw::ActionRow::builder().title("Windows ISO").build();
    let choose = gtk::Button::with_label("Choose…");
    choose.set_valign(gtk::Align::Center);
    iso.add_suffix(&choose);
    media.add(&iso);
    let mac_media = adw::PreferencesGroup::builder()
        .title("macOS Installation")
        .description("Apple’s licence permits macOS virtual machines only on Apple hardware. You are responsible for complying. Creating the VM downloads several GB from Apple.")
        .visible(false)
        .build();
    let support = adw::ActionRow::builder()
        .title("macOS support")
        .subtitle("Checking for macOS support…")
        .build();
    let build = gtk::Button::with_label("Build");
    build.set_valign(gtk::Align::Center);
    build.set_visible(false);
    support.add_suffix(&build);
    mac_media.add(&support);
    let default_cpus = settings.default_cpus.clamp(1, threads);
    let cpus = spin("vCPUs", 1.0, threads as f64, default_cpus as f64);
    let default_ram = (settings.default_memory_mib / 1024).clamp(2, memory);
    let ram = spin("Memory (GiB)", 2.0, memory as f64, default_ram as f64);
    let disk = spin("Disk (GiB)", 32.0, 2048.0, 128.0);
    let resources = adw::PreferencesGroup::builder().title("Resources").build();
    resources.add(&cpus);
    resources.add(&ram);
    resources.add(&disk);
    let graphics = adw::PreferencesGroup::builder().title("Graphics").build();
    let modes = ["Accelerated (Neptune, experimental)", "Basic (compatible)"];
    let mode = adw::ComboRow::builder()
        .title("Mode")
        .model(&gtk::StringList::new(&modes))
        .build();
    let width_row = spin("Width", 640.0, 7680.0, f64::from(width));
    let height_row = spin("Height", 480.0, 4320.0, f64::from(height));
    let refresh_row = spin("Refresh Hz", 30.0, 360.0, f64::from(refresh));
    width_row.set_subtitle("Match your monitor for the smoothest display");
    graphics.add(&mode);
    graphics.add(&width_row);
    graphics.add(&height_row);
    graphics.add(&refresh_row);
    prefs.add(&system);
    prefs.add(&media);
    prefs.add(&mac_media);
    prefs.add(&resources);
    prefs.add(&graphics);
    toolbar.set_content(Some(&prefs));
    dialog.set_child(Some(&toolbar));
    let iso_path = Rc::new(RefCell::new(None::<PathBuf>));
    let image_present = Rc::new(Cell::new(false));
    let update = {
        let (name, os, create) = (name.downgrade(), os.downgrade(), create.downgrade());
        let (iso_path, image_present) = (iso_path.clone(), image_present.clone());
        Rc::new(move || {
            if let (Some(name), Some(os), Some(create)) =
                (name.upgrade(), os.upgrade(), create.upgrade())
            {
                let ready = if os.selected() as usize >= WINDOWS.len() {
                    image_present.get()
                } else {
                    iso_path.borrow().is_some()
                };
                create.set_sensitive(!name.text().trim().is_empty() && ready);
            }
        })
    };
    os.connect_selected_notify({
        let update = update.clone();
        let (name, cpus, ram, disk) = (name.clone(), cpus.clone(), ram.clone(), disk.clone());
        let (mode, refresh_row, width_row) = (mode.clone(), refresh_row.clone(), width_row.clone());
        let versions = versions.clone();
        let previous = Cell::new(0);
        let other_resources = Cell::new((f64::from(8.min(threads)), 8.min(memory) as f64, 128.0));
        move |os| {
            let index = os.selected() as usize;
            let Some(&(_, title)) = versions.get(index) else {
                return;
            };
            let was = previous.replace(index);
            let is_mac = index >= WINDOWS.len();
            let was_mac = was >= WINDOWS.len();
            let old_default = if was_mac {
                versions[was].1
            } else {
                WINDOWS[0].1
            };
            if (is_mac || was_mac) && name.text() == old_default {
                name.set_text(if is_mac { title } else { WINDOWS[0].1 });
            }
            if is_mac != was_mac {
                let (cpu, memory, storage) =
                    other_resources.replace((cpus.value(), ram.value(), disk.value()));
                cpus.set_value(cpu);
                ram.set_value(memory);
                disk.set_value(storage);
            }
            media.set_visible(!is_mac);
            mac_media.set_visible(is_mac);
            mode.set_visible(!is_mac);
            refresh_row.set_visible(!is_mac);
            width_row.set_subtitle(if is_mac {
                ""
            } else {
                "Match your monitor for the smoothest display"
            });
            update();
        }
    });
    let show_support = {
        let (support, build) = (support.downgrade(), build.downgrade());
        let update = update.clone();
        let image_present = image_present.clone();
        move |present| {
            image_present.set(present);
            if let (Some(support), Some(build)) = (support.upgrade(), build.upgrade()) {
                support.set_subtitle(if present {
                    "Ready to create macOS virtual machines."
                } else {
                    "Build once before creating a macOS VM. Allow about 30 minutes and shut down all VMs first."
                });
                build.set_visible(!present);
                update();
            }
        }
    };
    glib::spawn_future_local({
        let show_support = show_support.clone();
        async move {
            show_support(
                gio::spawn_blocking(macos::image_present)
                    .await
                    .unwrap_or(false),
            );
        }
    });
    build.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                let show_support = show_support.clone();
                progress_dialog(
                    &dialog,
                    "Build macOS Support",
                    "Building macOS support…",
                    macos::build_image,
                    move || show_support(true),
                    || {},
                );
            }
        }
    });
    let update2 = update.clone();
    name.connect_changed(move |_| update2());
    let (row, path, update3) = (iso.clone(), iso_path.clone(), update.clone());
    let window = parent.root().and_downcast::<gtk::Window>();
    choose.connect_clicked(move |_| {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Windows ISO"));
        filter.add_pattern("*.iso");
        let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let fd = gtk::FileDialog::builder()
            .title("Choose Windows ISO")
            .filters(&filters)
            .default_filter(&filter)
            .build();
        let (row, path, update) = (row.clone(), path.clone(), update3.clone());
        fd.open(window.as_ref(), gtk::gio::Cancellable::NONE, move |res| {
            let Ok(file) = res else { return };
            let Some(file) = file.path() else { return };
            row.set_subtitle(&file.file_name().unwrap_or_default().to_string_lossy());
            *path.borrow_mut() = Some(file);
            update();
        });
    });
    let cancel_dialog = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(dialog) = cancel_dialog.upgrade() {
            dialog.close();
        }
    });
    dialog.present(Some(parent));
    let (paths, on_created) = (paths.clone(), Rc::new(on_created));
    let dialog = dialog.downgrade();
    create.connect_clicked(move |_| {
        let (Some(dialog), Some(&(id, _))) =
            (dialog.upgrade(), versions.get(os.selected() as usize))
        else {
            return;
        };
        let mut vm = VmConfig::new(&name.text(), id, Some(&settings));
        vm.cpus = cpus.value() as u32;
        vm.memory_mib = ram.value() as u64 * 1024;
        vm.disk_gib = disk.value() as u64;
        vm.graphics = [GraphicsMode::Neptune, GraphicsMode::Basic][mode.selected() as usize];
        vm.width = width_row.value() as u32;
        vm.height = height_row.value() as u32;
        vm.refresh_hz = refresh_row.value() as u32;
        if vm.is_macos() {
            vm.graphics = GraphicsMode::Basic;
            vm.secure_boot = false;
            vm.tpm = false;
            vm.runtime = None;
            let (worker_paths, worker_vm) = (paths.clone(), vm.clone());
            let (cancel_paths, cancel_vm) = (paths.clone(), vm.clone());
            let (wizard, on_created) = (dialog.clone(), on_created.clone());
            let cancel_wizard = dialog.clone();
            progress_dialog(
                &dialog,
                "Create macOS Virtual Machine",
                "Creating the VM and downloading the macOS installer…",
                move |progress| {
                    worker_vm.save(&worker_paths)?;
                    macos::create(&worker_paths, &worker_vm, progress)
                },
                move || {
                    wizard.close();
                    on_created(&vm);
                },
                move || {
                    if cancel_paths.vm_dir(cancel_vm.uuid).exists() {
                        if let Err(err) = VmConfig::trash(&cancel_paths, cancel_vm.uuid) {
                            crate::diagnostics::err_dialog(&cancel_wizard, &err);
                        }
                    }
                },
            );
            return;
        }
        let Some(iso) = iso_path.borrow().clone() else {
            return;
        };
        vm.isos = vec![iso];
        if let Err(e) = vm.save(&paths) {
            let alert = adw::AlertDialog::new(
                Some("Could not create virtual machine"),
                Some(&format!("{e:#}")),
            );
            alert.add_response("ok", "OK");
            alert.present(Some(&dialog));
            return;
        }
        dialog.close();
        on_created(&vm);
    });
}
