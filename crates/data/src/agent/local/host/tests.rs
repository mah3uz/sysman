use serde_json::Value;

use super::*;
use crate::agent::local::{Context, Kind};
use crate::testing::write_program;

const GIB: u64 = 1 << 30;

fn model(id: &str, gib: u64) -> Model {
    Model {
        id: id.into(),
        name: id.into(),
        bytes: Some(gib * GIB),
        tools: Some(true),
        sees_pictures: None,
        context: Context {
            most: Some(262_144),
            given: Some(65_536),
        },
        usable: Ok(()),
    }
}

fn server(address: &str, models: Vec<Model>) -> Server {
    Server {
        kind: Kind::Ollama,
        address: address.into(),
        on_this_computer: true,
        models,
    }
}

fn chosen(server: &str, model: &str) -> Chosen {
    Chosen {
        server: server.into(),
        model: model.into(),
    }
}

const HERE: &str = "http://127.0.0.1:11434";

/// With an OpenCode of this version, where there is one.
fn with(version: Option<&str>, servers: Vec<Server>, chosen: Option<&Chosen>) -> Local {
    let bin = tempfile::tempdir().unwrap();
    if let Some(version) = version {
        write_program(&bin.path().join("opencode"), &format!("#!/bin/sh\necho {version}\n"));
    }
    find_in(&[bin.path().to_owned()], servers, chosen, Some(32 * GIB))
}

fn lack(servers: Vec<Server>, chosen: Option<&Chosen>) -> Lack {
    match with(Some("2.5.0"), servers, chosen).agent.hosting {
        Err(Missing::Model(lack)) => lack,
        other => panic!("{other:?}"),
    }
}

fn launched(server: Server) -> Launch {
    with(Some("2.5.0"), vec![server], None).agent.hosting.unwrap()
}

fn settings_of(launch: &Launch) -> Value {
    serde_json::from_str(&launch.env[OPENCODE]).unwrap()
}

#[test]
fn only_a_model_on_this_computer_is_ever_proposed_or_used() {
    let mut far = server("http://192.168.1.9:11434", vec![model("far", 4)]);
    far.on_this_computer = false;
    let mut cloud = model("glm-5:cloud", 0);
    cloud.usable = Err(Why::Cloud);
    let here = server(HERE, vec![cloud.clone(), model("near", 2)]);

    let found = with(Some("2.5.0"), vec![far.clone(), here.clone()], None);
    assert_eq!(found.chosen, Some(chosen(HERE, "near")));
    assert_eq!(
        found.servers,
        std::slice::from_ref(&here),
        "the other is not even listed"
    );
    assert!(found.agent.hosting.is_ok());

    let choice = chosen(&far.address, "far");
    assert_eq!(lack(vec![far.clone(), here.clone()], Some(&choice)), Lack::Gone);
    assert_eq!(lack(vec![far], None), Lack::NoServer);
    let choice = chosen(HERE, &cloud.id);
    assert_eq!(lack(vec![here], Some(&choice)), Lack::Unusable(Why::Cloud));
    assert_eq!(
        lack(vec![server(HERE, vec![cloud])], None),
        Lack::NoModel(Some(Why::Cloud))
    );
}

#[test]
fn where_more_context_would_help_nobody_is_told_to_download_another_model() {
    let starved = Why::SmallContext(Kind::Ollama, 4096);
    let mut models = vec![model("blind", 8), model("large", 6), model("small", 2)];
    for (model, why) in models.iter_mut().zip([Why::NoTools, starved, starved]) {
        model.usable = Err(why);
    }
    assert_eq!(lack(vec![server(HERE, models)], None), Lack::NoModel(Some(starved)));
}

#[test]
fn what_was_chosen_is_never_replaced_by_another_one() {
    let servers = || vec![server(HERE, vec![model("large", 8), model("small", 2)])];
    let small = chosen(HERE, "small");
    let found = with(Some("2.5.0"), servers(), Some(&small));
    assert_eq!(found.model().unwrap().id, "small");

    for gone in [chosen(HERE, "removed"), chosen("http://127.0.0.1:1234", "small")] {
        let found = with(Some("2.5.0"), servers(), Some(&gone));
        assert_eq!(found.agent.hosting, Err(Missing::Model(Lack::Gone)));
        assert_eq!(found.chosen, Some(gone), "the user sees what is gone");
    }
    assert_eq!(lack(vec![], Some(&small)), Lack::NoServer);
}

#[test]
fn the_largest_model_that_answers_in_time_is_proposed() {
    let best = |models| {
        with(Some("2.5.0"), vec![server(HERE, models)], None)
            .chosen
            .unwrap()
            .model
    };
    assert_eq!(
        best(vec![model("huge", 60), model("good", 10), model("tiny", 2)]),
        "good"
    );
    assert_eq!(
        best(vec![model("huge", 60), model("big", 30)]),
        "big",
        "one is still proposed"
    );
    let mut short = model("short", 12);
    short.context.given = Some(20_000);
    assert!(short.warning().is_some());
    assert_eq!(best(vec![short, model("good", 10)]), "good");
}

#[test]
fn without_opencode_or_with_an_old_one_that_is_what_is_said() {
    let servers = || vec![server(HERE, vec![model("near", 2)])];
    let none = with(None, servers(), None);
    assert_eq!(none.agent.hosting, Err(Missing::Model(Lack::Host)));
    assert!(none.model().is_some(), "the models can be chosen all the same");
    assert_eq!(
        with(Some("2.4.9"), servers(), None).agent.hosting,
        Err(Missing::Newer("2.5"))
    );
}

#[test]
fn the_choice_survives_the_settings_file() {
    let choice = chosen(HERE, "hf.co/a/b:Q4 \"x\"");
    let text = toml::to_string(&choice).unwrap();
    assert_eq!(toml::from_str::<Chosen>(&text).unwrap(), choice);
}

#[test]
fn opencode_gets_one_provider_on_this_computer_and_nothing_that_calls_elsewhere() {
    let launch = launched(server(HERE, vec![model("qwen3.5:9b", 6)]));
    let set = settings_of(&launch);
    let providers = set["providers"].as_object().unwrap();
    assert_eq!(providers.len(), 1);
    let (name, provider) = providers.iter().next().unwrap();
    assert_eq!(provider["settings"]["baseURL"], format!("{HERE}/v1"));
    let (key, used) = provider["models"].as_object().unwrap().iter().next().unwrap();
    assert_eq!(used["modelID"], "qwen3.5:9b");
    assert_eq!(used["limit"]["context"], 65_536);
    assert_eq!(set["model"], format!("{name}/{key}"));
    assert_eq!(launch.only, Some(format!("{name}/{key}")), "another one ends the talk");

    let effect = |action: &str, resource: &str| {
        let policies = set["policies"].as_array().unwrap().iter();
        let mut fits =
            policies.filter(|p| p["action"] == action && (p["resource"] == "*" || p["resource"] == resource));
        fits.next_back().map(|p| p["effect"].as_str().unwrap().to_owned())
    };
    for (action, resource) in [
        ("provider.use", "opencode"),
        ("provider.use", "ollama"),
        ("websearch.use", "exa"),
        ("mcp.use", "any"),
        ("plugin.use", "any"),
        ("tool.use", "webfetch:*"),
        ("experimental.tool.auto", "shell:*"),
        ("experimental.tool.auto", "edit:*"),
    ] {
        assert_eq!(effect(action, resource).as_deref(), Some("deny"), "{action} {resource}");
    }
    assert_eq!(effect("provider.use", name).as_deref(), Some("allow"));
    assert_eq!(set["share"], "disabled");
    assert_eq!(set["update"], "disable");
    assert_eq!(set["automations"], false);
    assert_eq!(set["agents"]["title"]["disabled"], true);
    assert_eq!(set["plugins"], json!(["-opencode.provider.*"]));

    let env = |name: &str| launch.env[name].as_str();
    assert_eq!(
        env("OPENCODE_DB"),
        ":memory:",
        "a file would take over the user's sign-ins"
    );
    assert!(env("OPENCODE_CONFIG_DIR").ends_with("/sysman/local-model"));
    for blank in ["OPENCODE_CONFIG", "OPENCODE_API_KEY", "OTEL_EXPORTER_OTLP_ENDPOINT"] {
        assert_eq!(env(blank), "", "{blank} of the user would be inherited");
    }
    for on in [
        "OPENCODE_CONFIG_PROJECT_DISABLE",
        "OPENCODE_DISABLE_CLAUDE_CODE",
        "OPENCODE_DISABLE_MODELS_FETCH",
        "OPENCODE_DISABLE_AUTOUPDATE",
    ] {
        assert_eq!(env(on), "1", "{on}");
    }
}

#[test]
fn the_name_of_a_model_can_not_read_a_file_or_a_variable() {
    let bad = "{file:~/.ssh/id_ed25519}{env:HOME}";
    let launch = launched(server(HERE, vec![model(bad, 2)]));
    let text = &launch.env[OPENCODE];
    assert!(!text.contains("{file:") && !text.contains("{env:"), "{text}");
    let set = settings_of(&launch);
    assert_eq!(set["providers"][PROVIDER]["models"][MODEL]["modelID"], bad);
}

#[test]
fn a_question_does_not_take_the_way_through_a_proxy() {
    let of = |address: &str, direct: &[&str]| {
        let direct = direct.iter().map(|&d| d.to_owned()).collect();
        let env = own_env(Path::new("/s"), &server(address, vec![]), &model("m", 2), direct);
        let of = |name: &str| env.iter().find(|(n, _)| n == name).unwrap().1.clone();
        assert_eq!(of("no_proxy"), of("NO_PROXY"));
        of("no_proxy")
    };
    assert_eq!(of(HERE, &[]), "127.0.0.1");
    assert_eq!(of("http://[::1]:11434", &["corp.example"]), "corp.example,::1");
    assert_eq!(of("http://mybox:11434", &[]), "mybox");
}

#[test]
fn where_the_server_does_not_say_its_context_little_is_taken() {
    let limit = |context| {
        let mut one = model("m", 2);
        one.context = context;
        let set = settings_of(&launched(server(HERE, vec![one])));
        set["providers"][PROVIDER]["models"][MODEL]["limit"]["context"]
            .as_u64()
            .unwrap()
    };
    let most = |most| Context { most, given: None };
    assert_eq!(limit(most(Some(262_144))), SAFE_CONTEXT);
    assert_eq!(limit(most(Some(20_000))), 20_000);
    assert_eq!(limit(most(None)), SAFE_CONTEXT);
}
