//! Handwritten native transport. It loads one pack, opens a language host for
//! each model Python keeps, and passes requests to those hosts as they are.
//! Every answer about a project or a model is the host's.
use intersect_kerml::sdk::python_artifacts;
use intersect_sysml_host::Host;
use intersect_model::definitions::pack::LanguagePack;
use pyo3::{exceptions::PyRuntimeError, prelude::*};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::Read,
    sync::{Mutex, mpsc},
};

/// The most models one engine keeps open.
const MODELS: usize = 64;

type Reply = mpsc::Sender<Result<String, String>>;
struct Request {
    method: String,
    params: Value,
    reply: Reply,
}

#[pyclass(frozen)]
struct Engine {
    sender: Mutex<Option<mpsc::SyncSender<Request>>>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

/// The pack's host, which answers what needs no model, and a host for each
/// open model. All of them share the one loaded pack.
struct Hosts {
    /// What the generated Python must agree with.
    manifest: Value,
    pack: Host,
    models: BTreeMap<u64, Host>,
    opened: u64,
}

impl Hosts {
    fn load(bytes: Vec<u8>) -> Result<Self, String> {
        let pack = LanguagePack::read(bytes).map_err(|e| e.to_string())?;
        let manifest = python_artifacts(&pack)?.manifest;
        let mut host = Host::default();
        host.load_pack_for_analysis(pack.bytes().to_vec())?;
        Ok(Self {
            manifest,
            pack: host,
            models: BTreeMap::new(),
            opened: 0,
        })
    }

    /// `manifest`, `open` and `release` are the transport's own. Every other
    /// method is a host request, sent to the host `params.host` names or,
    /// without one, to the pack's host.
    fn dispatch(&mut self, method: &str, mut params: Value) -> Result<Value, String> {
        let model = match &params["host"] {
            Value::Null => None,
            host => Some(host.as_u64().ok_or("A model is named by its number")?),
        };
        match method {
            "manifest" => Ok(self.manifest.clone()),
            "open" => {
                if self.models.len() >= MODELS {
                    return Err(format!(
                        "At most {MODELS} models are open at once; close unused models"
                    ));
                }
                let host = self.pack.another()?;
                self.opened = self
                    .opened
                    .checked_add(1)
                    .ok_or("Model counter exhausted")?;
                self.models.insert(self.opened, host);
                Ok(json!(self.opened))
            }
            "release" => {
                self.models.remove(&model.ok_or("Missing model")?);
                Ok(Value::Null)
            }
            _ => {
                let host = match model {
                    None => &mut self.pack,
                    Some(model) => self
                        .models
                        .get_mut(&model)
                        .ok_or("Closed or unknown model")?,
                };
                host.dispatch(json!({"method": method, "params": params["params"].take()}))
            }
        }
    }
}

#[pymethods]
impl Engine {
    #[new]
    fn new(py: Python<'_>, path: String) -> PyResult<Self> {
        py.detach(move || {
            let (sender, receiver) = mpsc::sync_channel::<Request>(16);
            let (ready, result) = mpsc::channel();
            let worker = std::thread::Builder::new()
                .name("intersect-python".into())
                .stack_size(64 * 1024 * 1024)
                .spawn(move || {
                    // The hosts are thread-affine: built, used and dropped here.
                    let loaded = (|| {
                        let file = std::fs::File::open(&path)
                            .map_err(|e| format!("Cannot open pack: {e}"))?;
                        let mut bytes = Vec::new();
                        file.take(512 * 1024 * 1024 + 1)
                            .read_to_end(&mut bytes)
                            .map_err(|e| e.to_string())?;
                        if bytes.len() > 512 * 1024 * 1024 {
                            return Err("Pack exceeds 512 MiB".into());
                        }
                        Hosts::load(bytes)
                    })();
                    let mut hosts = match loaded {
                        Ok(hosts) => {
                            if ready.send(Ok(())).is_err() {
                                return;
                            }
                            hosts
                        }
                        Err(error) => {
                            let _ = ready.send(Err(error));
                            return;
                        }
                    };
                    for request in receiver {
                        if request.method == "close" {
                            let _ = request.reply.send(Ok("null".into()));
                            break;
                        }
                        let answer =
                            hosts
                                .dispatch(&request.method, request.params)
                                .and_then(|value| {
                                    serde_json::to_string(&value).map_err(|e| e.to_string())
                                });
                        let _ = request.reply.send(answer);
                    }
                })
                .map_err(|e| PyRuntimeError::new_err(format!("Cannot start engine: {e}")))?;
            result
                .recv()
                .map_err(|_| PyRuntimeError::new_err("Engine stopped during initialization"))?
                .map_err(PyRuntimeError::new_err)?;
            Ok(Self {
                sender: Mutex::new(Some(sender)),
                worker: Mutex::new(Some(worker)),
            })
        })
    }
    fn request(&self, py: Python<'_>, method: String, payload: String) -> PyResult<String> {
        if payload.len() > 16 * 1024 * 1024 {
            return Err(PyRuntimeError::new_err("Request exceeds 16 MiB"));
        }
        let params =
            serde_json::from_str(&payload).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        let sender = self
            .sender
            .lock()
            .map_err(|_| PyRuntimeError::new_err("Engine lock poisoned"))?
            .as_ref()
            .cloned()
            .ok_or_else(|| PyRuntimeError::new_err("Engine is closed"))?;
        py.detach(move || {
            let (reply, result) = mpsc::channel();
            sender
                .send(Request {
                    method,
                    params,
                    reply,
                })
                .map_err(|_| PyRuntimeError::new_err("Engine stopped"))?;
            result
                .recv()
                .map_err(|_| PyRuntimeError::new_err("Engine stopped during request"))?
                .map_err(PyRuntimeError::new_err)
        })
    }
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        let sender = self
            .sender
            .lock()
            .map_err(|_| PyRuntimeError::new_err("Engine lock poisoned"))?
            .take();
        if let Some(sender) = sender {
            py.detach(move || {
                let (reply, result) = mpsc::channel();
                sender
                    .send(Request {
                        method: "close".into(),
                        params: Value::Null,
                        reply,
                    })
                    .map_err(|_| PyRuntimeError::new_err("Engine stopped"))?;
                result
                    .recv()
                    .map_err(|_| PyRuntimeError::new_err("Engine stopped during shutdown"))?
                    .map_err(PyRuntimeError::new_err)?;
                Ok::<_, PyErr>(())
            })?;
        }
        let worker = self
            .worker
            .lock()
            .map_err(|_| PyRuntimeError::new_err("Engine lock poisoned"))?
            .take();
        if let Some(worker) = worker {
            py.detach(move || {
                worker
                    .join()
                    .map_err(|_| PyRuntimeError::new_err("Engine worker panicked"))
            })?;
        }
        Ok(())
    }
}

#[pymodule(gil_used = true)]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<Engine>()?;
    Ok(())
}
