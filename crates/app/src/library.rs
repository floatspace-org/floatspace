use crate::vm_page::{os_label, run_vm_op, start_vm, state_label};
use adw::prelude::*;
use floatspace_core::{
    paths::Paths,
    session::{self, VmState},
    vm::VmConfig,
};
use gtk::glib;
use std::{cell::Cell, cell::RefCell, rc::Rc};

#[derive(Clone)]
struct VmRow {
    vm: VmConfig,
    row: adw::ActionRow,
    btn: gtk::Button,
    busy: Rc<Cell<Option<VmState>>>,
}

#[derive(Clone)]
struct Library {
    paths: Paths,
    nav: glib::WeakRef<adw::NavigationView>,
    toast: glib::WeakRef<adw::ToastOverlay>,
    bin: glib::WeakRef<adw::Bin>,
    rows: Rc<RefCell<Vec<VmRow>>>,
    refreshing: Rc<Cell<bool>>,
}

pub fn build(
    paths: &Paths,
    nav: &adw::NavigationView,
    toast: &adw::ToastOverlay,
    menu_btn: &gtk::MenuButton,
) -> adw::NavigationPage {
    let bin = adw::Bin::new();
    let add = gtk::Button::from_icon_name("list-add-symbolic");
    add.set_tooltip_text(Some("New Virtual Machine"));
    let header = adw::HeaderBar::new();
    header.pack_start(&add);
    header.pack_end(menu_btn);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&bin));
    let page = adw::NavigationPage::new(&toolbar, "Floatspace");
    let lib = Library {
        paths: paths.clone(),
        nav: nav.downgrade(),
        toast: toast.downgrade(),
        bin: bin.downgrade(),
        rows: Rc::new(RefCell::new(Vec::new())),
        refreshing: Rc::new(Cell::new(false)),
    };
    add.connect_clicked(new_vm(&lib));
    rebuild(&lib);
    let lib_shown = lib.clone();
    page.connect_shown(move |_| refresh(&lib_shown));
    let weak_page = page.downgrade();
    glib::timeout_add_seconds_local(2, move || {
        let (Some(p), Some(n)) = (weak_page.upgrade(), lib.nav.upgrade()) else {
            return glib::ControlFlow::Break;
        };
        if p.is_mapped() && n.visible_page().as_ref() == Some(&p) {
            refresh(&lib);
        }
        glib::ControlFlow::Continue
    });
    page
}

fn new_vm(lib: &Library) -> impl Fn(&gtk::Button) {
    let lib = lib.clone();
    move |button| {
        let lib2 = lib.clone();
        crate::wizard::open(button, &lib.paths, move |vm| {
            rebuild(&lib2);
            if vm.is_macos() {
                open_vm(&lib2, vm);
            }
        });
    }
}

fn open_vm(lib: &Library, vm: &VmConfig) {
    if let (Some(nav), Some(toast)) = (lib.nav.upgrade(), lib.toast.upgrade()) {
        nav.push(&crate::vm_page::build(&lib.paths, vm, &toast));
    }
}

fn apply_row_state(r: &VmRow, state: VmState) {
    let busy = r.busy.get();
    let state = busy.unwrap_or(state);
    r.row
        .set_subtitle(&format!("{} · {}", state_label(state), os_label(&r.vm.os)));
    let start = busy == Some(VmState::Starting) || state == VmState::Stopped;
    r.btn.set_icon_name(if start {
        "media-playback-start-symbolic"
    } else {
        "media-playback-stop-symbolic"
    });
    r.btn
        .set_tooltip_text(Some(if start { "Start" } else { "Shut Down" }));
    r.btn
        .set_sensitive(busy.is_none() && (start || state == VmState::Running));
}

fn refresh(lib: &Library) {
    if lib.refreshing.get() {
        return;
    }
    let snapshot: Vec<_> = lib.rows.borrow().iter().map(|r| r.vm.clone()).collect();
    if snapshot.is_empty() {
        return;
    }
    lib.refreshing.set(true);
    let (paths, rows, refreshing) = (lib.paths.clone(), lib.rows.clone(), lib.refreshing.clone());
    glib::spawn_future_local(async move {
        let res = gtk::gio::spawn_blocking(move || {
            snapshot
                .into_iter()
                .map(|vm| (vm.uuid, session::state(&paths, &vm)))
                .collect::<Vec<_>>()
        })
        .await;
        refreshing.set(false);
        if let Ok(states) = res {
            let rows = rows.borrow();
            for (id, state) in states {
                if let Some(r) = rows.iter().find(|r| r.vm.uuid == id) {
                    apply_row_state(r, state);
                }
            }
        }
    });
}

fn rebuild(lib: &Library) {
    if let Some(bin) = lib.bin.upgrade() {
        bin.set_child(Some(&build_list(lib)));
        refresh(lib);
    }
}

fn build_list(lib: &Library) -> gtk::Widget {
    let vms = VmConfig::list(&lib.paths);
    if vms.is_empty() {
        lib.rows.borrow_mut().clear();
        let create = gtk::Button::with_label("New Virtual Machine");
        create.add_css_class("suggested-action");
        create.add_css_class("pill");
        create.set_halign(gtk::Align::Center);
        create.connect_clicked(new_vm(lib));
        return adw::StatusPage::builder()
            .icon_name("computer-symbolic")
            .title("No Virtual Machines")
            .description("Create a virtual machine to run Windows or macOS.")
            .child(&create)
            .build()
            .into();
    }
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_valign(gtk::Align::Start);
    list.set_selection_mode(gtk::SelectionMode::None);
    let mut new_rows = Vec::with_capacity(vms.len());
    for vm in vms {
        let icon = gtk::Image::from_icon_name(if vm.is_macos() {
            "computer-apple-ipad-symbolic"
        } else {
            "computer-symbolic"
        });
        icon.set_pixel_size(32);
        let btn = gtk::Button::from_icon_name("media-playback-start-symbolic");
        btn.add_css_class("flat");
        btn.add_css_class("circular");
        btn.set_valign(gtk::Align::Center);
        btn.set_tooltip_text(Some("Start"));
        let row = adw::ActionRow::builder()
            .title(&vm.name)
            .subtitle(format!("Off · {}", os_label(&vm.os)))
            .activatable(true)
            .build();
        row.add_prefix(&icon);
        row.add_suffix(&btn);
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let vm_row = VmRow {
            vm: vm.clone(),
            row: row.clone(),
            btn: btn.clone(),
            busy: Rc::new(Cell::new(None)),
        };
        let (lib2, r2) = (lib.clone(), vm_row.clone());
        btn.connect_clicked(move |_| {
            let Some(toast) = lib2.toast.upgrade() else {
                return;
            };
            let (l, r) = (lib2.clone(), r2.clone());
            if r2.btn.icon_name().as_deref() == Some("media-playback-start-symbolic") {
                start_vm(&toast, lib2.paths.clone(), r2.vm.clone(), move |b| {
                    r.busy.set(b.then_some(VmState::Starting));
                    apply_row_state(&r, VmState::Stopped);
                    if !b {
                        refresh(&l);
                    }
                });
            } else {
                r2.busy.set(Some(VmState::ShuttingDown));
                apply_row_state(&r2, VmState::Running);
                run_vm_op(
                    &toast,
                    lib2.paths.clone(),
                    r2.vm.clone(),
                    false,
                    |p, v| session::shutdown(&p, &v),
                    move || {
                        r.busy.set(None);
                        refresh(&l);
                    },
                );
            }
        });
        let (lib_act, vm_act) = (lib.clone(), vm.clone());
        row.connect_activated(move |_| open_vm(&lib_act, &vm_act));
        new_rows.push(vm_row);
        list.append(&row);
    }
    *lib.rows.borrow_mut() = new_rows;
    let clamp = adw::Clamp::builder()
        .child(&list)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    gtk::ScrolledWindow::builder().child(&clamp).build().into()
}
