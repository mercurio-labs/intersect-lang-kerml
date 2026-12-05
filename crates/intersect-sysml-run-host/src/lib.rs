//! Handwritten run host: the language host, and the part that runs what it
//! lowers.
//!
//! The language host describes what can run and never steps it, so it owns no
//! clock. A [`RunHost`] wraps one and answers the run requests as well: it
//! asks the language host what the model says and runs the answer under the
//! Run coordinator. Every other request is passed to the language host as it
//! is, so an embedder holds one host and sends it everything.
//!
//! Running a binding has two halves. `engine/prepare` needs the model and no
//! clock: it resolves a binding into a prepared run, a document that names no
//! model. `engine/run` needs a clock and no model, so a prepared run can be
//! run by another run host, such as one in a worker that has no pack.
//!
//! A component this process cannot run, an FMU for one, is reached through
//! [`Outside`], which the embedder supplies.
pub mod catalog;
pub mod prepare;
pub mod run;
mod session;

use intersect_sysml_host::Host;
use serde_json::{Value, json};
use std::rc::Rc;

/// Every component and plan run here counts milliseconds.
pub const NANOS_PER_TICK: u64 = 1_000_000;
/// The longest a binding is run for: one day.
pub const MAX_MILLIS: u64 = 86_400_000;

/// What runs the components this process cannot: usually the FMPy runner on
/// an FMU, as a process or behind a service. Which Python to use, and where a
/// project's files are on disk, are the embedder's to know.
pub trait Outside {
    /// Start one catalog component and return its session. `component` is the
    /// `component` of a prepared participant: its `id`, the `catalog` file
    /// that names it as the client named that file, its `file` relative to
    /// the catalog, the `arguments` for the runner, `nanosPerTick`, and the
    /// `engine` and `build` hint the catalog states.
    fn start(&self, component: &Value) -> Result<u64, String>;
    /// One call of the component contract to a started component.
    fn call(&self, session: u64, request: &Value) -> Result<Value, String>;
    /// End a session. Called once for every session that was started.
    fn stop(&self, session: u64);
}

/// The language host and the run part, behind one entry point.
#[derive(Default)]
pub struct RunHost {
    language: Host,
    sessions: session::Sessions,
    outside: Option<Rc<dyn Outside>>,
}

impl RunHost {
    pub fn new(language: Host) -> Self {
        Self {
            language,
            ..Self::default()
        }
    }

    /// Let bindings name components the embedder runs.
    pub fn with_outside(mut self, outside: Rc<dyn Outside>) -> Self {
        self.outside = Some(outside);
        self
    }

    /// The language host, for what is not a request: loading its pack.
    pub fn language(&mut self) -> &mut Host {
        &mut self.language
    }

    /// Answer a run request, or pass any other to the language host.
    pub fn dispatch(&mut self, request: Value) -> Result<Value, String> {
        let method = request["method"].as_str().unwrap_or_default().to_owned();
        let params = &request["params"];
        let language = &mut self.language;
        let mut ask = |method: &str, params: Value| {
            language.dispatch(json!({"method": method, "params": params}))
        };
        match method.as_str() {
            // Answered here so that the list has the run requests in it.
            "host/operations" => catalog::to_json(&catalog::operations()),
            "engine/start" => {
                let lowered = ask(
                    "execution/lower",
                    json!({
                        "revision": params["revision"],
                        "id": params["id"],
                        "target": params["target"],
                        "instance": params["instance"],
                        "nanosPerTick": NANOS_PER_TICK,
                    }),
                )?;
                self.sessions.start(&lowered)
            }
            "engine/deliver" => self.sessions.deliver(params),
            "engine/stop" => Ok(self.sessions.stop(params)),
            "engine/prepare" => prepare::prepare(&mut ask, params),
            "engine/run" => run::run(params, self.outside.as_ref()),
            _ => self.language.dispatch(request),
        }
    }
}
