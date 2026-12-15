mod diagnostics;
mod display;
mod library;
mod mks;
mod vm_page;
mod window;
mod wizard;

use gtk::prelude::*;

fn main() -> gtk::glib::ExitCode {
    // libmks imports guest dmabufs through EGL, which GTK's Vulkan renderer cannot provide.
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "gl");
    }
    let app = adw::Application::builder()
        .application_id(floatspace_core::project::APP_ID)
        .build();
    app.connect_activate(window::build);
    app.run()
}
