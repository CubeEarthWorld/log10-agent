//! log10 command line (redesign). See spec/v2/design.md §3.2, §3.5, §3.8: `exec`, the resident
//! `serve`, `doctor`, `ext`, and the `--role cell-exec` executor entry.
#![forbid(unsafe_code)]

mod args;
mod connections;
mod exec;
mod ext_cmd;
mod mcp;
mod notify;
mod tui;

use args::{Cmd, Serve};
use log10_host::Host;
use log10_host::config::{self, ConfiguredModel, ProviderConfig};
use log10_host::roles::Loaded;
use log10_host::secrets::Secrets;
use log10_host::store::{FsStore, Store};
use log10_host::tool::{Extension, FsHome};
use log10_kernel::seal::Seal;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::rc::Rc;

/// Provider settings: environment variables over `home/config.json`. The key itself is read at
/// send time (from `cfg.api_key_env`, or the secret store under the key id `key`) and is never
/// written to a file or printed.
struct Provider {
    cfg: ProviderConfig,
    effort: Option<String>,
    home: Option<PathBuf>,
    key: Option<String>,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

impl Provider {
    fn model(self, secrets: Rc<dyn Secrets>) -> Result<ConfiguredModel, String> {
        let mut m = ConfiguredModel::new(self.cfg).with_secrets(secrets);
        if let Some(h) = &self.home {
            m = m.with_providers(h)?;
        }
        match (self.home, self.key) {
            (Some(h), Some(id)) => m.with_key(&h, &id),
            _ => Ok(m),
        }
    }
}

/// The OS secret store, after moving any `home/keys` files into it (E5). Its notices name key
/// ids, never keys, and go to stderr.
async fn secrets(home: &Path) -> Rc<dyn Secrets> {
    let s = log10_secrets::OsSecrets::open("log10");
    for n in log10_secrets::migrate(home, &s).await {
        writeln!(std::io::stderr(), "log10: {n}").ok();
    }
    Rc::new(s)
}

/// `home` is where `config.json` and `keys/` live; `None` reads no file.
fn provider(model: Option<&str>, home: Option<&Path>) -> Result<Provider, String> {
    provider_in(model, home, &var)
}

#[derive(Default)]
struct GuiPrefsLite {
    models: Vec<GuiModelLite>,
    recent_models: Vec<GuiModelLite>,
}

struct GuiModelLite {
    id: String,
    provider: Option<String>,
    enabled: bool,
}

fn load_gui_prefs(home: &Path) -> GuiPrefsLite {
    let text = log10_host::db::get_setting(home, "gui")
        .ok()
        .flatten()
        .or_else(|| std::fs::read_to_string(home.join("gui.json")).ok());
    let Some(v) = text.and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) else {
        return GuiPrefsLite::default();
    };
    let parse_list = |key: &str| -> Vec<GuiModelLite> {
        v.get(key)
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let id = item.get("id")?.as_str()?.to_owned();
                        let provider = item
                            .get("provider")
                            .and_then(|p| p.as_str())
                            .map(str::to_owned);
                        let enabled = item
                            .get("enabled")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(true);
                        Some(GuiModelLite {
                            id,
                            provider,
                            enabled,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    GuiPrefsLite {
        models: parse_list("models"),
        recent_models: parse_list("recent_models"),
    }
}

fn provider_in(
    model: Option<&str>,
    home: Option<&Path>,
    var: &dyn Fn(&str) -> Option<String>,
) -> Result<Provider, String> {
    let file = home.map(config::load).transpose()?.unwrap_or_default();
    let explicit_kind = var("LOG10_PROVIDER").or_else(|| file.provider.clone());
    if explicit_kind.is_none()
        && let Some(h) = home
        && let Some(p) = provider_from_gui_db(model, h, &file, var)?
    {
        return Ok(p);
    }
    let kind = explicit_kind.ok_or(
        "set LOG10_PROVIDER (or \"provider\" in config.json) to anthropic, openai-chat or openai-responses",
    )?;
    let b = log10_genai::providers::kind(&kind).ok_or(format!("unknown provider `{kind}`"))?;
    let (name, base, key) = (
        config::format_of(b.adapter).unwrap_or("chat"),
        b.base_url,
        b.env,
    );
    let model = model
        .map(String::from)
        .or_else(|| var("LOG10_MODEL"))
        .or(file.model)
        .ok_or("set LOG10_MODEL or pass --model")?;
    // An env key name beats a key file; with neither set, the provider's usual variable is used.
    let env_key = var("LOG10_API_KEY_ENV");
    let key_file = file.key.filter(|_| env_key.is_none());
    let cfg = ProviderConfig {
        format: name.into(),
        base_url: var("LOG10_BASE_URL")
            .or(file.base_url)
            .unwrap_or_else(|| base.into()),
        model,
        api_key_env: env_key.or(file.api_key_env).unwrap_or_else(|| key.into()),
    };
    Ok(Provider {
        cfg,
        effort: var("LOG10_EFFORT").or(file.effort),
        home: home.map(Path::to_path_buf),
        key: key_file,
    })
}

fn provider_from_gui_db(
    model: Option<&str>,
    home: &Path,
    file: &config::FileConfig,
    var: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<Provider>, String> {
    let enabled: Vec<(String, config::Connection)> = config::load_table(home)?
        .into_iter()
        .filter(|(_, c)| c.enabled)
        .collect();
    if enabled.is_empty() {
        return Ok(None);
    }
    let prefs = load_gui_prefs(home);
    let recent = prefs.recent_models.iter().find(|m| {
        m.provider
            .as_deref()
            .is_some_and(|p| enabled.iter().any(|(n, _)| n == p))
    });
    let chosen = recent
        .and_then(|r| {
            r.provider
                .as_deref()
                .and_then(|p| enabled.iter().find(|(n, _)| n == p))
        })
        .or_else(|| {
            enabled
                .iter()
                .find(|(_, c)| c.key == config::SECRET || c.env().is_some_and(|e| var(e).is_some()))
        })
        .or_else(|| enabled.first());
    let Some((prov_name, conn)) = chosen else {
        return Ok(None);
    };
    let cache = log10_host::db::list_model_cache(home).unwrap_or_default();
    let chosen_model = model
        .map(String::from)
        .or_else(|| var("LOG10_MODEL"))
        .or_else(|| file.model.clone())
        .or_else(|| recent.map(|r| r.id.clone()))
        .or_else(|| {
            prefs
                .models
                .iter()
                .find(|m| m.enabled && m.provider.as_deref() == Some(prov_name.as_str()))
                .map(|m| m.id.clone())
        })
        .or_else(|| {
            cache
                .get(prov_name)
                .and_then(|list| list.first())
                .map(|m| m.id.clone())
        })
        .unwrap_or_else(|| {
            if conn.adapter == "anthropic" {
                "claude-sonnet-4-5".into()
            } else {
                "gpt-4o".into()
            }
        });
    let env_key = var("LOG10_API_KEY_ENV");
    // A stored key is the connection's own (its name and origin).
    let key_file = (env_key.is_none() && conn.key == config::SECRET).then(|| prov_name.clone());
    let cfg = ProviderConfig {
        format: config::format_of(&conn.adapter).unwrap_or("chat").into(),
        base_url: var("LOG10_BASE_URL")
            .or_else(|| file.base_url.clone())
            .unwrap_or_else(|| conn.base_url.clone()),
        model: chosen_model,
        api_key_env: env_key
            .or_else(|| file.api_key_env.clone())
            .unwrap_or_else(|| conn.env().unwrap_or_default().into()),
    };
    Ok(Some(Provider {
        cfg,
        effort: var("LOG10_EFFORT").or_else(|| file.effort.clone()),
        home: Some(home.to_path_buf()),
        key: key_file,
    }))
}

/// `--home`, else `%LOCALAPPDATA%\log10` / `$XDG_DATA_HOME/log10`. One process holds a home's
/// writer lock, so concurrent runs (e.g. an embedded host) need different homes.
fn home(flag: Option<&Path>) -> Result<PathBuf, String> {
    match flag {
        Some(h) => Ok(h.into()),
        None => default_home(cfg!(windows), &var)
            .ok_or_else(|| "no data directory found; pass --home DIR".into()),
    }
}

fn default_home(windows: bool, env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let base = if windows {
        env("LOCALAPPDATA").map(PathBuf::from)
    } else {
        env("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    };
    base.map(|b| b.join("log10"))
}

/// The session logs live under `home/store`; the home itself holds the settings files.
fn store(home: &Path) -> Result<FsStore, String> {
    FsStore::open(home.join("store")).map_err(|e| e.to_string())
}

/// Bound extensions that need the `Host` after construction (`agents`, `schedule`, `recall`,
/// `lead`) and background tasks for the resident `serve`.
pub(crate) struct Wiring<S: Store + 'static, M: log10_host::model::Model + 'static> {
    agents: log10_ext::agents::Agents<S, M>,
    schedules: log10_ext::schedule::Schedules<S, M>,
    recall: log10_ext::recall::Recall<S, M>,
    lead: log10_ext::lead::Lead<S, M>,
    browser: Option<Rc<log10_browser::Browser>>,
    /// The skills and command tools of the approved units, made again for each registry
    /// generation (a unit approved while the Host runs reaches the next sessions).
    declare: log10_host::host::Declare,
}

impl<S: Store + 'static, M: log10_host::model::Model + 'static> Wiring<S, M> {
    /// What makes the approved units' declared extensions ([`Host::set_declared`]); a caller
    /// that starts a session before [`Wiring::bind`] sets it first.
    pub(crate) fn declare(&self) -> log10_host::host::Declare {
        Rc::clone(&self.declare)
    }

    pub(crate) fn bind(&self, host: &Rc<Host<S, M>>) {
        host.set_declared(Rc::clone(&self.declare));
        self.agents.bind(host);
        self.schedules.bind(host);
        self.recall.bind(host);
        self.lead.bind(host);
        if let Some(b) = &self.browser {
            b.bind(Rc::new(log10_browser::HostGate(Rc::downgrade(host))));
        }
    }

    pub(crate) fn spawn_resident(&self) {
        let s = self.schedules.clone();
        tokio::task::spawn_local(async move { s.serve().await });
        let l = self.lead.clone();
        tokio::task::spawn_local(async move {
            drop(l.resume().await);
            drop(l.serve().await);
        });
    }
}

/// The extensions this build registers and the roles (data in the home, with `general`, `code`
/// and `lead` built in) that choose among them.
async fn setup<S: Store + 'static, M: log10_host::model::Model + 'static>(
    home: &Path,
    cell: mcp::CellPlatform,
    cells: log10_ext::agents::Cells,
) -> Result<(Vec<Rc<dyn Extension>>, Loaded, Wiring<S, M>), String> {
    setup_with_mcp(home, cell, cells, true).await
}

async fn setup_with_mcp<S: Store + 'static, M: log10_host::model::Model + 'static>(
    home: &Path,
    cell: mcp::CellPlatform,
    cells: log10_ext::agents::Cells,
    with_mcp: bool,
) -> Result<(Vec<Rc<dyn Extension>>, Loaded, Wiring<S, M>), String> {
    let h: Rc<dyn log10_host::tool::Home> = Rc::new(FsHome(home.to_path_buf()));
    let fetch = Rc::new(log10_host::fetch::HttpFetch::new().map_err(|e| e.to_string())?);
    let agents =
        log10_ext::agents::Agents::new(Rc::clone(&cells), log10_proto::RoleName("general".into()));
    agents.with_home(Rc::clone(&h));
    if with_mcp && home.join("peers.toml").is_file() {
        let peers = log10_ext::a2a::Peers::load(home).map_err(|e| e.to_string())?;
        agents.with_remote(Rc::new(peers));
    }
    let schedules = log10_ext::schedule::Schedules::default();
    let recall = log10_ext::recall::Recall::default();
    let sched_up = schedules.clone();
    let lead = log10_ext::lead::Lead::new(&agents, cells, log10_proto::SessionId("lead".into()))
        .with_schedules(Rc::new(move |id| {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            sched_up.upcoming(id, now_ms)
        }));
    let lead_fire = lead.clone();
    schedules.on_fire(Rc::new(move |owner, text, labels| {
        lead_fire.fired(owner, text, labels)
    }));
    // The MCP servers of the home's `mcp.toml` a person approved start now, each root in a cell
    // of its own; the units' servers come with each registry generation (`declare`).
    let (shell, os_cell) = (cmd_shell(&cell), cell.kind == "os");
    let mcp = if with_mcp {
        let http: Rc<dyn log10_ext::mcp::Http> = Rc::clone(&fetch) as _;
        Some(log10_ext::mcp::load(Rc::clone(&h), Rc::new(cell), Some(http)).await?)
    } else {
        None
    };
    let declare = log10_ext::units::declare(Rc::clone(&h), shell, mcp.clone());
    // The memory's embedding model; a listing (`with_mcp` false) reaches no connection. A bad
    // `embed-model` is said once and leaves none: the memory tool then says so.
    let mut embed = log10_genai::GenaiEmbed::new(Vec::new()).map_err(|e| e.to_string())?;
    if with_mcp {
        let port = connections::Port {
            home: home.to_path_buf(),
            secrets: Rc::new(log10_secrets::OsSecrets::open("log10")),
        };
        match port.embed().await {
            Ok(e) => embed = e,
            Err(e) => {
                writeln!(std::io::stderr(), "log10: long-term memory: {e}").ok();
            }
        }
    }
    let mut ext: Vec<Rc<dyn Extension>> = vec![
        log10_ext::files::extension(os_cell),
        log10_ext::instructions::extension(),
        log10_ext::front::extension(),
        log10_ext::media::extension(),
        log10_ext::long_term_memory::extension(home.to_path_buf(), Rc::new(embed)),
        log10_ext::web::extension(
            Rc::clone(&h),
            Rc::clone(&fetch) as Rc<dyn log10_ext::web::Fetch>,
        ),
        Rc::new(agents.clone()),
        Rc::new(schedules.clone()),
        Rc::new(recall.clone()),
        Rc::new(log10_ext::lead::Proposals::new(home.to_path_buf())),
    ];
    // system-one (extensions.md §6.3): registers its tool only when its key is stored.
    // Skip OS keyring probe on `--dump-request` (`!with_mcp`) to keep startup & RSS under budget.
    let key = if !with_mcp {
        None
    } else {
        match log10_host::secrets::HomeId::load(home) {
            Ok(hid) => {
                let name = log10_host::secrets::SecretName::unit(
                    &hid,
                    log10_systemone::ID,
                    None,
                    log10_systemone::KEY,
                );
                let store = log10_secrets::OsSecrets::open("log10");
                // Removals a secret's deletion stopped are tried again at each start (§5.1).
                let st = log10_host::ext::state(&log10_host::tool::FsHome(home.to_path_buf()));
                if st.values().any(|r| r.removing) {
                    for e in log10_host::ext::finish_removals(home, &[], &store).await {
                        writeln!(std::io::stderr(), "log10: {e}").ok();
                    }
                }
                log10_host::secrets::Secrets::get(&store, &name)
                    .await
                    .ok()
                    .flatten()
            }
            Err(_) => None,
        }
    };
    let egress = Rc::clone(&fetch) as Rc<dyn log10_systemone::Egress>;
    ext.push(log10_systemone::extension(key, egress));
    ext.extend(mcp.map(|m| m as Rc<dyn Extension>));
    #[cfg(windows)]
    let browser = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("log10-browser-cdp.exe")))
        .filter(|engine| engine.is_file())
        .map(|engine| {
            let b = log10_browser::extension(Rc::new(log10_browser::cell::CdpLaunch {
                home: home.to_path_buf(),
                engine,
                browser: None,
                refuse: log10_host::egress::internal,
            }));
            ext.push(Rc::clone(&b) as Rc<dyn Extension>);
            b
        });
    #[cfg(not(windows))]
    let browser: Option<Rc<log10_browser::Browser>> = None;
    #[cfg(windows)]
    if let Ok(exe) = std::env::current_exe() {
        ext.push(log10_desktop::extension(Rc::new(
            log10_desktop::windows::ProcessHelper { exe },
        )));
    }
    let wiring = Wiring {
        agents,
        schedules,
        recall,
        lead,
        browser,
        declare,
    };
    Ok((ext, log10_host::roles::load(home)?, wiring))
}

/// A command tool's `{arg}` quoting is POSIX: refused where the cell's shell is `cmd.exe`.
fn cmd_shell(cell: &mcp::CellPlatform) -> bool {
    log10_cell::Shell::for_cell(cell.kind == "os").name() == "cmd"
}

/// The process's one Seal, taken at entry and leaked so the Host holds it for the whole run.
fn seal() -> Result<&'static Seal, String> {
    let s = Seal::take().ok_or("the seal is already taken in this process")?;
    Ok(Box::leak(Box::new(s)))
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    let mut b = tokio::runtime::Builder::new_current_thread();
    b.enable_all().build().map_err(|e| e.to_string())
}

struct CachedModel {
    db_stamp: u128,
    toml_stamp: u128,
    cfg_stamp: u128,
    req_provider: Option<String>,
    eff_provider: Option<String>,
    model: Rc<ConfiguredModel>,
}

/// Model wrapper for `log10 serve` so the resident Host starts even before `config.json` is
/// configured, and picks up provider/key changes saved from the GUI Settings without a restart.
struct ServeModel {
    home: PathBuf,
    model_flag: Option<String>,
    cached: std::cell::RefCell<Option<CachedModel>>,
    secrets: Rc<dyn Secrets>,
}

/// When the session's connection cannot be used: the built-in one it names if its variable is
/// set, else the first enabled connection (one with a key first), else any built-in whose
/// variable is set and that the person did not turn off.
fn fallback_gui_provider(
    home: &Path,
    settings: &log10_host::model::Settings,
) -> Result<Provider, String> {
    use log10_genai::providers::{BUILTINS, Builtin};
    let cache = log10_host::db::list_model_cache(home).unwrap_or_default();
    let table = config::load_table(home).unwrap_or_default();
    let pick_model = |prov: &str| {
        if !settings.model.is_empty() {
            settings.model.clone()
        } else {
            cache
                .get(prov)
                .and_then(|v| v.first())
                .map(|m| m.id.clone())
                .unwrap_or_else(|| "default".into())
        }
    };
    let from_builtin = |b: &Builtin| Provider {
        cfg: ProviderConfig {
            format: config::format_of(b.adapter).unwrap_or("chat").into(),
            base_url: b.base_url.into(),
            model: pick_model(b.name),
            api_key_env: b.env.into(),
        },
        effort: None,
        home: Some(home.to_path_buf()),
        key: None,
    };
    if let Some(req) = settings.provider.as_deref()
        && !table.contains_key(req)
        && let Some(b) = BUILTINS
            .iter()
            .find(|b| b.name == req && var(b.env).is_some())
    {
        return Ok(from_builtin(b));
    }
    let enabled = || table.iter().filter(|(_, c)| c.enabled);
    if let Some((name, c)) = enabled()
        .find(|(_, c)| c.key != config::NO_KEY || c.env().is_some_and(|e| var(e).is_some()))
        .or_else(|| enabled().next())
    {
        return Ok(Provider {
            cfg: ProviderConfig {
                format: config::format_of(&c.adapter).unwrap_or("chat").into(),
                base_url: c.base_url.clone(),
                model: pick_model(name),
                api_key_env: c.env().unwrap_or_default().into(),
            },
            effort: None,
            home: Some(home.to_path_buf()),
            key: (c.key == config::SECRET).then(|| name.clone()),
        });
    }
    BUILTINS
        .iter()
        .find(|b| {
            !table.get(b.name).is_some_and(|c| !c.enabled)
                && !b.env.is_empty()
                && var(b.env).is_some()
        })
        .map(from_builtin)
        .ok_or_else(|| "set LOG10_PROVIDER (or configure a provider in Settings)".into())
}

impl log10_host::model::Model for ServeModel {
    async fn send(
        &self,
        req: &log10_kernel::project::Request,
        settings: &log10_host::model::Settings,
        resolve: log10_host::model::Resolve<'_>,
    ) -> Result<tokio::sync::mpsc::Receiver<log10_host::model::Item>, log10_host::error::Error>
    {
        let stamp = |name: &str| {
            std::fs::metadata(self.home.join(name))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos())
        };
        let db_stamp = stamp(log10_host::db::FILE);
        let toml_stamp = stamp("providers.toml");
        let cfg_stamp = stamp("config.json");
        let mut eff_settings = settings.clone();
        let hit = self.cached.borrow().as_ref().and_then(|c| {
            (c.db_stamp == db_stamp
                && c.toml_stamp == toml_stamp
                && c.cfg_stamp == cfg_stamp
                && c.req_provider == settings.provider)
                .then(|| (c.eff_provider.clone(), Rc::clone(&c.model)))
        });
        let m = if let Some((eff_p, cached_m)) = hit {
            eff_settings.provider = eff_p;
            cached_m
        } else {
            let p = match provider(self.model_flag.as_deref(), Some(&self.home)) {
                Ok(p) => {
                    if let Some(req_name) = settings.provider.as_deref()
                        && !config::load_providers(&self.home)
                            .is_ok_and(|m| m.contains_key(req_name))
                        && let Ok(fb) = fallback_gui_provider(&self.home, settings)
                    {
                        eff_settings.provider = None;
                        fb
                    } else {
                        p
                    }
                }
                Err(_) => {
                    let fb = fallback_gui_provider(&self.home, settings)
                        .map_err(log10_host::error::Error::Config)?;
                    eff_settings.provider = None;
                    fb
                }
            };
            let built = Rc::new(
                p.model(self.secrets.clone())
                    .map_err(log10_host::error::Error::Config)?,
            );
            *self.cached.borrow_mut() = Some(CachedModel {
                db_stamp,
                toml_stamp,
                cfg_stamp,
                req_provider: settings.provider.clone(),
                eff_provider: eff_settings.provider.clone(),
                model: Rc::clone(&built),
            });
            built
        };
        m.send(req, &eff_settings, resolve).await
    }

    fn providers(&self) -> Vec<String> {
        config::load_providers(&self.home)
            .map(|m| m.into_keys().collect())
            .unwrap_or_default()
    }
}

/// The resident Host: one user-only socket, the discovery file in the home, Ctrl-C to end.
fn serve(o: &Serve, seal: &'static Seal) -> Result<i32, String> {
    let home = home(o.home.as_deref())?;
    let effort = provider(o.model.as_deref(), Some(&home))
        .ok()
        .and_then(|p| p.effort);
    let store = Rc::new(store(&home)?);
    let resident =
        mcp::CellPlatform::resident(&home, std::env::current_dir().map_err(|e| e.to_string())?);
    // One runtime and one local set from the MCP servers' start to the end: the servers' tasks
    // live in them.
    let rt = runtime()?;
    let local = tokio::task::LocalSet::new();
    let secrets = local.block_on(&rt, secrets(&home));
    let port = Rc::new(connections::Port {
        home: home.clone(),
        secrets: Rc::clone(&secrets),
    });
    let model = Rc::new(connections::LocalChat::new(
        &home,
        ServeModel {
            home: home.clone(),
            model_flag: o.model.clone(),
            cached: std::cell::RefCell::new(None),
            secrets,
        },
    ));
    let child_home = home.clone();
    let child_seq = std::cell::Cell::new(0_u64);
    let cells: log10_ext::agents::Cells = Rc::new(move |ws: &Path| {
        let seq = child_seq.get();
        child_seq.set(seq + 1);
        log10_host::cell::launch_os(
            &child_home,
            ws,
            &format!("resident-{}-{seq}", std::process::id()),
        )
        .map_or_else(
            |_| Rc::new(log10_host::cell::NoCell) as Rc<dyn log10_host::cell::Cell>,
            |l| l.cell,
        )
    });
    let (ext, roles, wiring) = local.block_on(&rt, setup(&home, resident, cells))?;
    let host = Rc::new(
        Host::new(store, model, seal, home.clone(), ext, roles.roles)
            .map_err(|e| e.to_string())?
            .with_role_data(roles.data)
            .with_effort(effort)
            .with_providers(port),
    );
    wiring.bind(&host);
    local.block_on(&rt, async {
        wiring.spawn_resident();
        if notify::enabled() {
            tokio::task::spawn_local(log10_ext::notify::watch(
                host.subscribe(),
                Rc::new(notify::Toast),
            ));
        }
        let (h, dir) = (Rc::clone(&host), home.clone());
        let server =
            tokio::task::spawn_local(async move { log10_host::transport::serve(h, dir).await });
        let _a2a = if o.a2a {
            Some(serve_a2a(&host, &home, seal).await?)
        } else {
            None
        };
        // Announce the discovery file once the socket exists.
        for _ in 0..500 {
            if server.is_finished() || log10_host::transport::discover(&home).is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        if log10_host::transport::discover(&home).is_some() {
            writeln!(
                std::io::stdout(),
                "{}",
                home.join(log10_host::transport::DISCOVERY).display()
            )
            .ok();
        }
        if !server.is_finished() {
            tokio::signal::ctrl_c().await.ok();
            server.abort();
            // Let the aborted task drop its guard (the discovery file).
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        match server.await {
            Ok(Ok(())) => Ok(0),
            Ok(Err(e)) => Err(e.to_string()),
            Err(e) if e.is_cancelled() => Ok(0),
            Err(e) => Err(e.to_string()),
        }
    })
}

/// `serve --a2a`: the endpoints the person wrote in `home/a2a.toml`, a fresh token in
/// `home/a2a.token`, each session in a cell executor of its endpoint's workspace.
async fn serve_a2a<S: Store + 'static, M: log10_host::model::Model + 'static>(
    host: &Rc<Host<S, M>>,
    home: &Path,
    seal: &'static Seal,
) -> Result<tokio::task::JoinHandle<()>, String> {
    let cfg = log10_ext::a2a::Config::load(home)?;
    let token = log10_host::transport::token().map_err(|e| e.to_string())?;
    let file = home.join("a2a.token");
    std::fs::write(&file, &token).map_err(|e| format!("{}: {e}", file.display()))?;
    let op = seal.operator(
        log10_proto::OperatorId("owner".into()),
        log10_proto::RoleName("owner".into()),
    );
    let home_dir = home.to_path_buf();
    let cells: log10_ext::a2a::Cells =
        Rc::new(move |ws: &Path| exec::launch_executor(&home_dir, ws).map(|l| l.cell));
    let (addr, jobs) = log10_ext::a2a::serve(Rc::clone(host), op, cfg, token, cells)
        .await
        .map_err(|e| e.to_string())?;
    writeln!(
        std::io::stdout(),
        "a2a: http://{addr}/ (token in {})",
        file.display()
    )
    .ok();
    Ok(jobs)
}

/// Reports the home's and the cell's state; changes nothing unless asked to revoke or uninstall.
fn doctor(flag: Option<&Path>, revoke: Option<&Path>, uninstall: bool) -> Result<i32, String> {
    let home = home(flag)?;
    let mut out = std::io::stdout().lock();
    let fail = |e: std::io::Error| e.to_string();
    cell_doctor(&home, revoke, uninstall, &mut out)?;
    writeln!(out, "home: {}", home.display()).map_err(fail)?;
    for f in ["config.json", "settings.json"] {
        writeln!(out, "{f}: {}", yes_no(home.join(f).exists())).map_err(fail)?;
    }
    writeln!(out, "keys: {}", yes_no(home.join("keys").is_dir())).map_err(fail)?;
    // Read the store only if it exists: doctor creates nothing.
    let n = if home.join("store").join("sessions").is_dir() {
        let s = store(&home)?;
        let rt = runtime()?;
        rt.block_on(Store::list(&s))
            .map_err(|e| e.to_string())?
            .len()
    } else {
        0
    };
    writeln!(out, "store: {n} sessions").map_err(fail)?;
    match log10_host::transport::discover(&home) {
        Some(d) => writeln!(
            out,
            "resident host: {} (pid {}, version {})",
            d.name, d.pid, d.version
        )
        .map_err(fail)?,
        None => writeln!(out, "resident host: none").map_err(fail)?,
    }
    Ok(0)
}

/// The cell part of `doctor`: support, trusted folders with their origin, granted folders;
/// `revoke` undoes one folder's trust, `uninstall` every trust and grant (from the records).
#[cfg(windows)]
fn cell_doctor(
    home: &Path,
    revoke: Option<&Path>,
    uninstall: bool,
    out: &mut impl Write,
) -> Result<(), String> {
    use log10_cell::windows;
    let fail = |e: std::io::Error| e.to_string();
    if let Some(f) = revoke {
        let f = std::path::absolute(f).map_err(fail)?;
        windows::revoke(home, &f).map_err(fail)?;
        writeln!(out, "revoked: {}", f.display()).map_err(fail)?;
    }
    if uninstall {
        for f in windows::trusted_folders(home).map_err(fail)? {
            windows::revoke(home, &f).map_err(fail)?;
            writeln!(out, "revoked: {}", f.display()).map_err(fail)?;
        }
        windows::uninstall(home).map_err(fail)?;
        writeln!(out, "uninstalled: every grant log10 recorded").map_err(fail)?;
    }
    let support = match windows::capability_sid(windows::TOOLCHAIN_CAPABILITY) {
        Ok(_) => "Windows AppContainer + Job",
        Err(_) => "unavailable (capability SIDs cannot be derived)",
    };
    writeln!(out, "cell: {support}").map_err(fail)?;
    let shell = log10_cell::Shell::for_cell(true);
    let tools = log10_cell::shipped_tools();
    writeln!(
        out,
        "cell shell: {} ({})",
        shell.name(),
        tools.map_or_else(
            || format!(
                "no tools\\ beside log10: {} in cell, {} on host",
                shell.name(),
                log10_cell::Shell::for_cell(false).name()
            ),
            |d| d.display().to_string()
        )
    )
    .map_err(fail)?;
    for f in windows::trusted_folders(home).map_err(fail)? {
        let origin = match windows::origin(home, &f).map_err(fail)? {
            Some(false) => "own files",
            Some(true) => "from outside: sessions start external",
            None => "origin not recorded: treated as outside",
        };
        writeln!(out, "trusted: {} ({origin})", f.display()).map_err(fail)?;
    }
    for d in windows::installed(home).map_err(fail)? {
        writeln!(out, "cell may run: {}", d.display()).map_err(fail)?;
    }
    // The PATH a session gives the cell (as `exec` builds it), read from the ACLs (S9).
    let host = std::env::var_os("PATH").unwrap_or_default();
    let dirs = log10_cell::shipped_tools()
        .into_iter()
        .chain(std::env::split_paths(&host));
    let path = std::env::join_paths(dirs).map_err(|e| e.to_string())?;
    writeln!(
        out,
        "cell PATH (a folder closed to apps and not yours is copied, up to {} MB and {} files):",
        windows::MAX_COPY_BYTES >> 20,
        windows::MAX_COPY_FILES
    )
    .map_err(fail)?;
    for t in windows::survey(home, &path) {
        writeln!(out, "  {}: {}", t.dir.display(), t.access).map_err(fail)?;
    }
    let missing = windows::unavailable_commands(home, &path);
    writeln!(
        out,
        "commands the cell cannot run: {}",
        if missing.is_empty() {
            "none".to_owned()
        } else {
            missing.join(", ")
        }
    )
    .map_err(fail)?;
    Ok(())
}

#[cfg(not(windows))]
fn cell_doctor(
    _: &Path,
    revoke: Option<&Path>,
    uninstall: bool,
    out: &mut impl Write,
) -> Result<(), String> {
    if revoke.is_some() || uninstall {
        return Err("there is nothing to revoke: the Linux cell keeps no grants".into());
    }
    writeln!(
        out,
        "cell: not wired on this platform yet (unit C2); exec needs --cell host"
    )
    .map_err(|e| e.to_string())
}

/// "Your own files, or from outside?" (design §3.4), asked once at trust time.
#[cfg(windows)]
fn ask_origin(folder: &Path) -> Result<bool, String> {
    use std::io::{BufRead, IsTerminal};
    if !std::io::stdin().is_terminal() {
        return Err(
            "say whether the files are your own (--own) or came from outside (--external)".into(),
        );
    }
    let mut err = std::io::stderr();
    loop {
        write!(
            err,
            "Are the files in {} your own [o], or from outside, e.g. someone else's repository [x]? ",
            folder.display()
        )
        .map_err(|e| e.to_string())?;
        err.flush().ok();
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        match line.trim() {
            "o" | "O" => return Ok(false),
            "x" | "X" => return Ok(true),
            "" if line.is_empty() => return Err("no answer".into()),
            _ => {}
        }
    }
}

/// The one-time grants of the Windows cell (design §3.4): read+execute on log10's own folder
/// (it holds `tools\`) and on each toolchain, then Modify for the cell on `folder`. A floor action:
/// only the person at the command line gives it, never a tool. `--revoke` undoes the folder's.
#[cfg(windows)]
fn trust(
    flag: Option<&Path>,
    folder: &Path,
    toolchains: &[PathBuf],
    revoke: bool,
    external: Option<bool>,
) -> Result<i32, String> {
    use log10_cell::windows;
    let home = home(flag)?;
    let abs = |p: &Path| std::path::absolute(p).map_err(|e| e.to_string());
    let folder = abs(folder)?;
    let mut out = std::io::stdout().lock();
    let fail = |e: std::io::Error| e.to_string();
    if revoke {
        windows::revoke(&home, &folder).map_err(fail)?;
        writeln!(out, "revoked: {}", folder.display()).map_err(fail)?;
        return Ok(0);
    }
    let external = match external {
        Some(x) => x,
        None => ask_origin(&folder)?,
    };
    let exe = std::env::current_exe().map_err(fail)?;
    let mut dirs = vec![exe.parent().ok_or("log10 has no folder")?.to_path_buf()];
    for t in toolchains {
        dirs.push(abs(t)?);
    }
    let i = windows::install(&home, &dirs).map_err(|e| format!("install: {e}"))?;
    for (d, t) in &i.granted {
        writeln!(out, "cell may run: {} ({t:?})", d.display()).map_err(fail)?;
    }
    let r = windows::trust(&home, &folder).map_err(|e| format!("trust: {e}"))?;
    windows::set_origin(&home, &folder, external).map_err(fail)?;
    writeln!(
        out,
        "trusted: {} ({}; walk {:?}, low label {}, {} secret files hidden)",
        folder.display(),
        if external {
            "from outside: sessions start external"
        } else {
            "own files"
        },
        r.granted,
        r.labeled,
        r.hidden.len()
    )
    .map_err(fail)?;
    Ok(0)
}

#[cfg(not(windows))]
fn trust(
    _: Option<&Path>,
    _: &Path,
    _: &[PathBuf],
    _: bool,
    _: Option<bool>,
) -> Result<i32, String> {
    Err("trust is for the Windows cell; the Linux cell needs none (unit C2)".into())
}

fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

/// `--role cell-exec`: the executor inside a cell, serving the tools on stdin/stdout, with the
/// shell shipped in `tools/` next to this binary (design §3.4).
fn cell_exec() -> Result<i32, String> {
    let root = std::env::current_dir().map_err(|e| e.to_string())?;
    let tools = log10_cell::Tools::for_executor(root);
    let rt = runtime()?;
    rt.block_on(log10_cell::exec::serve_stdio(tools))
        .map_err(|e| e.to_string())?;
    Ok(0)
}

#[cfg(windows)]
fn desktop_role() -> Result<i32, String> {
    let rt = runtime()?;
    rt.block_on(log10_desktop::windows::serve_stdio())
        .map_err(|e| e.to_string())?;
    Ok(0)
}

#[cfg(not(windows))]
fn desktop_role() -> Result<i32, String> {
    Err("desktop role is only supported on Windows so far".into())
}

/// The words of `log10 ext ...` and its `--home`. After `--` every word is a value as given
/// (the GUI passes a page's values there, so a value never reads as a flag).
fn ext_args(args: &[String]) -> (Vec<String>, Option<PathBuf>) {
    let (mut rest, mut flag, mut it) = (Vec::new(), None, args.iter());
    while let Some(a) = it.next() {
        match a.as_str() {
            "--" => {
                rest.extend(it.by_ref().cloned());
            }
            "--home" => flag = it.next().map(PathBuf::from),
            _ => rest.push(a.clone()),
        }
    }
    (rest, flag)
}

/// `log10 ext ...` (the MCP servers and bundles of the user's home).
fn ext(args: &[String]) -> Result<i32, String> {
    let (rest, flag) = ext_args(args);
    let home = home(flag.as_deref())?;
    let p = mcp::CellPlatform::resident(&home, home.clone());
    let fs = FsHome(home.clone());
    let check = |n: &str| log10_ext::mcp::approval(&fs, &p, n);
    let rt = runtime()?;
    let local = tokio::task::LocalSet::new();
    local.block_on(&rt, async {
        let (shared, declare) = cli_extensions(&home).await?;
        let builtins = units_of(&shared, &declare)?;
        let secrets = log10_secrets::OsSecrets::open("log10");
        // Tools, roles and MCP servers against everything registered; the unit's commands pinned.
        let unit_check = log10_ext::units::checker(&home, &shared, cmd_shell(&p), Some(&p));
        let cx = ext_cmd::Ctx {
            builtins: &builtins,
            approvals: &check,
            secrets: &secrets,
            confirm: &ext_cmd::confirm,
            check: &unit_check,
            get: &log10_host::fetch::HttpFetch::new().map_err(|e| e.to_string())?,
        };
        ext_cmd::run(&rest, &home, &mut std::io::stdout().lock(), &cx).await
    })
}

/// The built-in units of this build, as the Host gathers them from its extensions
/// (`Host::builtin_units`): `log10 ext` and the TUI list the same units the Host runs. What
/// sits beside this executable counts (the browser only with its engine).
pub(crate) async fn builtin_units(home: &Path) -> Result<Vec<log10_host::ext::Manifest>, String> {
    let (ext, declare) = cli_extensions(home).await?;
    units_of(&ext, &declare)
}

/// The extensions a Host of this build shares between generations, and its declared ones' maker:
/// what `log10 ext` counts as registered. Without the MCP servers (they would start).
async fn cli_extensions(
    home: &Path,
) -> Result<(Vec<Rc<dyn Extension>>, log10_host::host::Declare), String> {
    let platform = mcp::CellPlatform::resident(home, home.to_path_buf());
    let cells: log10_ext::agents::Cells =
        Rc::new(|_| Rc::new(log10_host::cell::NoCell) as Rc<dyn log10_host::cell::Cell>);
    let (ext, _, wiring) =
        setup_with_mcp::<FsStore, ServeModel>(home, platform, cells, false).await?;
    Ok((ext, wiring.declare))
}

/// The built-in units `ext` and the declared extensions bring; the MCP extension brings only its
/// own unit.
fn units_of(
    ext: &[Rc<dyn Extension>],
    declare: &log10_host::host::Declare,
) -> Result<Vec<log10_host::ext::Manifest>, String> {
    let mut all = ext.to_vec();
    all.extend(declare(&[])?);
    let mut units = log10_host::host::builtin_units(&all);
    if !units.iter().any(|u| u.id == "mcp") {
        units.push(log10_host::ext::Manifest::builtin("mcp"));
    }
    Ok(units)
}

fn say(out: &mut impl Write, s: String) -> Result<i32, String> {
    writeln!(out, "{s}").map(|()| 0).map_err(|e| e.to_string())
}

/// A double-click of `log10.exe` (no arguments, no console) opens the window when the GUI sits
/// beside it; from a terminal the same program is the TUI.
fn open_gui_if_no_console() -> bool {
    use std::io::IsTerminal;
    if std::env::args_os().len() > 1 || std::io::stdout().is_terminal() {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    let name = if cfg!(windows) {
        "log10-gui.exe"
    } else {
        "log10-gui"
    };
    let gui = dir.join(name);
    // Null stdio: a double-click has no handles worth forwarding, and an inherited pipe (a test
    // harness, a caller reading our stdout) would keep that caller waiting on the GUI forever.
    gui.is_file()
        && std::process::Command::new(gui)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
}

fn main() -> ExitCode {
    // Run as `tool` (a link to this program, see scripts/package.ps1): the in-cell command that
    // calls the session's tools. Before anything else: no runtime, no home, no parsing.
    let exe = std::env::current_exe().ok();
    if exe
        .as_deref()
        .and_then(|p| p.file_stem())
        .is_some_and(|s| s.eq_ignore_ascii_case("tool"))
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        std::process::exit(log10_cell::nested::client_main(&args));
    }
    if open_gui_if_no_console() {
        return ExitCode::SUCCESS;
    }
    // The stdout lock is taken per command, never held across a runtime: the executor's tokio
    // writes stdout from blocking threads, which need that lock.
    let ran = match args::parse(std::env::args().skip(1)) {
        Ok(Cmd::Help) => say(&mut std::io::stdout().lock(), args::HELP.into()),
        Ok(Cmd::Version) => say(
            &mut std::io::stdout().lock(),
            format!("log10 {}", env!("CARGO_PKG_VERSION")),
        ),
        Ok(Cmd::Tui) => seal().and_then(tui::run),
        Ok(Cmd::Exec(o)) => seal().and_then(|s| exec::run(&o, s, &mut std::io::stdout().lock())),
        Ok(Cmd::Serve(o)) => seal().and_then(|s| serve(&o, s)),
        Ok(Cmd::Doctor {
            home,
            revoke,
            uninstall,
        }) => doctor(home.as_deref(), revoke.as_deref(), uninstall),
        Ok(Cmd::Trust {
            home,
            folder,
            toolchains,
            revoke,
            external,
        }) => trust(home.as_deref(), &folder, &toolchains, revoke, external),
        Ok(Cmd::Ext(a)) => ext(&a),
        Ok(Cmd::CellExec) => cell_exec(),
        Ok(Cmd::Desktop) => desktop_role(),
        Err(e) => {
            writeln!(std::io::stderr(), "log10: {e}").ok();
            return ExitCode::from(2);
        }
    };
    match ran {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(e) => {
            writeln!(std::io::stderr(), "log10: {e}").ok();
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use super::*;

    /// A page's value after `--` stays a value: it cannot move the home.
    #[test]
    fn ext_values_after_the_separator_are_not_flags() {
        let a: Vec<String> = ["--home", "/h", "set", "u", "k", "--", "--home", "--json"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let (rest, home) = ext_args(&a);
        assert_eq!(home, Some(PathBuf::from("/h")));
        assert_eq!(rest, ["set", "u", "k", "--home", "--json"]);
    }

    /// `log10 ext` sees the units the Host registers, not a list of its own.
    #[test]
    fn ext_lists_the_builds_units() {
        let home = std::env::temp_dir().join(format!("log10-units-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap_or_default();
        let units = runtime()
            .and_then(|rt| tokio::task::LocalSet::new().block_on(&rt, builtin_units(&home)))
            .unwrap_or_default();
        std::fs::remove_dir_all(&home).ok();
        let ids: Vec<&str> = units.iter().map(|u| u.id.as_str()).collect();
        for want in [
            "files",
            "skills",
            "artifacts",
            "agents",
            "mcp",
            "system-one",
            "stats",
            "diff",
            "files-view",
        ] {
            assert!(ids.contains(&want), "{want} missing from {ids:?}");
        }
        // The browser comes only with its engine beside the executable (not in a test).
        assert!(!ids.contains(&"browser"));
    }

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        let d = exe
            .parent()
            .unwrap()
            .join(format!("home-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn default_home_is_the_log10_folder() {
        let w = default_home(true, &env(&[("LOCALAPPDATA", "/L")])).unwrap();
        assert_eq!(w, Path::new("/L").join("log10"));
        let x = default_home(false, &env(&[("XDG_DATA_HOME", "/X"), ("HOME", "/h")])).unwrap();
        assert_eq!(x, Path::new("/X").join("log10"));
        let h = default_home(false, &env(&[("HOME", "/h")])).unwrap();
        assert_eq!(h, Path::new("/h/.local/share/log10"));
        assert!(default_home(true, &env(&[])).is_none());
    }

    #[test]
    fn writing_a_home_stays_inside_the_log10_folder() {
        let base = scratch("old");
        let b = base.display().to_string();
        let h = default_home(true, &env(&[("LOCALAPPDATA", &b)])).unwrap();
        FsStore::open(h.join("store")).unwrap();
        std::fs::write(h.join("config.json"), "{}").unwrap();
        let names: Vec<_> = std::fs::read_dir(&base)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, ["log10"]);
        assert!(h.join("config.json").is_file());
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn environment_beats_the_file_and_the_file_beats_defaults() {
        let home = scratch("prec");
        std::fs::write(
            home.join("config.json"),
            r#"{"provider":"openai-chat","base_url":"http://x/v1","model":"fm","key":"main","effort":"low"}"#,
        )
        .unwrap();
        let none = env(&[]);
        let p = provider_in(None, Some(&home), &none).unwrap();
        let got = (
            p.cfg.format.as_str(),
            p.cfg.base_url.as_str(),
            p.cfg.model.as_str(),
        );
        assert_eq!(got, ("chat", "http://x/v1", "fm"));
        assert_eq!(
            (p.key.as_deref(), p.effort.as_deref()),
            (Some("main"), Some("low"))
        );
        // Environment beats the file, field by field; a key env name beats the key file.
        let e = env(&[
            ("LOG10_PROVIDER", "anthropic"),
            ("LOG10_MODEL", "em"),
            ("LOG10_BASE_URL", "http://e"),
            ("LOG10_API_KEY_ENV", "MY_KEY"),
            ("LOG10_EFFORT", "high"),
        ]);
        let p = provider_in(None, Some(&home), &e).unwrap();
        let got = (
            p.cfg.format.as_str(),
            p.cfg.base_url.as_str(),
            p.cfg.model.as_str(),
        );
        assert_eq!(got, ("anthropic", "http://e", "em"));
        assert_eq!(p.cfg.api_key_env, "MY_KEY");
        assert_eq!(
            (p.key.as_deref(), p.effort.as_deref()),
            (None, Some("high"))
        );
        // --model beats both.
        assert_eq!(
            provider_in(Some("cli"), Some(&home), &e).unwrap().cfg.model,
            "cli"
        );
        // No home: no file is read, and the missing provider is an error naming the setting.
        assert!(provider_in(Some("m"), None, &none).is_err());
        std::fs::remove_dir_all(&home).ok();
    }
}
