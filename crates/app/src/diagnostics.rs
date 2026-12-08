use adw::prelude::*;
use winfloat_core::host::{self, Check};

fn row(title: &str, subtitle: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build()
}

fn check_row(title: &str, check: &Check) -> adw::ActionRow {
    let row = row(title, &check.detail);
    row.add_suffix(&gtk::Image::from_icon_name(if check.ok {
        "emblem-ok-symbolic"
    } else {
        "dialog-warning-symbolic"
    }));
    row
}

pub fn build() -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let virt = adw::PreferencesGroup::new();
    virt.set_title("Virtualization");
    let gfx = adw::PreferencesGroup::new();
    gfx.set_title("Graphics");
    let sys = adw::PreferencesGroup::new();
    sys.set_title("System");
    page.add(&virt);
    page.add(&gfx);
    page.add(&sys);
    gtk::glib::spawn_future_local(async move {
        if let Ok(report) = gtk::gio::spawn_blocking(host::report).await {
            virt.add(&check_row("KVM", &report.kvm));
            virt.add(&check_row("Podman", &report.podman));
            virt.add(&check_row("Rootless", &report.rootless));
            for node in &report.render_nodes {
                gfx.add(&row(
                    &node.path,
                    &format!(
                        "{} · {} · accessible: {}",
                        node.vendor,
                        node.driver.as_deref().unwrap_or("unknown"),
                        node.accessible
                    ),
                ));
            }
            sys.add(&row(
                "SELinux",
                report.selinux.as_deref().unwrap_or("unknown"),
            ));
            sys.add(&row(
                "Session type",
                report.session.as_deref().unwrap_or("unknown"),
            ));
        }
    });
    page
}
