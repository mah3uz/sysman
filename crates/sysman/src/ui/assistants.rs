use std::sync::{Arc, Mutex};

use gpui::{AnyElement, App, AppContext, Context, Entity, EventEmitter, Global};
use gpui_kit_assets::IconName;

use crate::data::agent::local::{CHOSEN, Chosen, Kind, Local, NAME};
use crate::data::agent::need::{self, Assistant, State};
use crate::data::assist::Choice;
use crate::data::desktop::{Program, Who};
use crate::data::logs::now_us;
use crate::data::prefs::{Prefs, default_path};
use crate::screens::processes::Icons;
use crate::ui::widgets::app_icon::{app_icon, known_icon, no_app_icon};

mod connect;
pub mod local;
#[cfg(any(test, debug_assertions))]
pub mod scene;
#[cfg(test)]
pub mod tests;

pub use connect::{Connecting, how_to, one_of, press, steps};
pub use need::FIRST;

pub const CLOSED: &str = "ask.assistant_line_closed";

type Finder = dyn Fn(Option<&Chosen>) -> Local + Send + Sync;

#[derive(Clone)]
pub struct Ways {
    pub look: Arc<dyn Fn() -> Vec<Assistant> + Send + Sync>,
    /// Whether what connects one is there; it starts nothing.
    pub there: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub local: Arc<Finder>,
}

/// Another one is connected, or one is gone.
pub struct Changed;

pub struct Assistants {
    pub ways: Ways,
    all: Option<Vec<Assistant>>,
    local: Option<Local>,
    /// Another model was chosen and is not looked at yet.
    choosing: bool,
    reading: bool,
    again: bool,
    checking: bool,
    pub checked: Option<i64>,
    prefs: &'static Mutex<Prefs>,
}

impl EventEmitter<Changed> for Assistants {}

struct Shared(Entity<Assistants>);

impl Global for Shared {}

/// The card of an assistant by its name, and for a local model the one of the program that runs it.
pub fn mark(name: &str, height: f32, cx: &App) -> AnyElement {
    let icons = Icons::index(cx);
    if name != NAME {
        return app_icon(Program::new(&name.to_lowercase(), ""), &icons, height);
    }
    let local = cx.try_global::<Shared>().and_then(|all| all.0.read(cx).local());
    let server = local.and_then(|local| {
        let chosen = local.chosen.as_ref()?;
        local.servers.iter().find(|server| server.address == chosen.server)
    });
    let program = server.map(|server| match server.kind {
        Kind::Ollama => "ollama",
        Kind::LmStudio => "lmstudio",
        Kind::LlamaCpp => "llama-server",
    });
    let card = program.and_then(|name| known_icon(Who::Program(Program::new(name, "")), &icons, height));
    card.unwrap_or_else(|| no_app_icon(IconName::Monitor, height))
}

pub fn assistants(cx: &mut App) -> Entity<Assistants> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let new = cx.new(|_| Assistants {
        ways: at_start(),
        all: None,
        local: None,
        choosing: false,
        reading: false,
        again: false,
        checking: false,
        checked: None,
        prefs: preferences(),
    });
    cx.set_global(Shared(new.clone()));
    new
}

#[cfg(not(test))]
fn preferences() -> &'static Mutex<Prefs> {
    crate::data::prefs::prefs()
}

/// Tests that run beside each other must not choose for one another.
#[cfg(test)]
fn preferences() -> &'static Mutex<Prefs> {
    Box::leak(Box::new(Mutex::new(Prefs::load(default_path()))))
}

fn at_start() -> Ways {
    #[cfg(test)]
    return tests::nothing();
    #[cfg(not(test))]
    {
        #[cfg(debug_assertions)]
        if let Some(ways) = scene::ways() {
            return ways;
        }
        Ways {
            look: Arc::new(need::look),
            there: Arc::new(need::connector_is_there),
            local: Arc::new(crate::data::agent::local::host),
        }
    }
}

impl Assistants {
    /// `None` until they were looked for. Without the local model.
    pub fn all(&self) -> Option<&[Assistant]> {
        self.all.as_deref()
    }

    pub fn state(&self, name: &str) -> Option<State> {
        self.all()?.iter().find(|a| a.name == name).map(|a| a.state)
    }

    pub fn checking(&self) -> bool {
        self.checking
    }

    /// False also while it is not known.
    pub fn none_connected(&self) -> bool {
        let local = self.local().is_some_and(|local| local.agent.hosting.is_ok());
        let none = |all: &[Assistant]| !all.iter().any(|a| a.state == State::Connected);
        !local && self.all().is_some_and(none)
    }

    pub fn local(&self) -> Option<&Local> {
        self.local.as_ref()
    }

    pub fn choosing(&self) -> bool {
        self.choosing
    }

    /// Among those to ask, or to say there why not once the user wanted it.
    pub fn local_choice(&self) -> Option<Choice> {
        let local = self.local()?;
        let here = local.chosen.is_some() && !local.agent.program.as_os_str().is_empty();
        let wanted = here || self.first().as_deref() == Some(NAME);
        wanted.then(|| Choice::of(local.agent.clone()))
    }

    pub fn choose_model(&mut self, chosen: Chosen, cx: &mut Context<Self>) {
        self.keep(CHOSEN, &chosen);
        if let Some(local) = &mut self.local {
            local.chosen = Some(chosen);
        }
        self.choosing = true;
        self.look(cx);
        cx.notify();
    }

    fn chosen(&self) -> Option<Chosen> {
        self.prefs.lock().ok()?.get(CHOSEN)
    }

    pub fn to_connect(&self) -> Option<&Assistant> {
        let first = self.first();
        let mut all = self.all()?.iter().filter(|a| a.can_be_connected());
        let any = all.clone().next();
        all.find(|a| Some(a.name) == first.as_deref()).or(any)
    }

    /// The name of the one that Ask uses where more than one is connected.
    pub fn first(&self) -> Option<String> {
        let prefs = self.prefs.lock().ok()?;
        // Settings has to notice a change of the file itself, so it is only looked at here
        if prefs.changed_on_disk() {
            return Prefs::load(default_path()).get(FIRST);
        }
        prefs.get(FIRST)
    }

    pub fn set_first(&mut self, name: &str, cx: &mut Context<Self>) {
        self.keep(FIRST, &name);
        cx.notify();
    }

    pub fn closed(&self) -> bool {
        let closed = self.prefs.lock().ok().and_then(|p| p.get(CLOSED));
        closed.unwrap_or(false)
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.keep(CLOSED, &true);
        cx.notify();
    }

    fn keep(&self, key: &str, value: &impl serde::Serialize) {
        if let Ok(mut prefs) = self.prefs.lock() {
            prefs.set(key, value);
        }
    }

    pub fn look(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.reading, true) {
            self.again = true;
            return;
        }
        let (look, local, chosen) = (self.ways.look.clone(), self.ways.local.clone(), self.chosen());
        let all = cx.background_executor().spawn(async move { look() });
        let local = cx.background_executor().spawn(async move { local(chosen.as_ref()) });
        cx.spawn(async move |this, cx| {
            let (found, local) = (all.await, local.await);
            this.update(cx, |this, cx| {
                this.reading = false;
                this.take(found, local, cx);
                if std::mem::take(&mut this.again) {
                    this.look(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The user wants to know, and is told when it was done.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        self.checking = true;
        self.look(cx);
        cx.notify();
    }

    fn take(&mut self, found: Vec<Assistant>, local: Local, cx: &mut Context<Self>) {
        // what is out of date already must not replace the choice that made it so
        if !self.again {
            self.choosing = false;
        }
        if !self.choosing {
            self.local = Some(local);
        }
        if !self.again && std::mem::take(&mut self.checking) {
            self.checked = Some(now_us() as i64 / 1_000_000);
        }
        let connected = |all: &[Assistant]| -> Vec<_> {
            let connected = all.iter().filter(|a| a.state == State::Connected);
            connected.map(|a| a.name).collect()
        };
        let now = connected(&found);
        let before = self.all.replace(found);
        if before.is_some_and(|before| connected(&before) != now) {
            cx.emit(Changed);
        }
        cx.notify();
    }
}
