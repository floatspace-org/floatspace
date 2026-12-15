use adw::prelude::*;
use gtk::gio;
use floatspace_core::{paths::Paths, project::APP_ID};

pub fn build(app: &adw::Application) {
    let paths = Paths::new().expect("cannot determine XDG directories");
    let toast = adw::ToastOverlay::new();
    let nav = adw::NavigationView::new();
    toast.set_child(Some(&nav));
    let menu = gio::Menu::new();
    for item in [
        ("System Check", "win.system-check"),
        ("About Floatspace", "win.about"),
    ] {
        let sec = gio::Menu::new();
        sec.append(Some(item.0), Some(item.1));
        menu.append_section(None, &sec);
    }
    let menu_btn = gtk::MenuButton::new();
    menu_btn.set_icon_name("open-menu-symbolic");
    menu_btn.set_menu_model(Some(&menu));
    menu_btn.set_primary(true);
    menu_btn.set_tooltip_text(Some("Main Menu"));
    nav.add(&crate::library::build(&paths, &nav, &toast, &menu_btn));
    let win = adw::ApplicationWindow::builder()
        .application(app)
        .title("Floatspace")
        .default_width(960)
        .default_height(640)
        .content(&toast)
        .build();
    win.add_action_entries([
        gio::ActionEntry::builder("system-check")
            .activate(|w: &adw::ApplicationWindow, _, _| {
                crate::diagnostics::build().present(Some(w))
            })
            .build(),
        gio::ActionEntry::builder("about")
            .activate(|w: &adw::ApplicationWindow, _, _| {
                adw::AboutDialog::builder()
                    .application_name("Floatspace")
                    .application_icon(APP_ID)
                    .version(env!("CARGO_PKG_VERSION"))
                    .license_type(gtk::License::Agpl30)
                    .developer_name("floatspace contributors")
                    .comments("Run Windows with GPU acceleration")
                    .build()
                    .present(Some(w));
            })
            .build(),
    ]);
    win.present();
}
