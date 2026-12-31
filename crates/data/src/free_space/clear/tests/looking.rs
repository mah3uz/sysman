use super::*;

fn settings(f: &Fixture) -> PathBuf {
    let folder = f.path("home/code/app/.cargo");
    fs::create_dir_all(&folder).unwrap();
    folder.join("config.toml")
}

fn pipe(at: &Path) {
    assert!(Command::new("mkfifo").arg(at).status().unwrap().success());
}

#[test]
fn a_project_can_neither_hold_up_the_look_nor_fill_the_memory() {
    let f = fixture();
    cargo(&f, "", "");
    let id = project(&f);
    let file = settings(&f);
    let refused = || {
        let (tx, rx) = mpsc::channel();
        let env = f.env(&[]);
        thread::spawn(move || {
            let _ = tx.send(look(&env, &[developer::build_folders]));
        });
        let found = rx.recv_timeout(Duration::from_secs(10)).expect("the look never ends");
        let app = found.iter().find(|i| i.id == id).unwrap();
        app.warning.clone().unwrap_or_default()
    };
    assert_eq!(refused(), "");
    pipe(&file);
    assert!(refused().contains("can't be understood"));
    fs::remove_file(&file).unwrap();
    symlink("/dev/full", &file).unwrap();
    assert!(refused().contains("can't be understood"));
    fs::remove_file(&file).unwrap();
    fs::write(&file, " ".repeat(MB + 1)).unwrap();
    assert!(refused().contains("can't be understood"));
    fs::remove_file(&file).unwrap();

    let tag = f.path("home/code/app/target/CACHEDIR.TAG");
    fs::remove_file(&tag).unwrap();
    pipe(&tag);
    assert!(refused().contains("Nothing in it says that cargo made it"));
}

#[test]
fn cargo_gets_no_more_memory_than_it_needs_and_downloads_nothing() {
    let f = fixture();
    let says = "echo \"error: $(ulimit -v) $RUSTUP_AUTO_INSTALL\" >&2; exit 1";
    cargo(&f, says, "");
    let app = item(&f, &project(&f));
    let why = app.warning.unwrap();
    assert!(why.ends_with(&format!("error: {} 0", 2 << 20)), "{why}");
}

#[test]
fn all_projects_together_get_one_time_limit() {
    let f = fixture();
    cargo(&f, "sleep 5", "");
    for n in 0..6 {
        f.text(&format!("home/code/p{n}/Cargo.toml"), "");
        f.write(&format!("home/code/p{n}/target/debug/app"), 2 * MB);
        f.text(&format!("home/code/p{n}/target/debug/app.d"), "");
        f.text(&format!("home/code/p{n}/target/CACHEDIR.TAG"), TAG);
    }
    let mut env = f.env(&[]);
    env.limit = Duration::from_millis(400);
    let began = Instant::now();
    let found = look(&env, &[developer::build_folders]);
    // every one that waits its own turn would take the limit again
    assert!(began.elapsed() < Duration::from_millis(1200), "{:?}", began.elapsed());
    assert_eq!(found.len(), 6);
    assert!(
        found
            .iter()
            .all(|i| i.warning.as_ref().unwrap().contains("took too long"))
    );
}

#[test]
fn a_name_that_turns_the_text_around_is_spelled_out_in_the_line_to_copy() {
    let line = line("cargo", &cargo::words(Path::new("/home/me/a\u{202e}gnp/target")));
    assert!(
        !line.contains('\u{202e}') && line.contains(r"a\xe2\x80\xaegnp"),
        "{line}"
    );
}
