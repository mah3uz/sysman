use gpui::{
    App, AppContext, Bounds, Entity, TitlebarOptions, WindowBounds, WindowDecorations, WindowOptions, px, size,
};
use gpui_component::Root;

use sysman::data::agent::keep;
use sysman::ui;
use sysman::ui::shell::{Shell, Tab};

const USAGE: &str = "usage: sysman [--open disk|processes|logs|explorer]";

#[derive(Debug, PartialEq)]
enum Args {
    Run(Option<Tab>),
    Help,
    Bad,
}

fn parse_args(args: &[&str]) -> Args {
    match args {
        [] => Args::Run(None),
        ["--help"] => Args::Help,
        ["--open", screen] => match *screen {
            "disk" => Args::Run(Some(Tab::Disk)),
            "processes" => Args::Run(Some(Tab::Processes)),
            "logs" => Args::Run(Some(Tab::Logs)),
            "explorer" => Args::Run(Some(Tab::Explorer)),
            _ => Args::Bad,
        },
        _ => Args::Bad,
    }
}

fn main() {
    let args: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if args.first().is_some_and(|a| a == keep::ARGUMENT) {
        keep::run();
    }
    let tab = match parse_args(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        Args::Run(tab) => tab,
        Args::Help => return println!("{USAGE}"),
        Args::Bad => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    gpui_platform::application()
        .with_assets(ui::Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            ui::theme::init(cx);
            ui::actions::install(cx);

            let shell = cx.new(|cx| Shell::new(tab, cx));
            #[cfg(debug_assertions)]
            if std::env::var_os("SYSMAN_DEV_OPEN_AFTER_DATA").is_some() {
                open_when_ready(shell, cx);
                return;
            }
            open(shell, cx);
            #[cfg(debug_assertions)]
            match std::env::var("SYSMAN_DEV_SETTINGS").as_deref() {
                Ok("connections") => sysman::ui::settings::open_connections(cx),
                Ok(_) => sysman::ui::settings::open(cx),
                Err(_) => {}
            }
        });
}

/// Development aid: a locked Hyprland session draws only a window's first frame, so open once that frame has data.
#[cfg(debug_assertions)]
fn open_when_ready(shell: Entity<Shell>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let started = std::time::Instant::now();
        while !cx.update(|cx| shell.read(cx).ready(cx)) {
            if started.elapsed() > std::time::Duration::from_secs(20) {
                eprintln!("SYSMAN_DEV_OPEN_AFTER_DATA: not ready after 20 s (no daemon, or SYSMAN_DEV_SELECT matches nothing); opening anyway");
                break;
            }
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
        }
        cx.update(|cx| open(shell, cx));
    })
    .detach();
}

fn open(shell: Entity<Shell>, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1280.), px(720.)),
            cx,
        ))),
        window_min_size: Some(size(px(860.), px(520.))),
        titlebar: Some(TitlebarOptions {
            title: Some("sysman".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        app_id: Some(app_id()),
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        window.set_window_title("sysman");
        cx.new(|cx| Root::new(shell, window, cx))
    })
    .expect("open window");
    cx.activate(true);
}

/// Debug builds can take another app id so a compositor rule can route test windows off-screen.
fn app_id() -> String {
    #[cfg(debug_assertions)]
    if let Ok(id) = std::env::var("SYSMAN_DEV_APP_ID") {
        return id;
    }
    "sysman".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_known_screens_open_and_anything_else_is_refused() {
        assert_eq!(parse_args(&[]), Args::Run(None));
        assert_eq!(parse_args(&["--help"]), Args::Help);
        for (screen, tab) in [
            ("disk", Tab::Disk),
            ("processes", Tab::Processes),
            ("logs", Tab::Logs),
            ("explorer", Tab::Explorer),
        ] {
            assert_eq!(parse_args(&["--open", screen]), Args::Run(Some(tab)));
        }
        for bad in [
            &["--open"][..],
            &["--open", "gpu"],
            &["--open", "disk", "logs"],
            &["disk"],
            &["--verbose"],
        ] {
            assert_eq!(parse_args(bad), Args::Bad, "{bad:?}");
        }
    }
}
