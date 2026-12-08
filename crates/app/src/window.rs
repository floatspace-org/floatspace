use adw::prelude::*;
use winfloat_core::paths::Paths;

pub fn build(app: &adw::Application) {
    let paths = Paths::new().expect("cannot determine XDG directories");
    let stack = gtk::Stack::new();
    stack.add_titled(
        &crate::library::build(&paths),
        Some("library"),
        "Virtual Machines",
    );
    stack.add_titled(
        &crate::diagnostics::build(),
        Some("diagnostics"),
        "Diagnostics",
    );
    let content = adw::NavigationPage::builder()
        .child(&with_header(&stack))
        .title("Virtual Machines")
        .build();
    let sidebar = gtk::ListBox::new();
    sidebar.add_css_class("navigation-sidebar");
    for label in ["Virtual Machines", "Diagnostics"] {
        let row = gtk::ListBoxRow::new();
        row.set_child(Some(&gtk::Label::new(Some(label))));
        sidebar.append(&row);
    }
    let (stack2, content2) = (stack.clone(), content.clone());
    sidebar.connect_row_selected(move |_, row| {
        let (name, title) = if row.is_some_and(|r| r.index() == 0) {
            ("library", "Virtual Machines")
        } else {
            ("diagnostics", "Diagnostics")
        };
        stack2.set_visible_child_name(name);
        content2.set_title(title);
    });
    let split = adw::NavigationSplitView::new();
    sidebar.select_row(sidebar.row_at_index(0).as_ref());
    split.set_sidebar(Some(&adw::NavigationPage::new(
        &with_header(&sidebar),
        "Winfloat",
    )));
    split.set_content(Some(&content));
    adw::ApplicationWindow::builder()
        .application(app)
        .title("Winfloat")
        .default_width(1100)
        .default_height(720)
        .content(&split)
        .build()
        .present();
}

fn with_header(child: &impl IsA<gtk::Widget>) -> adw::ToolbarView {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(child));
    view
}
