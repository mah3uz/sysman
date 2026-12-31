//! Model servers that already run on this computer, asked only what changes and loads nothing.

use std::net::IpAddr;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use ureq::Agent;
use ureq::tls::{Certificate, RootCerts, TlsConfig};

use crate::text::invisible;

const BUDGET: Duration = Duration::from_secs(2);
const ANSWER_MAX: u64 = 4 << 20;
const DETAILS_MAX: usize = 200;
const AT_ONCE: usize = 8;
const NAME_MAX: usize = 200;
const ID_MAX: usize = 512;
const TOO_LITTLE: u64 = 16_000;
const LITTLE: u64 = 32_000;

const MORE_CONTEXT: &str = "To give Ollama more context, move the context length slider in the settings of the Ollama \
     app to 32k or more, or start the server with: OLLAMA_CONTEXT_LENGTH=64000 ollama serve\n\
     Where Ollama runs as a system service: run \"sudo systemctl edit ollama\", add \
     Environment=\"OLLAMA_CONTEXT_LENGTH=64000\" under [Service], then run \"sudo systemctl restart ollama\".";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ollama,
    LmStudio,
    LlamaCpp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub kind: Kind,
    /// Scheme, host and port, and the path if `OLLAMA_HOST` has one.
    pub address: String,
    /// When false, questions leave this computer.
    pub on_this_computer: bool,
    /// The usable ones first, then the larger first.
    pub models: Vec<Model>,
}

/// In tokens; `None` is not known.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Context {
    pub most: Option<u64>,
    pub given: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    /// What the server calls it, to be sent back to it.
    pub id: String,
    pub name: String,
    pub bytes: Option<u64>,
    pub tools: Option<bool>,
    pub sees_pictures: Option<bool>,
    pub context: Context,
    pub usable: Result<(), Why>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Cloud,
    Embedding,
    NoTools,
    /// The model itself cannot hold more.
    SmallModel(u64),
    /// The server gives less than the model could hold.
    SmallContext(Kind, u64),
}

impl Why {
    pub fn text(&self) -> String {
        match *self {
            Self::Cloud => "This model runs on the servers of Ollama, not on this computer, so your questions would \
                            leave it. Choose one that is downloaded here."
                .into(),
            Self::Embedding => "This model only turns text into numbers for searching and cannot answer. Choose \
                                another."
                .into(),
            Self::NoTools => "This model can't use tools, so it can't look into the computer. Choose another, such \
                              as qwen3.5:9b or gemma4:12b."
                .into(),
            Self::SmallModel(tokens) => format!(
                "This model can hold only {tokens} tokens at once, and at least {TOO_LITTLE} are needed. Choose \
                 another."
            ),
            Self::SmallContext(kind, tokens) => {
                let what = match kind {
                    Kind::Ollama => MORE_CONTEXT,
                    Kind::LmStudio => "Load it again in LM Studio with a context length of 32768 or more.",
                    Kind::LlamaCpp => "Start llama.cpp again with -c 32768 or more.",
                };
                format!(
                    "The server gives this model only {tokens} tokens of context, and at least {TOO_LITTLE} are \
                     needed. {what}"
                )
            }
        }
    }
}

impl Model {
    /// What to say about a model that is usable all the same.
    pub fn warning(&self) -> Option<String> {
        self.usable.ok()?;
        match self.context.given.or(self.context.most) {
            Some(tokens) if tokens < LITTLE => Some(format!(
                "This model has little context ({tokens} tokens). Long questions may lose their beginning."
            )),
            _ if self.tools.is_none() => Some("The server did not say whether this model can use tools.".into()),
            _ => None,
        }
    }
}

/// The words that tell how to give Ollama more context. sysman changes nothing there.
pub fn more_context() -> &'static str {
    MORE_CONTEXT
}

struct Places {
    ollama_host: String,
    lm_studio: String,
    llama_cpp: Vec<String>,
}

/// Blocks for at most two seconds.
pub fn servers() -> Vec<Server> {
    let places = Places {
        ollama_host: std::env::var("OLLAMA_HOST").unwrap_or_default(),
        lm_studio: "http://127.0.0.1:1234".into(),
        llama_cpp: vec!["http://127.0.0.1:9931".into(), "http://127.0.0.1:8080".into()],
    };
    find(places, BUDGET)
}

fn find(places: Places, budget: Duration) -> Vec<Server> {
    let start = Instant::now();
    // Requests stop a little early, so what did answer is still handed over in time.
    let until = start + budget * 9 / 10;
    let (ollama, here) = ollama_address(&places.ollama_host);
    let mut asked = vec![(Kind::Ollama, ollama, here), (Kind::LmStudio, places.lm_studio, true)];
    asked.extend(places.llama_cpp.into_iter().map(|a| (Kind::LlamaCpp, a, true)));

    let (tx, rx) = mpsc::channel();
    let mut found: Vec<Option<Server>> = asked.iter().map(|_| None).collect();
    for (at, (kind, address, on_this_computer)) in asked.into_iter().enumerate() {
        let tx = tx.clone();
        // Detached: a name server that does not answer cannot be interrupted.
        thread::spawn(move || {
            let asker = Asker::new(&address, on_this_computer, until);
            let models = match kind {
                Kind::Ollama => ollama_models(&asker),
                Kind::LmStudio => lm_studio_models(&asker),
                Kind::LlamaCpp => llama_cpp_models(&asker),
            };
            let server = models.map(|mut models| {
                for model in &mut models {
                    judge(kind, model);
                }
                models.sort_by_key(|m| (m.usable.is_err(), std::cmp::Reverse(m.bytes)));
                Server {
                    kind,
                    address,
                    on_this_computer,
                    models,
                }
            });
            tx.send((at, server)).ok();
        });
    }
    drop(tx);
    while let Ok((at, server)) = rx.recv_timeout(budget.saturating_sub(start.elapsed())) {
        found[at] = server;
    }
    found.into_iter().flatten().collect()
}

/// `OLLAMA_HOST` as Ollama's own client reads it, and whether that is this computer.
fn ollama_address(value: &str) -> (String, bool) {
    let value = value.trim().trim_matches(['"', '\'']);
    let (scheme, rest, default) = match value.split_once("://") {
        Some(("http", rest)) => ("http", rest, 80),
        Some(("https", rest)) => ("https", rest, 443),
        Some((_, rest)) => ("http", rest, 11434),
        None if value == "ollama.com" => ("https", "ollama.com:443", 11434),
        None => ("http", value, 11434),
    };
    let (hostport, path) = rest.split_once('/').unwrap_or((rest, ""));
    let split = match hostport.strip_prefix('[') {
        Some(inside) => inside.split_once("]:"),
        None => hostport.rsplit_once(':').filter(|(host, _)| !host.contains(':')),
    };
    let (host, port) = match split {
        Some((host, port)) => (host, port.parse().unwrap_or(default)),
        None => (hostport.trim_matches(['[', ']']), default),
    };
    let (host, here) = match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) if ip.is_unspecified() => ("127.0.0.1".to_owned(), true),
        Ok(IpAddr::V6(ip)) if ip.is_unspecified() => ("::1".to_owned(), true),
        Ok(ip) => (ip.to_string(), ip.to_canonical().is_loopback()),
        Err(_) if host.is_empty() => ("127.0.0.1".to_owned(), true),
        Err(_) => (host.to_owned(), host.eq_ignore_ascii_case("localhost")),
    };
    let host = if host.contains(':') { format!("[{host}]") } else { host };
    let path = path.trim_end_matches('/');
    let slash = if path.is_empty() { "" } else { "/" };
    (format!("{scheme}://{host}:{port}{slash}{path}"), here)
}

struct Asker {
    agent: Agent,
    address: String,
    until: Instant,
}

impl Asker {
    fn new(address: &str, here: bool, until: Instant) -> Self {
        let certificates = if address.starts_with("https:") {
            rustls_native_certs::load_native_certs().certs
        } else {
            Vec::new()
        };
        let certificates = certificates.iter().map(|c| Certificate::from_der(c).to_owned());
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::Specific(Arc::new(certificates.collect())))
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        let mut config = Agent::config_builder().tls_config(tls).max_redirects(0);
        if here {
            config = config.proxy(None);
        }
        Self {
            agent: config.build().into(),
            address: address.to_owned(),
            until,
        }
    }

    fn left(&self) -> Option<Duration> {
        Some(self.until.saturating_duration_since(Instant::now())).filter(|d| !d.is_zero())
    }

    fn get<T: DeserializeOwned>(&self, path: &str) -> Option<T> {
        let request = self.agent.get(format!("{}{path}", self.address));
        let request = request.config().timeout_global(Some(self.left()?)).build();
        read(request.call().ok()?)
    }

    fn post<T: DeserializeOwned>(&self, path: &str, body: &Value) -> Option<T> {
        let request = self.agent.post(format!("{}{path}", self.address));
        let request = request.config().timeout_global(Some(self.left()?)).build();
        read(request.send(body.to_string()).ok()?)
    }
}

fn read<T: DeserializeOwned>(mut response: ureq::http::Response<ureq::Body>) -> Option<T> {
    if response.status() != 200 {
        return None;
    }
    let body = response.body_mut().with_config().limit(ANSWER_MAX).read_to_vec().ok()?;
    serde_json::from_slice(&body).ok()
}

fn each_at_once<T: Send>(items: &mut [T], ask: impl Fn(&mut T) + Sync) {
    let asked = items.len().min(DETAILS_MAX);
    if asked == 0 {
        return;
    }
    let ask = &ask;
    thread::scope(|scope| {
        for share in items[..asked].chunks_mut(asked.div_ceil(AT_ONCE)) {
            scope.spawn(move || share.iter_mut().for_each(ask));
        }
    });
}

fn clean(text: &str, max: usize) -> String {
    let seen = text
        .chars()
        .filter(|&c| !c.is_control() && !invisible(c) && !matches!(c, '\u{2028}' | '\u{2029}'));
    seen.take(max).collect()
}

/// `None` for an id that could not be sent back as it is without carrying something hidden.
fn model(id: &str, name: &str) -> Option<Model> {
    if id.is_empty() || clean(id, ID_MAX) != id {
        return None;
    }
    let name = clean(name, NAME_MAX);
    Some(Model {
        id: id.to_owned(),
        name: if name.is_empty() { clean(id, NAME_MAX) } else { name },
        bytes: None,
        tools: None,
        sees_pictures: None,
        context: Context::default(),
        usable: Ok(()),
    })
}

/// Fills in `usable`; what a server said outright (cloud, embedding) is already there.
fn judge(kind: Kind, model: &mut Model) {
    let Context { most, given } = model.context;
    model.usable = model.usable.and_then(|()| {
        if model.tools == Some(false) {
            Err(Why::NoTools)
        } else if let Some(most) = most.filter(|&n| n < TOO_LITTLE) {
            Err(Why::SmallModel(most))
        } else if let Some(given) = given.filter(|&n| n < TOO_LITTLE) {
            Err(Why::SmallContext(kind, given))
        } else {
            Ok(())
        }
    });
}

#[derive(Deserialize)]
struct Tags {
    models: Vec<Tag>,
}

#[derive(Deserialize)]
struct Tag {
    name: String,
    size: u64,
    #[serde(default)]
    remote_host: String,
    #[serde(default)]
    remote_model: String,
}

#[derive(Deserialize)]
struct Running {
    models: Vec<Loaded>,
}

#[derive(Deserialize)]
struct Loaded {
    name: String,
    context_length: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Shown {
    capabilities: Vec<String>,
    model_info: serde_json::Map<String, Value>,
    serving_context_length: Option<u64>,
    remote_host: String,
    remote_model: String,
}

fn ollama_models(asker: &Asker) -> Option<Vec<Model>> {
    let tags: Tags = asker.get("/api/tags")?;
    let running: Option<Running> = asker.get("/api/ps");
    let running = running.map(|r| r.models).unwrap_or_default();
    let mut models: Vec<Model> = tags
        .models
        .iter()
        .filter_map(|tag| {
            let mut model = model(&tag.name, &tag.name)?;
            model.bytes = Some(tag.size);
            if !tag.remote_host.is_empty() || !tag.remote_model.is_empty() || tag.name.ends_with("cloud") {
                model.usable = Err(Why::Cloud);
            }
            model.context.given = running
                .iter()
                .find(|l| l.name == tag.name)
                .and_then(|l| l.context_length);
            Some(model)
        })
        .collect();
    // Cloud models are not asked about: that may go out to their servers.
    models.sort_by_key(|m| m.usable.is_err());
    let local = models.partition_point(|m| m.usable.is_ok());
    each_at_once(&mut models[..local], |model| {
        let Some(shown) = asker.post::<Shown>("/api/show", &json!({ "model": model.id })) else {
            return;
        };
        let has = |what: &str| shown.capabilities.iter().any(|c| c == what);
        if !shown.capabilities.is_empty() {
            model.tools = Some(has("tools"));
            model.sees_pictures = Some(has("vision"));
        }
        let architecture = shown.model_info.get("general.architecture").and_then(Value::as_str);
        model.context.most = architecture
            .and_then(|a| shown.model_info.get(&format!("{a}.context_length")))
            .and_then(Value::as_u64);
        model.context.given = model.context.given.or(shown.serving_context_length.filter(|&n| n > 0));
        if !shown.remote_host.is_empty() || !shown.remote_model.is_empty() {
            model.usable = Err(Why::Cloud);
        } else if has("embedding") && !has("completion") {
            model.usable = Err(Why::Embedding);
        }
    });
    Some(models)
}

#[derive(Deserialize)]
struct LmStudio {
    models: Vec<LmModel>,
}

#[derive(Deserialize)]
struct LmModel {
    r#type: String,
    key: String,
    #[serde(default)]
    display_name: String,
    size_bytes: Option<u64>,
    max_context_length: Option<u64>,
    #[serde(default)]
    loaded_instances: Vec<Instance>,
    capabilities: Option<LmCan>,
}

#[derive(Deserialize)]
struct Instance {
    config: InstanceConfig,
}

#[derive(Deserialize)]
struct InstanceConfig {
    context_length: Option<u64>,
}

#[derive(Deserialize)]
struct LmCan {
    vision: Option<bool>,
    trained_for_tool_use: Option<bool>,
}

fn lm_studio_models(asker: &Asker) -> Option<Vec<Model>> {
    let list: LmStudio = asker.get("/api/v1/models")?;
    let models = list.models.into_iter().filter_map(|listed| {
        if !matches!(listed.r#type.as_str(), "llm" | "embedding") {
            return None;
        }
        let mut model = model(&listed.key, &listed.display_name)?;
        model.bytes = listed.size_bytes;
        model.tools = listed.capabilities.as_ref().and_then(|c| c.trained_for_tool_use);
        model.sees_pictures = listed.capabilities.as_ref().and_then(|c| c.vision);
        model.context = Context {
            most: listed.max_context_length,
            given: listed
                .loaded_instances
                .iter()
                .filter_map(|i| i.config.context_length)
                .min(),
        };
        if listed.r#type == "embedding" {
            model.usable = Err(Why::Embedding);
        }
        Some(model)
    });
    Some(models.collect())
}

#[derive(Deserialize)]
struct OpenAiList {
    data: Vec<Served>,
}

#[derive(Deserialize)]
struct Served {
    id: String,
    #[serde(default)]
    owned_by: String,
    meta: Option<Meta>,
    status: Option<Status>,
    context_length: Option<u64>,
    architecture: Option<Architecture>,
}

#[derive(Deserialize)]
struct Meta {
    n_ctx: Option<u64>,
    n_ctx_train: Option<u64>,
    size: Option<u64>,
}

#[derive(Deserialize)]
struct Status {
    value: String,
}

#[derive(Deserialize)]
struct Architecture {
    #[serde(default)]
    input_modalities: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Props {
    role: String,
    default_generation_settings: Settings,
    chat_template_caps: serde_json::Map<String, Value>,
    modalities: serde_json::Map<String, Value>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Settings {
    n_ctx: u64,
}

impl Props {
    fn tell(&self, model: &mut Model) {
        let flag = |map: &serde_json::Map<String, Value>, key: &str| map.get(key).and_then(Value::as_bool);
        model.tools = flag(&self.chat_template_caps, "supports_tools");
        model.sees_pictures = flag(&self.modalities, "vision").or(model.sees_pictures);
        let given = Some(self.default_generation_settings.n_ctx).filter(|&n| n > 0);
        model.context.given = given.or(model.context.given);
    }
}

fn llama_cpp_models(asker: &Asker) -> Option<Vec<Model>> {
    let list: OpenAiList = asker.get("/v1/models")?;
    if list.data.iter().any(|m| m.owned_by != "llamacpp") {
        return None;
    }
    let props: Props = asker.get("/props").unwrap_or_default();
    let router = props.role == "router";
    if list.data.is_empty() && !router {
        return None;
    }
    let mut models: Vec<(Model, bool)> = list
        .data
        .into_iter()
        .filter(|served| {
            let status = served.status.as_ref().map(|s| s.value.as_str());
            !matches!(status, Some("downloading" | "incomplete"))
        })
        .filter_map(|served| {
            let file = served.id.strip_suffix(".gguf").and_then(|path| path.rsplit('/').next());
            let mut model = model(&served.id, file.unwrap_or(&served.id))?;
            let loaded = served.status.is_some_and(|s| s.value == "loaded");
            model.sees_pictures = served
                .architecture
                .map(|a| a.input_modalities.iter().any(|m| m == "image"));
            if let Some(meta) = served.meta {
                model.bytes = meta.size;
                model.context = Context {
                    most: meta.n_ctx_train,
                    given: meta.n_ctx.filter(|&n| n > 0),
                };
            }
            // A model that is not loaded only has the context it is configured for, which loading may lower.
            if loaded {
                model.context.given = served.context_length.or(model.context.given);
            }
            Some((model, loaded))
        })
        .collect();
    if router {
        // Without `autoload=false` this question would load the model.
        each_at_once(&mut models, |(model, loaded)| {
            if *loaded {
                let id = encode(&model.id);
                if let Some(props) = asker.get::<Props>(&format!("/props?model={id}&autoload=false")) {
                    props.tell(model);
                }
            }
        });
    } else if let [(model, _)] = models.as_mut_slice() {
        props.tell(model);
    }
    Some(models.into_iter().map(|(model, _)| model).collect())
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => char::from(b).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests;
