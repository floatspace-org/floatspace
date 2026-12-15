use adw::prelude::*;
use std::rc::Rc;
use floatspace_core::{host, host::Check, session};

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

pub(crate) fn err_dialog(parent: &impl IsA<gtk::Widget>, err: &anyhow::Error) {
    let d = adw::AlertDialog::new(Some("Error"), Some(&format!("{err:#}")));
    d.add_response("ok", "OK");
    d.present(Some(parent));
}

pub(crate) fn show_error(
    parent: &impl IsA<gtk::Widget>,
    toast: &adw::ToastOverlay,
    err: &anyhow::Error,
) {
    let msg = format!("{err:#}");
    if msg.contains('\n') || msg.len() > 80 {
        err_dialog(parent, err);
    } else {
        toast.add_toast(adw::Toast::new(&msg));
    }
}

pub fn fix_dialog(parent: &impl IsA<gtk::Widget>, on_done: impl Fn(bool) + 'static) {
    let body = "SELinux blocks containers from /dev/udmabuf. Installs a one-line SELinux module \"floatspace_udmabuf\" for the whole system (only containers explicitly given the device can use it) and asks for your password.\n\nUndo with: sudo semodule -r floatspace_udmabuf";
    let d = adw::AlertDialog::new(Some("Allow GPU buffer sharing?"), Some(body));
    d.add_responses(&[("cancel", "Cancel"), ("install", "Install")]);
    d.set_response_appearance("install", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("install"));
    d.present(Some(parent));
    let (parent, on_done) = (parent.clone().upcast::<gtk::Widget>(), Rc::new(on_done));
    d.connect_response(None, move |_, id| {
        if id == "install" {
            let (p, cb) = (parent.clone(), on_done.clone());
            gtk::glib::spawn_future_local(async move {
                let res = gtk::gio::spawn_blocking(host::install_udmabuf_rule).await;
                if let Ok(Err(err)) = &res {
                    err_dialog(&p, err);
                }
                cb(matches!(res, Ok(Ok(()))));
            });
        }
    });
}

fn add_udmabuf_row(gfx: &adw::PreferencesGroup, usable: Option<bool>) {
    let title = "GPU buffer sharing (udmabuf)";
    let blk = "Blocked — accelerated VMs will show a black screen";
    let (msg, ico) = match usable {
        None => return gfx.add(&row(title, "Not available on this host")),
        Some(true) => ("Usable by VMs", "emblem-ok-symbolic"),
        Some(false) => (blk, "dialog-warning-symbolic"),
    };
    let r = row(title, msg);
    r.add_suffix(&gtk::Image::from_icon_name(ico));
    if usable == Some(false) {
        let btn = gtk::Button::with_label("Fix…");
        btn.set_valign(gtk::Align::Center);
        let (g, r2) = (gfx.clone(), r.clone());
        btn.connect_clicked(move |b| {
            let (g, r) = (g.clone(), r2.clone());
            fix_dialog(b, move |ok| {
                if ok {
                    g.remove(&r);
                    add_udmabuf_row(&g, Some(true));
                }
            });
        });
        r.add_suffix(&btn);
    }
    gfx.add(&r);
}

pub fn build() -> adw::Dialog {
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
        let task = || (host::report(), host::udmabuf_usable(session::LOCAL_IMAGE));
        if let Ok((report, udmabuf)) = gtk::gio::spawn_blocking(task).await {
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
            add_udmabuf_row(&gfx, udmabuf);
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
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&page));
    adw::Dialog::builder()
        .title("System Check")
        .content_width(520)
        .child(&toolbar)
        .build()
}
