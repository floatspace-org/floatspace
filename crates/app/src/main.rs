mod diagnostics;
mod library;
mod vm_page;
mod window;
mod wizard;

use gtk::prelude::*;

fn main() -> gtk::glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(winfloat_core::project::APP_ID)
        .build();
    app.connect_activate(window::build);
    app.run()
}
