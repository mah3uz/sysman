use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use super::*;

type Asked = Arc<Mutex<Vec<String>>>;

struct Made {
    address: String,
    asked: Asked,
}

/// Answers on a free port with what `answer` gives for "GET /path" or "POST /path body".
fn made(answer: impl Fn(&str) -> (u16, String) + Send + Sync + 'static) -> Made {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let asked = Asked::default();
    let seen = asked.clone();
    let answer = Arc::new(answer);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (seen, answer) = (seen.clone(), answer.clone());
            thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut request = line.split(' ').take(2).collect::<Vec<_>>().join(" ");
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if let Some(n) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    if header.trim().is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                if length > 0 {
                    request = format!("{request} {}", String::from_utf8(body).unwrap());
                }
                seen.lock().unwrap().push(request.clone());
                let (status, body) = answer(&request);
                let location = if status == 302 {
                    format!("Location: {body}\r\n")
                } else {
                    String::new()
                };
                let head = format!(
                    "HTTP/1.1 {status} X\r\n{location}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let mut stream = reader.into_inner();
                stream.write_all(head.as_bytes()).ok();
                stream.write_all(body.as_bytes()).ok();
            });
        }
    });
    Made { address, asked }
}

fn routes(table: Vec<(&'static str, Value)>) -> Made {
    made(
        move |request| match table.iter().find(|(start, _)| request.starts_with(start)) {
            Some((_, body)) => (200, body.to_string()),
            None => (404, String::new()),
        },
    )
}

fn nobody() -> String {
    format!(
        "http://{}",
        TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap()
    )
}

fn ask(ollama: Option<&Made>, lm_studio: Option<&Made>, llama_cpp: &[&Made]) -> Vec<Server> {
    let places = Places {
        ollama_host: ollama.map_or_else(nobody, |m| m.address.clone()),
        lm_studio: lm_studio.map_or_else(nobody, |m| m.address.clone()),
        llama_cpp: llama_cpp.iter().map(|m| m.address.clone()).collect(),
    };
    find(places, BUDGET)
}

fn tag(name: &str, size: u64) -> Value {
    json!({"name": name, "model": name, "size": size, "digest": "0a8c"})
}

fn shown(capabilities: &[&str], most: u64) -> Value {
    json!({
        "capabilities": capabilities,
        "model_info": {"general.architecture": "qwen3", "qwen3.context_length": most},
    })
}

fn by_id<'a>(server: &'a Server, id: &str) -> &'a Model {
    server.models.iter().find(|m| m.id == id).unwrap()
}

#[test]
fn something_else_on_port_8080_is_no_model_server() {
    let page = made(|_| (200, "<html>my web app</html>".into()));
    let other = routes(vec![(
        "GET /v1/models",
        json!({"data": [{"id": "gpt", "owned_by": "a-proxy"}]}),
    )]);
    let empty = routes(vec![("GET /v1/models", json!({"data": []}))]);
    // llama.cpp also answers Ollama's path, with a size that is a string.
    let not_ollama = routes(vec![("GET /api/tags", json!({"models": [{"name": "m", "size": ""}]}))]);
    assert_eq!(ask(Some(&not_ollama), Some(&page), &[&page, &other, &empty]), []);
}

#[test]
fn a_cloud_model_never_counts_as_local_and_is_not_asked_about() {
    let mut by_host = tag("far:latest", 300);
    by_host["remote_host"] = json!("https://ollama.com:443");
    let mut by_model = tag("alias:latest", 300);
    by_model["remote_model"] = json!("big");
    let tags = json!({"models": [by_host, by_model, tag("gpt-oss:120b-cloud", 300), tag("late:1b", 5), tag("qwen3.5:9b", 10)]});
    let server = made(move |request| match request {
        "GET /api/tags" => (200, tags.to_string()),
        r if r.contains("late:1b") => {
            let mut late = shown(&["completion", "tools"], 100_000);
            late["remote_host"] = json!("https://ollama.com:443");
            (200, late.to_string())
        }
        r if r.starts_with("POST /api/show") => (200, shown(&["completion", "tools"], 100_000).to_string()),
        _ => (404, String::new()),
    });
    let found = ask(Some(&server), None, &[]);
    for id in ["far:latest", "alias:latest", "gpt-oss:120b-cloud", "late:1b"] {
        assert_eq!(by_id(&found[0], id).usable, Err(Why::Cloud), "{id}");
    }
    assert_eq!(found[0].models[0].id, "qwen3.5:9b");
    assert_eq!(by_id(&found[0], "qwen3.5:9b").usable, Ok(()));
    let shows = server
        .asked
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.starts_with("POST"))
        .count();
    assert_eq!(shows, 2);
}

#[test]
fn an_ollama_host_elsewhere_is_told_and_is_read_as_ollama_reads_it() {
    for (value, address, here) in [
        ("", "http://127.0.0.1:11434", true),
        ("0.0.0.0", "http://127.0.0.1:11434", true),
        ("\"0.0.0.0:8000\"", "http://127.0.0.1:8000", true),
        ("[::]:11434", "http://[::1]:11434", true),
        ("::1", "http://[::1]:11434", true),
        (":9000", "http://127.0.0.1:9000", true),
        ("localhost", "http://localhost:11434", true),
        ("http://127.0.0.2", "http://127.0.0.2:80", true),
        ("192.168.1.5", "http://192.168.1.5:11434", false),
        (
            "https://models.example.org/ollama/",
            "https://models.example.org:443/ollama",
            false,
        ),
        ("ollama.com", "https://ollama.com:443", false),
        ("localhost.example.org:1", "http://localhost.example.org:1", false),
        ("127.0.0.1:1@example.org", "http://127.0.0.1:11434", true),
    ] {
        assert_eq!(ollama_address(value), (address.to_owned(), here), "{value}");
    }
}

#[test]
fn a_silent_server_does_not_hold_the_others_up_beyond_the_limit() {
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let good = routes(vec![("GET /api/tags", json!({"models": [tag("a:1b", 1)]}))]);
    let slow_details = made(|request| {
        if request.starts_with("POST") {
            thread::sleep(Duration::from_secs(5));
        }
        (200, json!({"models": [tag("b:1b", 1)]}).to_string())
    });
    for ollama in [good, slow_details] {
        let places = Places {
            ollama_host: ollama.address.clone(),
            lm_studio: format!("http://{}", silent.local_addr().unwrap()),
            llama_cpp: Vec::new(),
        };
        let start = Instant::now();
        let found = find(places, Duration::from_millis(1000));
        assert!(start.elapsed() < Duration::from_millis(1300), "{:?}", start.elapsed());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].models[0].tools, None);
    }
}

#[test]
fn a_broken_or_huge_answer_or_a_redirect_costs_only_that_server() {
    let good = routes(vec![("GET /api/tags", json!({"models": []}))]);
    let broken = made(|_| (200, "{\"models\": [".into()));
    let huge = made(|_| (200, format!("{{\"data\": []{}}}", " ".repeat(5 << 20))));
    let elsewhere = routes(vec![(
        "GET /v1/models",
        json!({"data": [{"id": "m", "owned_by": "llamacpp"}]}),
    )]);
    let to = format!("{}/v1/models", elsewhere.address);
    let redirect = made(move |_| (302, to.clone()));
    let found = ask(Some(&good), Some(&broken), &[&huge, &redirect]);
    assert_eq!(found.iter().map(|s| s.kind).collect::<Vec<_>>(), [Kind::Ollama]);
    assert!(elsewhere.asked.lock().unwrap().is_empty());
}

#[test]
fn a_model_without_tools_or_that_only_embeds_says_why() {
    let tags = json!({"models": [tag("plain:1b", 9), tag("embed:1b", 8), tag("old:1b", 7)]});
    let server = made(move |request| match request {
        "GET /api/tags" => (200, tags.to_string()),
        r if r.contains("plain") => (200, shown(&["completion", "vision"], 100_000).to_string()),
        r if r.contains("embed") => (200, shown(&["embedding"], 2048).to_string()),
        r if r.starts_with("POST") => (500, String::new()),
        _ => (404, String::new()),
    });
    let found = ask(Some(&server), None, &[]);
    let plain = by_id(&found[0], "plain:1b");
    assert_eq!((plain.usable, plain.sees_pictures), (Err(Why::NoTools), Some(true)));
    assert!(Why::NoTools.text().contains("can't use tools"));
    assert_eq!(by_id(&found[0], "embed:1b").usable, Err(Why::Embedding));
    let old = by_id(&found[0], "old:1b");
    assert_eq!((old.usable, old.tools), (Ok(()), None));
    assert!(old.warning().unwrap().contains("did not say"));
}

#[test]
fn too_little_context_is_refused_and_little_context_warns() {
    let names = ["four:1b", "some:1b", "much:1b", "set:1b", "unknown:1b", "tiny:1b"];
    let tags = json!({"models": names.map(|n| tag(n, 1))});
    let ps = json!({"models": [
        {"name": "four:1b", "context_length": 4096},
        {"name": "some:1b", "context_length": 16384},
        {"name": "much:1b", "context_length": 32768},
    ]});
    let server = made(move |request| match request {
        "GET /api/tags" => (200, tags.to_string()),
        "GET /api/ps" => (200, ps.to_string()),
        r if r.contains("tiny") => (200, shown(&["completion", "tools"], 8192).to_string()),
        r if r.contains("set:1b") => {
            let mut set = shown(&["completion", "tools"], 100_000);
            set["serving_context_length"] = json!(8000);
            (200, set.to_string())
        }
        r if r.starts_with("POST") => (200, shown(&["completion", "tools"], 100_000).to_string()),
        _ => (404, String::new()),
    });
    let found = ask(Some(&server), None, &[]);
    let four = by_id(&found[0], "four:1b");
    assert_eq!(four.usable, Err(Why::SmallContext(Kind::Ollama, 4096)));
    assert!(four.usable.unwrap_err().text().contains("OLLAMA_CONTEXT_LENGTH"));
    let some = by_id(&found[0], "some:1b");
    assert!(some.usable.is_ok() && some.warning().unwrap().contains("16384"));
    assert_eq!(by_id(&found[0], "much:1b").warning(), None);
    assert_eq!(
        by_id(&found[0], "set:1b").usable,
        Err(Why::SmallContext(Kind::Ollama, 8000))
    );
    let unknown = by_id(&found[0], "unknown:1b");
    assert_eq!(
        unknown.context,
        Context {
            most: Some(100_000),
            given: None
        }
    );
    assert_eq!(by_id(&found[0], "tiny:1b").usable, Err(Why::SmallModel(8192)));
}

#[test]
fn lm_studio_gives_the_context_of_what_is_loaded_and_usable_larger_models_come_first() {
    let llm = |key: &str, size: u64, tools: bool, loaded: Value| {
        json!({
            "type": "llm", "key": key, "display_name": key.to_uppercase(), "size_bytes": size,
            "loaded_instances": loaded, "max_context_length": 131_072,
            "capabilities": {"vision": true, "trained_for_tool_use": tools},
        })
    };
    let list = json!({"models": [
        llm("small", 1, true, json!([])),
        llm("no-tools", 100, false, json!([])),
        llm("big", 50, true, json!([])),
        llm("short", 60, true, json!([{"id": "short", "config": {"context_length": 4096}}])),
        {"type": "embedding", "key": "nomic", "size_bytes": 2, "max_context_length": 2048},
    ]});
    let server = routes(vec![("GET /api/v1/models", list)]);
    let found = ask(None, Some(&server), &[]);
    let order: Vec<_> = found[0].models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(order, ["big", "small", "no-tools", "short", "nomic"]);
    assert_eq!(by_id(&found[0], "big").name, "BIG");
    assert_eq!(
        by_id(&found[0], "short").usable,
        Err(Why::SmallContext(Kind::LmStudio, 4096))
    );
    assert_eq!(by_id(&found[0], "nomic").usable, Err(Why::Embedding));
}

#[test]
fn a_single_llama_server_tells_tools_and_context_in_props() {
    let server = routes(vec![
        (
            "GET /v1/models",
            json!({"data": [{"id": "../models/Qwen-9B.gguf", "owned_by": "llamacpp",
                "meta": {"n_ctx": 4096, "n_ctx_train": 131_072, "size": 77}}]}),
        ),
        (
            "GET /props",
            json!({"default_generation_settings": {"n_ctx": 24_000}, "modalities": {"vision": false},
                "chat_template_caps": {"supports_tools": true}}),
        ),
    ]);
    let found = ask(None, None, &[&server]);
    let model = &found[0].models[0];
    assert_eq!((model.name.as_str(), model.bytes), ("Qwen-9B", Some(77)));
    assert_eq!((model.tools, model.sees_pictures), (Some(true), Some(false)));
    assert_eq!(
        model.context,
        Context {
            most: Some(131_072),
            given: Some(24_000)
        }
    );
}

#[test]
fn a_llama_router_is_never_asked_in_a_way_that_loads_a_model() {
    let listed = |id: &str, status: &str| {
        json!({"id": id, "owned_by": "llamacpp", "status": {"value": status}, "context_length": 40_000,
            "architecture": {"input_modalities": ["text", "image"]}})
    };
    let list =
        json!({"data": [listed("org/on:Q4", "loaded"), listed("off", "unloaded"), listed("half", "downloading")]});
    let server = routes(vec![
        ("GET /v1/models", list),
        (
            "GET /props?model=",
            json!({"chat_template_caps": {"supports_tools": false}}),
        ),
        (
            "GET /props",
            json!({"role": "router", "default_generation_settings": {"n_ctx": 0}}),
        ),
    ]);
    let found = ask(None, None, &[&server]);
    assert_eq!(found[0].models.len(), 2);
    assert_eq!(by_id(&found[0], "org/on:Q4").usable, Err(Why::NoTools));
    let off = by_id(&found[0], "off");
    assert_eq!(
        (off.tools, off.context, off.sees_pictures),
        (None, Context::default(), Some(true))
    );
    let asked = server.asked.lock().unwrap();
    let about: Vec<_> = asked.iter().filter(|r| r.contains("model=")).collect();
    assert_eq!(about, ["GET /props?model=org%2Fon%3AQ4&autoload=false"]);
}

#[test]
fn names_from_a_server_carry_nothing_hidden_and_stay_short() {
    let long = "x".repeat(1000);
    let list = json!({"models": [
        {"type": "llm", "key": "ok", "display_name": "a\u{1b}[31m\n\u{202e}b"},
        {"type": "llm", "key": "long", "display_name": long},
        {"type": "llm", "key": "hid\u{200b}den"},
    ]});
    let server = routes(vec![("GET /api/v1/models", list)]);
    let found = ask(None, Some(&server), &[]);
    assert_eq!(found[0].models.len(), 2);
    assert_eq!(by_id(&found[0], "ok").name, "a[31mb");
    assert_eq!(by_id(&found[0], "long").name.len(), NAME_MAX);
}

#[test]
fn no_more_than_200_models_are_asked_about() {
    let models: Vec<Value> = (0..230).map(|n| tag(&format!("m{n}:1b"), 1)).collect();
    let tags = json!({"models": models});
    let server = made(move |request| match request {
        "GET /api/tags" => (200, tags.to_string()),
        r if r.starts_with("POST /api/show") => (200, shown(&["completion", "tools"], 100_000).to_string()),
        _ => (404, String::new()),
    });
    let found = ask(Some(&server), None, &[]);
    assert_eq!(found[0].models.len(), 230);
    let asked = server.asked.lock().unwrap();
    assert_eq!(
        asked.iter().filter(|r| r.starts_with("POST /api/show")).count(),
        DETAILS_MAX
    );
    assert!(
        asked
            .iter()
            .all(|r| r.starts_with("GET ") || r.starts_with("POST /api/show "))
    );
}
