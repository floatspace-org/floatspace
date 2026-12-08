use adw::prelude::*;
use winfloat_core::{paths::Paths, vm::VmConfig};

pub fn build(paths: &Paths) -> adw::NavigationView {
    let vms = VmConfig::list(paths);
    let view = adw::NavigationView::new();
    let child: gtk::Widget = if vms.is_empty() {
        adw::StatusPage::builder()
            .icon_name("computer-symbolic")
            .title("No Virtual Machines")
            .description("Create a Windows VM to get started.")
            .build()
            .into()
    } else {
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
    };
    view.add(
        &adw::NavigationPage::builder()
            .child(&child)
            .title("Virtual Machines")
            .build(),
    );
    view
}
