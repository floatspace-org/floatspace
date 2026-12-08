use adw::prelude::*;
use winfloat_core::{paths::Paths, vm::VmConfig};

pub fn build(paths: &Paths) -> adw::NavigationView {
    let view = adw::NavigationView::new();
    let bin = adw::Bin::new();
    let add = gtk::Button::from_icon_name("list-add-symbolic");
    add.set_tooltip_text(Some("New Virtual Machine"));
    add.connect_clicked(new_vm(paths, &view, &bin));
    let header = adw::HeaderBar::new();
    header.pack_end(&add);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&bin));
    view.add(
        &adw::NavigationPage::builder()
            .child(&toolbar)
            .title("Virtual Machines")
            .build(),
    );
    rebuild(paths, &view, &bin);
    view
}

/// Click handler opening the creation dialog; the list is rebuilt after a VM was created.
fn new_vm(paths: &Paths, view: &adw::NavigationView, bin: &adw::Bin) -> impl Fn(&gtk::Button) {
    let (paths, view, bin) = (paths.clone(), view.clone(), bin.clone());
    move |button| {
        let (p, v, b) = (paths.clone(), view.clone(), bin.clone());
        crate::wizard::open(button, &paths, move || rebuild(&p, &v, &b));
    }
}

fn rebuild(paths: &Paths, view: &adw::NavigationView, bin: &adw::Bin) {
    bin.set_child(Some(&build_list(paths, view, bin)));
}

fn build_list(paths: &Paths, view: &adw::NavigationView, bin: &adw::Bin) -> gtk::Widget {
    let vms = VmConfig::list(paths);
    if vms.is_empty() {
        let create = gtk::Button::with_label("New Virtual Machine");
        create.add_css_class("suggested-action");
        create.add_css_class("pill");
        create.set_halign(gtk::Align::Center);
        create.connect_clicked(new_vm(paths, view, bin));
        return adw::StatusPage::builder()
            .icon_name("computer-symbolic")
            .title("No Virtual Machines")
            .description("Create a Windows VM to get started.")
            .child(&create)
            .build()
            .into();
    }
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    for vm in &vms {
        let row = adw::ActionRow::builder()
            .title(&vm.name)
            .subtitle(format!(
                "{} · {} vCPU · {} GiB · {}",
                vm.os,
                vm.cpus,
                vm.memory_mib / 1024,
                format!("{:?}", vm.graphics).to_lowercase()
            ))
            .activatable(true)
            .build();
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let (paths, vm, view) = (paths.clone(), vm.clone(), view.clone());
        row.connect_activated(move |_| {
            view.push(&crate::vm_page::build(&paths, &vm));
        });
        list.append(&row);
    }
    let clamp = adw::Clamp::builder()
        .child(&list)
        .margin_top(24)
        .margin_bottom(24)
        .build();
    gtk::ScrolledWindow::builder().child(&clamp).build().into()
}
