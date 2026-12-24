use std::cell::Cell;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use oriel_services::bridge::ServiceRuntime;
use oriel_services::{Event, Service, ServiceError};
use oriel_ui::Root;
use oriel_ui::gpui::{
    AppContext, Bounds, SharedString, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};

use crate::shell::Shell;
use crate::texts::{Text, error_text, t};

/// The app before it has a window.
pub struct App {
    services: Result<ServiceRuntime<Service, Event>, SharedString>,
}

impl App {
    /// Starts the services. If they cannot, the window says why.
    #[must_use]
    pub fn start() -> Self {
        let Some(folder) = oriel_platform::data_folder() else {
            let problem = Err(error_text(ServiceError::Storage));
            return Self { services: problem };
        };
        let services = ServiceRuntime::start(|events| {
            Service::new(&folder, oriel_platform::biometrics(), events)
        });
        let services = services.map_err(|error| match error {
            ServiceError::Storage => t(Text::AppFolder)
                .replace("{folder}", &folder.display().to_string())
                .into(),
            error => error_text(error),
        });
        Self { services }
    }

    /// Runs until the window is closed.
    pub fn run(self, is_smoke_test: bool) -> ExitCode {
        let has_failed = Rc::new(Cell::new(false));
        let services = self.services.as_ref();
        let services = services.map(ServiceRuntime::handle).map_err(Clone::clone);
        let failed = has_failed.clone();
        oriel_ui::run(move |cx| {
            let bounds = Bounds::centered(None, size(px(1080.0), px(720.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(480.0), px(480.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Oriel".into()),
                    ..TitlebarOptions::default()
                }),
                app_id: Some("com.oriel.desktop".to_owned()),
                ..WindowOptions::default()
            };
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let window = cx.open_window(options, |window, cx| {
                let shell = cx.new(|cx| Shell::new(services, window, cx));
                cx.new(|cx| Root::new(shell, window, cx))
            });
            cx.spawn(async move |cx| {
                if window.await.is_err() {
                    failed.set(true);
                    explain();
                    cx.update(|cx| cx.quit());
                } else if is_smoke_test {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    cx.update(|cx| cx.quit());
                } else {
                    cx.update(|cx| cx.activate(true));
                }
            })
            .detach();
        });
        if has_failed.get() {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    }
}

/// There is no window that could say it.
fn explain() {
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr(),
        "Oriel could not open a window. It needs a graphics driver with Vulkan on Linux, \
         Direct3D 11 on Windows or Metal on macOS. Your vault was not changed."
    );
}
