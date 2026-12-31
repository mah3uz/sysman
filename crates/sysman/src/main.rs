use gpui::{
    App, AppContext, Bounds, Entity, TitlebarOptions, WindowBounds, WindowDecorations, WindowOptions, px, size,
};
use gpui_component::Root;

use sysman::data::agent::keep;
use sysman::data::history::db_path;
use sysman::data::marks;
use sysman::request::{self, About, EventKey, EventKind, Request, Screen, Text, Token, UnitName};
use sysman::running::{self, Inbox, Message, Start};
use sysman::ui;
use sysman::ui::shell::Shell;

const USAGE: &str = "\
usage: sysman                          open sysman, or bring its window to the front
       sysman --open SCREEN            show disk, processes, logs or explorer
       sysman --open logs:SECONDS      show the log at a time, in Unix seconds
       sysman ask                      ask what is wrong with this computer
       sysman ask QUESTION             ask in your own words
       sysman ask --unit NAME [--user] ask about a service, of the system or your own
       sysman ask --pid NUMBER         ask about a process
       sysman ask --event KIND KEY     ask about an event of the history, as notifications do
       COMMAND 2>&1 | sysman ask       ask about what a command says
       sysman mark [WORDS]             remember this moment, without opening a window

sysman runs once: a second start hands its request to the window that is open.
A request only opens a screen and fills it in. It never changes anything.
A mark is a time and your words, kept in a file of sysman's own; delete it in the app.";

#[derive(Debug, PartialEq)]
enum Args {
    Ask(Request),
    AskInput,
    AskProcess(u32),
    Mark(String),
    Help,
    Bad(String),
}

fn parse_args(args: &[&str]) -> Args {
    let open = |screen| Args::Ask(Request::Open(screen));
    match args {
        [] => Args::Ask(Request::Raise),
        ["--help" | "-h"] | ["ask", "--help" | "-h"] => Args::Help,
        ["--open", "disk"] => open(Screen::Disk),
        ["--open", "processes"] => open(Screen::Processes),
        ["--open", "logs"] => open(Screen::Logs),
        ["--open", "explorer"] => open(Screen::Explorer),
        ["--open", name] => Screen::port(name)
            .or_else(|| Screen::logs_at(name))
            .map_or(Args::Bad(String::new()), open),
        ["ask"] => Args::AskInput,
        ["ask", "--pid", pid] => match pid.parse() {
            Ok(pid) => Args::AskProcess(pid),
            Err(_) => Args::Bad(format!("{pid} is not the number of a process")),
        },
        ["ask", "--event", kind, key] => event(kind, key),
        ["ask", "--unit", name] => unit(name, false),
        ["ask", "--unit", name, "--user"] | ["ask", "--user", "--unit", name] => unit(name, true),
        ["ask", "--", words @ ..] => question(words),
        ["ask", first, ..] if first.starts_with('-') => Args::Bad(String::new()),
        ["ask", words @ ..] => question(words),
        ["mark", "--help" | "-h"] => Args::Help,
        ["mark", "--", words @ ..] => Args::Mark(words.join(" ")),
        ["mark", first, ..] if first.starts_with('-') => Args::Bad(String::new()),
        ["mark", words @ ..] => Args::Mark(words.join(" ")),
        _ => Args::Bad(String::new()),
    }
}

fn unit(name: &str, user: bool) -> Args {
    match UnitName::try_from(name.to_owned()) {
        Ok(name) => Args::Ask(Request::Ask(About::Unit { name, user })),
        Err(e) => Args::Bad(format!("{name}: {e}")),
    }
}

fn event(kind: &str, key: &str) -> Args {
    match (EventKind::named(kind), EventKey::try_from(key.to_owned())) {
        (Some(kind), Ok(key)) => Args::Ask(Request::Ask(About::Event { kind, key })),
        _ => Args::Bad("that is not an event of the history".into()),
    }
}

fn question(words: &[&str]) -> Args {
    match Text::of(&words.join(" ")) {
        Some(text) => Args::Ask(Request::Ask(About::Question(text))),
        None => Args::Bad("the question is empty".into()),
    }
}

fn stop(why: &str) -> ! {
    eprintln!("{why}");
    std::process::exit(2)
}

fn mark(words: &str) {
    let now = jiff::Timestamp::now().as_second();
    match marks::add(&marks::path(), now, words) {
        Ok(mark) => println!("Marked {}.", marks::clock(mark.t, "%H:%M:%S")),
        Err(e) => stop(&format!("sysman: could not keep the mark: {e}")),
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
    let request = match parse_args(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        Args::Ask(request) => request,
        Args::AskInput => Request::Ask(request::from_standard_input().map_or(About::Nothing, About::Question)),
        Args::AskProcess(pid) => match Request::process(pid) {
            Some(request) => request,
            None => stop(&format!("sysman: there is no process {pid}")),
        },
        Args::Help => return println!("{USAGE}"),
        Args::Mark(words) => return mark(&words),
        Args::Bad(why) if why.is_empty() => stop(USAGE),
        Args::Bad(why) => stop(&format!("sysman: {why}\n\n{USAGE}")),
    };
    let message = Message {
        request,
        token: Token::from_environment(),
    };
    let (inbox, mut notice) = match running::start(&message) {
        Start::HandedOver => return,
        Start::Open { inbox, notice } => (inbox, notice),
    };
    let (place, missing) = message.request.arrive(&db_path());
    if let Some(missing) = missing {
        notice = Some(notice.map_or_else(|| missing.to_owned(), |n| format!("{n} {missing}")));
    }
    if let Some(notice) = &notice {
        eprintln!("sysman: {notice}");
    }
    gpui_platform::application()
        .with_assets(ui::Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            ui::theme::init(cx);
            ui::actions::install(cx);

            let shell = cx.new(|cx| Shell::new(place, cx));
            #[cfg(debug_assertions)]
            if std::env::var_os("SYSMAN_DEV_OPEN_AFTER_DATA").is_some() {
                open_when_ready(shell, inbox, notice, cx);
                return;
            }
            open(shell, inbox, notice, cx);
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
fn open_when_ready(shell: Entity<Shell>, inbox: Inbox, notice: Option<String>, cx: &mut App) {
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
        cx.update(|cx| open(shell, inbox, notice, cx));
    })
    .detach();
}

fn open(shell: Entity<Shell>, inbox: Inbox, notice: Option<String>, cx: &mut App) {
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
    let window = cx
        .open_window(options, |window, cx| {
            window.set_window_title("sysman");
            cx.new(|cx| Root::new(shell, window, cx))
        })
        .expect("open window");
    ui::requests::listen(inbox, notice, window.into(), cx);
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
        assert_eq!(parse_args(&[]), Args::Ask(Request::Raise));
        assert_eq!(parse_args(&["--help"]), Args::Help);
        for (screen, open) in [
            ("disk", Screen::Disk),
            ("processes", Screen::Processes),
            ("logs", Screen::Logs),
            ("explorer", Screen::Explorer),
        ] {
            assert_eq!(parse_args(&["--open", screen]), Args::Ask(Request::Open(open)));
        }
        for bad in [
            &["--open"][..],
            &["--open", "gpu"],
            &["--open", "disk", "logs"],
            &["disk"],
            &["--verbose"],
            &["ask", "--unti", "ssh"],
            &["ask", "--unit"],
            &["ask", "--unit", "../ssh"],
            &["ask", "--pid", "ssh"],
            &["ask", "--pid", "1", "2"],
            &["ask", "--user"],
            &["ask", ""],
        ] {
            assert!(matches!(parse_args(bad), Args::Bad(_)), "{bad:?}");
        }
    }

    #[test]
    fn a_question_needs_no_quotes_and_a_service_no_ending() {
        let words = |text| Args::Ask(Request::Ask(About::Question(Text::of(text).unwrap())));
        assert_eq!(parse_args(&["ask", "why", "is", "it slow"]), words("why is it slow"));
        assert_eq!(parse_args(&["ask", "--", "--open", "fails"]), words("--open fails"));
        assert_eq!(parse_args(&["ask"]), Args::AskInput);
        assert_eq!(parse_args(&["ask", "--pid", "7"]), Args::AskProcess(7));
        let service = |user| {
            let name = UnitName::try_from("ssh.service".to_owned()).unwrap();
            Args::Ask(Request::Ask(About::Unit { name, user }))
        };
        assert_eq!(parse_args(&["ask", "--unit", "ssh"]), service(false));
        assert_eq!(parse_args(&["ask", "--unit", "ssh", "--user"]), service(true));
    }

    // a shortcut passes whatever it is given, so nothing after `mark` may mean anything but words
    #[test]
    fn mark_takes_words_and_no_orders() {
        let mark = |words: &str| Args::Mark(words.into());
        assert_eq!(parse_args(&["mark"]), mark(""));
        assert_eq!(parse_args(&["mark", "it", "froze"]), mark("it froze"));
        assert_eq!(parse_args(&["mark", "--", "--delete"]), mark("--delete"));
        for wrong in [&["mark", "--delete", "1"][..], &["mark", "--list"]] {
            assert_eq!(parse_args(wrong), Args::Bad(String::new()), "{wrong:?}");
        }
    }

    #[test]
    fn a_notification_can_open_the_port_it_is_about_and_nothing_else_by_that_way() {
        assert_eq!(
            parse_args(&["--open", "port:8080"]),
            Args::Ask(Request::Open(Screen::Port(8080)))
        );
        for wrong in ["port:0", "port:70000", "port:", "port:80;id", "settings"] {
            assert_eq!(parse_args(&["--open", wrong]), Args::Bad(String::new()), "{wrong}");
        }
    }

    #[test]
    fn a_notification_asks_about_an_event_by_kind_and_key_only() {
        let asked = |kind, key: &str| {
            let key = EventKey::try_from(key.to_owned()).unwrap();
            Args::Ask(Request::Ask(About::Event { kind, key }))
        };
        for (name, kind) in [
            ("alert", EventKind::Alert),
            ("oom", EventKind::Oom),
            ("port", EventKind::Port),
            ("crash", EventKind::Crash),
            ("boot_end", EventKind::BootEnd),
        ] {
            assert_eq!(parse_args(&["ask", "--event", name, "--open"]), asked(kind, "--open"));
        }
        for wrong in [
            &["ask", "--event"][..],
            &["ask", "--event", "crash"],
            &["ask", "--event", "exec", "k"],
            &["ask", "--event", "crash", ""],
            &["ask", "--event", "crash", "a\nb"],
            &["ask", "--event", "crash", "k", "more"],
            &["ask", "--event", "crash", "k", "--send"],
        ] {
            assert!(matches!(parse_args(wrong), Args::Bad(_)), "{wrong:?}");
        }
        assert_eq!(
            parse_args(&["--open", "logs:1799000000"]),
            Args::Ask(Request::Open(Screen::logs_at("logs:1799000000").unwrap()))
        );
        assert_eq!(parse_args(&["--open", "logs:1;id"]), Args::Bad(String::new()));
    }
}
