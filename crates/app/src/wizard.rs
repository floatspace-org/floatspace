use std::{cell::RefCell, path::PathBuf, rc::Rc};

use adw::prelude::*;
use floatspace_core::{
    paths::Paths,
    settings::Settings,
    vm::{GraphicsMode, VmConfig},
};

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

pub fn open(parent: &impl IsA<gtk::Widget>, paths: &Paths, on_created: impl Fn() + 'static) {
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
    let os_names = gtk::StringList::new(&["Windows 11", "Windows 10", "Other Windows"]);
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
    prefs.add(&resources);
    prefs.add(&graphics);
    toolbar.set_content(Some(&prefs));
    dialog.set_child(Some(&toolbar));
    let iso_path = Rc::new(RefCell::new(None::<PathBuf>));
    let update = {
        let (name, iso_path, create) = (name.clone(), iso_path.clone(), create.clone());
        Rc::new(move || {
            create.set_sensitive(!name.text().trim().is_empty() && iso_path.borrow().is_some())
        })
    };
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
    let cancel_dialog = dialog.clone();
    cancel.connect_clicked(move |_| {
        cancel_dialog.close();
    });
    dialog.present(Some(parent));
    let (paths, on_created) = (paths.clone(), Rc::new(on_created));
    create.connect_clicked(move |_| {
        let Some(iso) = iso_path.borrow().clone() else {
            return;
        };
        let os = ["win11", "win10", "windows"][os.selected() as usize];
        let mut vm = VmConfig::new(&name.text(), os, Some(&settings));
        vm.cpus = cpus.value() as u32;
        vm.memory_mib = ram.value() as u64 * 1024;
        vm.disk_gib = disk.value() as u64;
        vm.graphics = [GraphicsMode::Neptune, GraphicsMode::Basic][mode.selected() as usize];
        vm.width = width_row.value() as u32;
        vm.height = height_row.value() as u32;
        vm.refresh_hz = refresh_row.value() as u32;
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
        on_created();
    });
}
