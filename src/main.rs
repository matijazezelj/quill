use std::path::PathBuf;

use muda::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder};
use tao::window::{Window, WindowBuilder};
use wry::{PermissionResponse, Rect, WebView, WebViewBuilder, WebViewBuilderExtDarwin};

const APP_NAME: &str = "quill";
const START_URL: &str = "about:blank";
// Fixed so every launch and every tab opens the same persistent WebKit store.
const DATA_STORE_ID: [u8; 16] = [
    0x7a, 0x51, 0x2c, 0x0e, 0x93, 0x4b, 0x4f, 0x1d, 0xa6, 0x38, 0x5e, 0xc2, 0x81, 0x0b, 0xd4, 0x6f,
];

#[derive(Debug)]
enum UserEvent {
    Menu(MenuId),
}

fn data_dir() -> PathBuf {
    let base = directories::BaseDirs::new().expect("no home directory");
    let dir = base.data_dir().join(APP_NAME);
    std::fs::create_dir_all(&dir).expect("cannot create data dir");
    dir
}

fn is_allowed_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower == "about:blank"
}

fn start_url() -> String {
    let Some(arg) = std::env::args().nth(1) else {
        return START_URL.to_string();
    };
    let url = if arg.contains("://") || arg == "about:blank" {
        arg
    } else {
        format!("https://{arg}")
    };
    if is_allowed_url(&url) {
        url
    } else {
        eprintln!("{APP_NAME}: refused start URL {url}");
        START_URL.to_string()
    }
}

fn build_menu(close_tab: &MenuItem) -> Menu {
    let app = Submenu::with_items(
        APP_NAME,
        true,
        &[
            &PredefinedMenuItem::about(None, None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::hide(None),
            &PredefinedMenuItem::hide_others(None),
            &PredefinedMenuItem::show_all(None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::quit(None),
        ],
    )
    .unwrap();
    let file = Submenu::with_items("File", true, &[close_tab]).unwrap();
    let edit = Submenu::with_items(
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(None),
            &PredefinedMenuItem::redo(None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::cut(None),
            &PredefinedMenuItem::copy(None),
            &PredefinedMenuItem::paste(None),
            &PredefinedMenuItem::select_all(None),
        ],
    )
    .unwrap();
    let view = Submenu::with_items("View", true, &[&PredefinedMenuItem::fullscreen(None)]).unwrap();
    let window =
        Submenu::with_items("Window", true, &[&PredefinedMenuItem::minimize(None)]).unwrap();
    Menu::with_items(&[&app, &file, &edit, &view, &window]).unwrap()
}

fn content_bounds(window: &Window) -> Rect {
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: LogicalSize::new(size.width, size.height).into(),
    }
}

fn build_tab(window: &Window, url: &str) -> wry::Result<WebView> {
    WebViewBuilder::new()
        .with_url(url)
        .with_bounds(content_bounds(window))
        .with_data_store_identifier(DATA_STORE_ID)
        .with_devtools(cfg!(debug_assertions))
        .with_permission_handler(|kind| {
            eprintln!("{APP_NAME}: denied permission request: {kind:?}");
            PermissionResponse::Deny
        })
        .with_navigation_handler(|url| {
            let ok = is_allowed_url(&url);
            if !ok {
                eprintln!("{APP_NAME}: refused navigation to {url}");
            }
            ok
        })
        .build_as_child(window)
}

fn main() {
    let _data_dir = data_dir();

    let event_loop: EventLoop<UserEvent> = EventLoopBuilder::with_user_event().build();
    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
        let _ = proxy.send_event(UserEvent::Menu(event.id));
    })));

    let close_tab = MenuItem::new("Close Tab", true, Some("CmdOrCtrl+W".parse().unwrap()));
    let menu = build_menu(&close_tab);

    let window = WindowBuilder::new()
        .with_title(APP_NAME)
        .with_inner_size(LogicalSize::new(1200.0, 800.0))
        .build(&event_loop)
        .expect("cannot create window");
    let mut tab = Some(build_tab(&window, &start_url()).expect("cannot create webview"));

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => menu.init_for_nsapp(),
            Event::WindowEvent {
                event: WindowEvent::Resized(_),
                ..
            } => {
                if let Some(tab) = &tab {
                    let _ = tab.set_bounds(content_bounds(&window));
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *control_flow = ControlFlow::Exit,
            Event::UserEvent(UserEvent::Menu(id)) if id == *close_tab.id() => {
                tab = None;
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}
