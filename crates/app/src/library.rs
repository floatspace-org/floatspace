use gtk::prelude::*;
use winfloat_core::{paths::Paths, vm::VmConfig};

pub fn build(paths: &Paths) -> gtk::Widget {
    let vms = VmConfig::list(paths);
    if vms.is_empty() {
        return adw::StatusPage::builder()
            .icon_name("computer-symbolic")
            .title("No Virtual Machines")
            .description("Create a Windows VM to get started.")
            .build()
            .into();
    }
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    for vm in &vms {
        list.append(
            &adw::ActionRow::builder()
                .title(&vm.name)
                .subtitle(format!(
                    "{} · {} vCPU · {} GiB · {}",
                    vm.os,
                    vm.cpus,
                    vm.memory_mib / 1024,
                    format!("{:?}", vm.graphics).to_lowercase()
                ))
                .build(),
        );
    }
    let clamp = adw::Clamp::builder()
        .child(&list)
        .margin_top(24)
        .margin_bottom(24)
        .build();
    gtk::ScrolledWindow::builder().child(&clamp).build().into()
}
