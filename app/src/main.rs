#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
mod screenshots;

use signal_desk_core::{now_ms, Config, DeltaRequest, Engine, Market};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::PathBuf,
    process::Command,
    sync::Mutex,
    time::{Duration, Instant},
};
use wisp::ui::{widgets::text, Element};
use wisp::{App, Ctx, WindowId};
use wisp_webview::scheme::{self, Files};
use wisp_webview::{Event, Webview, WebviewOptions};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Desk,
    Float,
    Strip,
}

impl Mode {
    fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Desk => (1180, 850),
            Self::Float => (430, 760),
            Self::Strip => (1100, 220),
        }
    }
    fn minimum(self) -> (u32, u32) {
        match self {
            Self::Desk => (1000, 835),
            Self::Float => (380, 650),
            Self::Strip => (980, 220),
        }
    }
    fn pinned(self) -> bool {
        self != Self::Desk
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Geometry {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    pinned: bool,
}

#[derive(Default, Deserialize, Serialize)]
struct SavedWindows {
    mode: Mode,
    modes: BTreeMap<Mode, Geometry>,
    #[serde(skip)]
    pending: Option<PendingGeometry>,
    #[serde(skip)]
    generation: u64,
}

struct PendingGeometry {
    until: Instant,
    position: bool,
    size: bool,
    position_requested: bool,
}

impl SavedWindows {
    fn current(&self) -> CommandResult<WindowState> {
        let geometry = self
            .modes
            .get(&self.mode)
            .ok_or("Window state unavailable")?;
        Ok(WindowState {
            mode: self.mode,
            pinned: geometry.pinned,
            maximized: false,
            fullscreen: false,
        })
    }

    fn requested(&mut self, mode: Mode, geometry: Geometry, now: Instant) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.mode = mode;
        self.modes.insert(mode, geometry);
        // GTK/WM geometry requests complete later. Keep the requested dimensions
        // until acknowledged, with a bounded grace period for WM-normalized values.
        self.pending = Some(PendingGeometry {
            until: now + Duration::from_secs(1),
            position: true,
            size: true,
            position_requested: false,
        });
        self.generation
    }

    fn acknowledge_position(&mut self, x: i32, y: i32) {
        if let (Some(pending), Some(geometry)) = (&mut self.pending, self.modes.get(&self.mode)) {
            if (x, y) == (geometry.x, geometry.y) {
                pending.position = false;
            }
        }
    }

    fn acknowledge_size(&mut self, width: u32, height: u32) {
        if let (Some(pending), Some(geometry)) = (&mut self.pending, self.modes.get(&self.mode)) {
            if (width, height) == (geometry.width, geometry.height) {
                pending.size = false;
            }
        }
    }

    fn deferred_position(&mut self, generation: u64, fallback: bool) -> Option<(i32, i32)> {
        if generation != self.generation {
            return None;
        }
        let pending = self.pending.as_mut()?;
        if pending.position_requested || (pending.size && !fallback) {
            return None;
        }
        pending.position_requested = true;
        pending.until = Instant::now() + Duration::from_secs(1);
        let geometry = self.modes.get(&self.mode)?;
        Some((geometry.x, geometry.y))
    }

    fn remember(&mut self, observed: Geometry, now: Instant) {
        self.acknowledge_position(observed.x, observed.y);
        self.acknowledge_size(observed.width, observed.height);
        if let Some(geometry) = self.modes.get_mut(&self.mode) {
            let pending = self.pending.as_ref();
            if !pending.is_some_and(|pending| {
                !pending.position_requested || (now < pending.until && pending.position)
            }) {
                geometry.x = observed.x;
                geometry.y = observed.y;
            }
            if !pending.is_some_and(|pending| now < pending.until && pending.size) {
                geometry.width = observed.width;
                geometry.height = observed.height;
            }
            // Pin is requested application state, never an immediate native readback.
        }
    }

    fn toggle_pin(&mut self) -> CommandResult<WindowState> {
        let geometry = self
            .modes
            .get_mut(&self.mode)
            .ok_or("Window state unavailable")?;
        geometry.pinned = !geometry.pinned;
        self.current()
    }
}

struct DesktopState {
    windows: Mutex<SavedWindows>,
    state_path: PathBuf,
    qa_path: Option<PathBuf>,
}

#[derive(Serialize)]
struct WindowState {
    mode: Mode,
    pinned: bool,
    maximized: bool,
    fullscreen: bool,
}

type CommandResult<T = ()> = Result<T, String>;

const UNAVAILABLE: &str = "Window operation unavailable";

/// wisp-webview speaks logical pixels; the saved geometry is in physical
/// pixels, as the Tauri build saved it.
fn to_physical(web: &Webview, value: f64) -> i32 {
    (value * web.scale_factor()).round() as i32
}

fn to_logical(web: &Webview, value: i64) -> f64 {
    value as f64 / web.scale_factor()
}

fn capture(web: &Webview) -> CommandResult<Geometry> {
    // Wayland does not say where a window is; the launcher runs the app on X11.
    let (x, y) = web.position().unwrap_or((0.0, 0.0));
    let (width, height) = web.size().ok_or(UNAVAILABLE)?;
    Ok(Geometry {
        x: to_physical(web, x),
        y: to_physical(web, y),
        width: to_physical(web, width).max(0) as u32,
        height: to_physical(web, height).max(0) as u32,
        pinned: false, // Geometry sampling does not read the asynchronous native pin flag.
    })
}

fn remember(web: &Webview, state: &DesktopState) -> CommandResult {
    if web.is_maximized() || web.is_fullscreen() {
        return Ok(());
    }
    let geometry = capture(web)?;
    let mut saved = state
        .windows
        .lock()
        .map_err(|_| "Window state unavailable")?;
    saved.remember(geometry, Instant::now());
    Ok(())
}

fn persist(state: &DesktopState) {
    if let Ok(saved) = state.windows.lock() {
        if let (Some(parent), Ok(bytes)) = (state.state_path.parent(), serde_json::to_vec(&*saved))
        {
            if fs::create_dir_all(parent).is_ok() {
                let temporary = state.state_path.with_extension("json.tmp");
                if fs::write(&temporary, bytes).is_ok() {
                    let _ = fs::rename(temporary, &state.state_path);
                }
            }
        }
    }
}

fn place_after_resize(
    web: &Webview,
    state: &DesktopState,
    generation: u64,
    fallback: bool,
) -> CommandResult {
    let position = state
        .windows
        .lock()
        .map_err(|_| "Window state unavailable")?
        .deferred_position(generation, fallback);
    if let Some((x, y)) = position {
        web.set_position(to_logical(web, x.into()), to_logical(web, y.into()));
    }
    Ok(())
}

// Clamp the complete frameless window, including its drag bar, after monitor changes.
fn clamp(mut geometry: Geometry, area: (i32, i32, u32, u32), minimum: (u32, u32)) -> Geometry {
    let (x, y, width, height) = area;
    geometry.width = geometry.width.max(minimum.0).min(width.max(1));
    geometry.height = geometry.height.max(minimum.1).min(height.max(1));
    geometry.x = geometry
        .x
        .clamp(x, x.saturating_add((width - geometry.width) as i32));
    geometry.y = geometry
        .y
        .clamp(y, y.saturating_add((height - geometry.height) as i32));
    geometry
}

/// Sizes and places the window for `mode`. Returns the request's generation:
/// a placement one second later (`Msg::Place`) covers a compositor that
/// normalizes the size or sends no event for an unchanged one.
fn apply_mode(
    web: &Webview,
    state: &DesktopState,
    mode: Mode,
) -> CommandResult<(WindowState, u64)> {
    web.set_fullscreen(false);
    web.set_maximized(false);
    let saved_geometry = state
        .windows
        .lock()
        .map_err(|_| "Window state unavailable")?
        .modes
        .get(&mode)
        .copied();
    // The work area of the monitor the window is on; the window opens where
    // the saved geometry of its mode puts it.
    let area = web.work_area().ok_or("Monitor unavailable")?;
    let area = (
        to_physical(web, area.x),
        to_physical(web, area.y),
        to_physical(web, area.width).max(0) as u32,
        to_physical(web, area.height).max(0) as u32,
    );
    let scale = web.scale_factor();
    let scaled = |value: u32| (f64::from(value) * scale).round() as u32;
    let (width, height) = mode.dimensions();
    let initial = Geometry {
        x: area.0 + scaled(16) as i32,
        y: if mode == Mode::Strip {
            area.1 + area.3.saturating_sub(scaled(height + 16)) as i32
        } else {
            area.1 + scaled(24) as i32
        },
        width: scaled(width),
        height: scaled(height),
        pinned: mode.pinned(),
    };
    let minimum = mode.minimum();
    let minimum = (scaled(minimum.0).min(area.2), scaled(minimum.1).min(area.3));
    let geometry = clamp(saved_geometry.unwrap_or(initial), area, minimum);
    // Lower the old minimum first so switching from Desk to Strip can shrink.
    web.set_min_size(1.0, 1.0);
    web.set_size(
        to_logical(web, geometry.width.into()),
        to_logical(web, geometry.height.into()),
    );
    web.set_min_size(
        to_logical(web, minimum.0.into()),
        to_logical(web, minimum.1.into()),
    );
    web.set_always_on_top(geometry.pinned);
    let generation = state
        .windows
        .lock()
        .map_err(|_| "Window state unavailable")?
        .requested(mode, geometry, Instant::now());
    let (width, height) = web.size().ok_or(UNAVAILABLE)?;
    state
        .windows
        .lock()
        .map_err(|_| "Window state unavailable")?
        .acknowledge_size(
            to_physical(web, width).max(0) as u32,
            to_physical(web, height).max(0) as u32,
        );
    // KWin clamps a position against the OLD size until the resize is configured.
    // Place only after the matching native size, or after a bounded fallback for
    // compositors that normalize the requested size or omit an unchanged event.
    place_after_resize(web, state, generation, false)?;
    Ok((
        WindowState {
            mode,
            pinned: geometry.pinned,
            maximized: false,
            fullscreen: false,
        },
        generation,
    ))
}

fn native_state(web: &Webview, state: &DesktopState) -> CommandResult<WindowState> {
    let mut result = state
        .windows
        .lock()
        .map_err(|_| "Window state unavailable")?
        .current()?;
    result.maximized = web.is_maximized();
    result.fullscreen = web.is_fullscreen();
    Ok(result)
}

fn event_url(event: &str) -> Option<String> {
    if !(event.starts_with("KXBTC15M-")
        && event.len() > 9
        && event.len() <= 80
        && event
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'-'))
    {
        return None;
    }
    Some(format!(
        "https://kalshi.com/markets/kx/m/{}",
        event.to_ascii_lowercase()
    ))
}

fn current_event_url(market: &Market, now: i64) -> Option<String> {
    (market.selection_state == "current"
        && market.open_ms <= now
        && now < market.close_ms
        && matches!(market.status.as_str(), "active" | "open"))
    .then(|| event_url(&market.event_ticker))
    .flatten()
}

fn open_kalshi(engine: &Engine) -> CommandResult {
    let market = engine
        .snapshot()
        .market
        .ok_or("Current market unavailable")?;
    let url = current_event_url(&market, now_ms()).ok_or("Current event unavailable")?;
    let launcher = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("Kalshi Trading launcher unavailable")?
        .join(".local/bin/kalshi-trading");
    let mut child = Command::new(launcher)
        .arg(url)
        .spawn()
        .map_err(|_| "Kalshi Trading launcher unavailable")?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn qa_report(state: &DesktopState, report: &str) -> CommandResult {
    let path = state.qa_path.as_ref().ok_or("QA disabled")?;
    if report.len() > 256 * 1024 || serde_json::from_str::<serde_json::Value>(report).is_err() {
        return Err("Invalid QA report".into());
    }
    fs::write(path, report).map_err(|_| "QA report unavailable".into())
}

/// The app's identifier from the Tauri build; its data and settings folders
/// keep the name.
const IDENTIFIER: &str = "com.flintglade.signal-desk";

/// The app's data folder: `$XDG_DATA_HOME/<identifier>`, else
/// `~/.local/share/<identifier>`.
fn data_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .map(|d| d.join(IDENTIFIER))
}

/// The rolling 24 h history folder: `<data folder>/history`.
fn history_dir() -> Option<PathBuf> {
    data_dir().map(|d| d.join("history"))
}

/// Where the window geometry is kept: `$XDG_CONFIG_HOME/<identifier>`, else
/// `~/.config/<identifier>`, as in the Tauri build.
fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join(IDENTIFIER))
}

/// The interface, built in (`build.rs` embeds `ui/`).
static UI: Files = include!(concat!(env!("OUT_DIR"), "/ui_files.rs"));
const SCHEME: &str = "signal-desk";
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'none'; object-src 'none'; frame-src 'none'; base-uri 'none'; form-action 'none'";

/// The page's settings (`localStorage`: the tab, view, axis and scale) were
/// kept under the Tauri build's origin. On the first run on wisp they are
/// copied under this one, so the dashboard opens as it was left.
fn carry_over_view_settings(data: &std::path::Path, web_data: &std::path::Path) {
    let old = data.join("localstorage/tauri_localhost_0.localstorage");
    let folder = web_data.join("localstorage");
    let new = folder.join(format!("{SCHEME}_localhost_0.localstorage"));
    if new.exists() || !old.exists() || fs::create_dir_all(&folder).is_err() {
        return;
    }
    let wal = |path: &std::path::Path| {
        let mut name = path.as_os_str().to_owned();
        name.push("-wal");
        PathBuf::from(name)
    };
    if wal(&old).exists() && fs::copy(wal(&old), wal(&new)).is_err() {
        return;
    }
    if fs::copy(&old, &new).is_err() {
        let _ = fs::remove_file(wal(&new));
    }
}

#[derive(Debug)]
enum Msg {
    Web(Event),
    /// The second placement after a mode change, for this generation.
    Place(u64),
    /// Take a screenshot into this file.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Capture(PathBuf),
    /// SIGTERM, also sent at logout: close as the window's button does.
    Terminate,
}

struct Desk {
    engine: Engine,
    state: DesktopState,
    runtime: tokio::runtime::Handle,
    web: Option<Webview>,
    /// Screenshots asked for and not yet taken, by id.
    captures: HashMap<u64, PathBuf>,
    next_capture: u64,
}

#[derive(Deserialize)]
struct ModeArgs {
    mode: Mode,
}

#[derive(Deserialize)]
struct CompanionArgs {
    on: bool,
}

#[derive(Deserialize)]
struct DeltaArgs {
    #[serde(default)]
    request: Option<DeltaRequest>,
}

#[derive(Deserialize)]
struct ReportArgs {
    report: String,
}

fn args<T: DeserializeOwned>(json: &str) -> CommandResult<T> {
    serde_json::from_str(json).map_err(|_| "Invalid arguments".to_string())
}

fn json(value: impl Serialize) -> CommandResult<String> {
    serde_json::to_string(&value).map_err(|_| "Response unavailable".to_string())
}

impl Desk {
    /// The page's commands (desktop commands contract): a JSON answer, or an
    /// error message.
    fn command(
        &mut self,
        command: &str,
        arguments: &str,
        cx: &mut Ctx<Msg>,
    ) -> CommandResult<String> {
        let web = self.web.as_ref().ok_or(UNAVAILABLE)?;
        let state = &self.state;
        match command {
            "get_snapshot" => json(self.engine.snapshot()),
            "get_delta" => {
                let request = args::<Option<DeltaArgs>>(arguments)?.and_then(|a| a.request);
                json(self.engine.delta(&request.unwrap_or_default()))
            }
            "window_state" => json(native_state(web, state)?),
            "maximize_window" => {
                remember(web, state)?;
                if web.is_fullscreen() {
                    web.set_fullscreen(false);
                }
                web.set_maximized(!web.is_maximized());
                persist(state);
                json(native_state(web, state)?)
            }
            "fullscreen_window" => {
                remember(web, state)?;
                web.set_fullscreen(!web.is_fullscreen());
                persist(state);
                json(native_state(web, state)?)
            }
            "set_mode" => {
                let ModeArgs { mode } = args(arguments)?;
                remember(web, state)?;
                let (result, generation) = apply_mode(web, state, mode)?;
                cx.after(Duration::from_secs(1), Msg::Place(generation));
                persist(state);
                json(result)
            }
            "toggle_pin" => {
                {
                    let mut saved = state
                        .windows
                        .lock()
                        .map_err(|_| "Window state unavailable")?;
                    let pinned = !saved.current()?.pinned;
                    web.set_always_on_top(pinned);
                    saved.toggle_pin()?;
                }
                persist(state);
                json(native_state(web, state)?)
            }
            // The KWin docking script reads this title marker to dock Kalshi Trading
            // only while the dashboard's Companion space is on.
            "set_companion_space" => {
                let CompanionArgs { on } = args(arguments)?;
                web.set_title(if on {
                    "Signal Desk — companion space"
                } else {
                    "Signal Desk"
                });
                json(())
            }
            "drag_window" => {
                web.start_drag();
                json(())
            }
            "minimize_window" => {
                web.minimize();
                json(())
            }
            "close_window" => {
                web.request_close();
                json(())
            }
            "open_kalshi" => json(open_kalshi(&self.engine)?),
            "qa_report" => {
                let ReportArgs { report } = args(arguments)?;
                json(qa_report(state, &report)?)
            }
            _ => Err("Unknown command".into()),
        }
    }

    /// Keep the window's geometry and stop the feeds, before the window goes.
    fn wind_down(&mut self) {
        if let Some(web) = &self.web {
            let _ = remember(web, &self.state);
            persist(&self.state);
        }
        self.engine.shutdown();
    }
}

impl App for Desk {
    type Message = Msg;

    fn init(&mut self, cx: &mut Ctx<Msg>) {
        let (mode, saved) = match self.state.windows.lock() {
            Ok(windows) => (windows.mode, windows.modes.get(&windows.mode).copied()),
            Err(_) => (Mode::default(), None),
        };
        let (width, height) = saved.map_or(mode.dimensions(), |g| (g.width, g.height));
        let mut options =
            WebviewOptions::new("Signal Desk", scheme::url(SCHEME, "/index.html"))
                .size(f64::from(width), f64::from(height))
                .decorations(false)
                .background([0, 0, 0, 255])
                .app_id("signal-desk")
                .scheme(SCHEME, scheme::serve(UI, Some(CSP)));
        if let Some(geometry) = saved {
            options = options.position(f64::from(geometry.x), f64::from(geometry.y));
        }
        options = match data_dir() {
            Some(dir) => options.data_dir(dir.join("webview")),
            None => options.incognito(true),
        };
        if self.state.qa_path.is_some() {
            options = options.init_script("window.__KALSHI_QA__ = true;");
        }
        let origin = scheme::origin(SCHEME);
        let allow = move |url: &str| wisp_webview::same_origin(url, &origin);
        let web = match Webview::open(options, allow, cx.proxy(), Msg::Web) {
            Ok(web) => web,
            Err(error) => {
                eprintln!("Desktop initialization failed: {error}");
                self.engine.shutdown();
                cx.quit();
                return;
            }
        };
        match apply_mode(&web, &self.state, mode) {
            Ok((_, generation)) => cx.after(Duration::from_secs(1), Msg::Place(generation)),
            Err(error) => eprintln!("window placement: {error}"),
        }
        self.web = Some(web);
        #[cfg(target_os = "linux")]
        if let Some(dir) = data_dir().map(|d| d.join("screenshots")) {
            let proxy = cx.proxy();
            screenshots::start(&self.runtime, self.engine.clone(), dir, move |path| {
                proxy.send(Msg::Capture(path))
            });
        }
        let proxy = cx.proxy();
        self.runtime.spawn(async move {
            use tokio::signal::unix::{signal, SignalKind};
            if let Ok(mut term) = signal(SignalKind::terminate()) {
                if term.recv().await.is_some() {
                    proxy.send(Msg::Terminate);
                }
            }
        });
    }

    fn update(&mut self, msg: Msg, cx: &mut Ctx<Msg>) {
        match msg {
            Msg::Web(Event::Invoke(call)) => {
                let answer = self.command(&call.command, &call.args, cx);
                if let Some(web) = &self.web {
                    match answer {
                        Ok(value) => web.resolve(call.id, &value),
                        Err(error) => {
                            web.reject(call.id, &json(error).unwrap_or_else(|_| "null".into()))
                        }
                    }
                }
            }
            Msg::Web(Event::Moved { x, y }) => {
                if let Some(web) = &self.web {
                    let (x, y) = (to_physical(web, x), to_physical(web, y));
                    if let Ok(mut saved) = self.state.windows.lock() {
                        saved.acknowledge_position(x, y);
                    }
                }
            }
            Msg::Web(Event::Resized { width, height }) => {
                if let Some(web) = &self.web {
                    let size = (
                        to_physical(web, width).max(0) as u32,
                        to_physical(web, height).max(0) as u32,
                    );
                    let generation = self.state.windows.lock().ok().map(|mut saved| {
                        saved.acknowledge_size(size.0, size.1);
                        saved.generation
                    });
                    if let Some(generation) = generation {
                        let _ = place_after_resize(web, &self.state, generation, false);
                    }
                }
            }
            Msg::Place(generation) => {
                if let Some(web) = &self.web {
                    let _ = place_after_resize(web, &self.state, generation, true);
                }
            }
            Msg::Capture(path) => {
                let Some(web) = &self.web else { return };
                if web.is_minimized() {
                    eprintln!("screenshot {} skipped: window minimized", path.display());
                    return;
                }
                self.next_capture += 1;
                self.captures.insert(self.next_capture, path);
                web.snapshot(self.next_capture);
            }
            Msg::Web(Event::Snapshot { id, png }) => {
                #[cfg(target_os = "linux")]
                if let Some(path) = self.captures.remove(&id) {
                    if let Err(error) = png.and_then(|png| screenshots::write_png(&png, &path)) {
                        eprintln!("screenshot {}: {error}", path.display());
                    }
                }
                #[cfg(not(target_os = "linux"))]
                let _ = (id, png);
            }
            Msg::Web(Event::CloseRequested) => {
                self.wind_down();
                if let Some(web) = &mut self.web {
                    web.close();
                }
            }
            Msg::Terminate => {
                self.wind_down();
                cx.quit();
            }
            Msg::Web(Event::Closed) => cx.quit(),
            Msg::Web(Event::Failed(error)) => eprintln!("web engine: {error}"),
            Msg::Web(_) => {}
        }
    }

    fn view(&self, _: WindowId) -> Element<Msg> {
        text("").into()
    }
}

fn main() {
    // The web process inherits this. With WebKitGTK 2.54 defaults, whether a full collection follows the first one
    // depends on run conditions: in some runs of this app one came every ~20 s, in others none did, and objects
    // promoted by young collections, with the native memory behind them, stayed until WebKit's own memory-pressure
    // release at about 1 GB. With every collection full the web process levels off either way. Set before any
    // thread starts; a value already set is kept.
    if std::env::var_os("JSC_useGenerationalGC").is_none() {
        std::env::set_var("JSC_useGenerationalGC", "0");
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("signal-feed")
        .build()
        .expect("Feed runtime unavailable");
    let config = match history_dir() {
        Some(dir) => Config::load().with_history_dir(dir),
        None => Config::load(),
    };
    let engine = Engine::new(config);
    let feed_task = runtime.spawn(engine.clone().run());
    let state_path = config_dir()
        .map(|d| d.join("windows.json"))
        .unwrap_or_else(|| PathBuf::from("windows.json"));
    let saved = fs::metadata(&state_path)
        .ok()
        .filter(|metadata| metadata.len() <= 16 * 1024)
        .and_then(|_| fs::read(&state_path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let qa_path = std::env::var_os("SIGNAL_DESK_QA_REPORT")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    if let Some(dir) = data_dir() {
        carry_over_view_settings(&dir, &dir.join("webview/data"));
    }
    let desk = Desk {
        engine: engine.clone(),
        state: DesktopState {
            windows: Mutex::new(saved),
            state_path,
            qa_path,
        },
        runtime: runtime.handle().clone(),
        web: None,
        captures: HashMap::new(),
        next_capture: 0,
    };
    if let Err(error) = wisp::run_until_quit(desk) {
        eprintln!("Desktop initialization failed: {error}");
    }
    // Keep Tokio alive for the full native event loop and cancel every feed on close.
    engine.shutdown();
    runtime.block_on(async {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), feed_task).await;
    });
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(mode: Mode) -> Geometry {
        let (width, height) = mode.dimensions();
        Geometry {
            x: 16,
            y: 24,
            width,
            height,
            pinned: mode.pinned(),
        }
    }

    #[test]
    fn fresh_desktop_defaults_and_existing_preferences_remain_distinct() {
        let fresh = SavedWindows::default();
        assert_eq!(fresh.mode, Mode::Desk);
        assert!(!fresh.mode.pinned());
        let prior: SavedWindows = serde_json::from_str(r#"{"mode":"strip","modes":{"strip":{"x":1,"y":2,"width":1100,"height":220,"pinned":false}}}"#).unwrap();
        let state = serde_json::to_value(prior.current().unwrap()).unwrap();
        assert_eq!(state["mode"], "strip");
        assert_eq!(state["pinned"], false);
        assert_eq!(state["maximized"], false);
        assert_eq!(state["fullscreen"], false);
    }

    #[test]
    fn switching_then_persisting_or_switching_again_does_not_capture_previous_mode() {
        let now = Instant::now();
        let mut saved = SavedWindows::default();
        let float = geometry(Mode::Float);
        let strip = Geometry {
            y: 844,
            ..geometry(Mode::Strip)
        };
        saved.requested(Mode::Float, float, now);
        saved.requested(Mode::Strip, strip, now);
        // GTK still reports Float immediately after a successful Strip request.
        saved.remember(float, now);
        let restored: SavedWindows =
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(restored.modes[&Mode::Strip], strip);
        assert_eq!(restored.modes[&Mode::Float], float);
        assert_eq!(restored.current().unwrap().mode, Mode::Strip);
        saved.requested(Mode::Desk, geometry(Mode::Desk), now);
        assert_eq!(saved.modes[&Mode::Strip], strip);
    }

    #[test]
    fn acknowledged_transition_preserves_subsequent_manual_geometry_and_requested_pin() {
        let now = Instant::now();
        let mut saved = SavedWindows::default();
        let strip = geometry(Mode::Strip);
        saved.requested(Mode::Strip, strip, now);
        saved.acknowledge_size(strip.width, strip.height);
        saved.deferred_position(saved.generation, false);
        saved.acknowledge_position(strip.x, strip.y);
        let manual = Geometry {
            x: 55,
            y: 720,
            width: 1250,
            height: 260,
            pinned: false,
        };
        saved.remember(manual, now);
        assert_eq!(
            saved.modes[&Mode::Strip],
            Geometry {
                pinned: true,
                ..manual
            }
        );
    }

    #[test]
    fn compositor_normalization_cannot_leave_geometry_capture_permanently_pending() {
        let now = Instant::now();
        let mut saved = SavedWindows::default();
        saved.requested(Mode::Strip, geometry(Mode::Strip), now);
        saved.deferred_position(saved.generation, true);
        let actual = Geometry {
            x: 32,
            y: 548,
            width: 1100,
            height: 220,
            pinned: false,
        };
        saved.remember(actual, now + Duration::from_secs(2));
        assert_eq!(
            saved.modes[&Mode::Strip],
            Geometry {
                pinned: true,
                ..actual
            }
        );
    }

    #[test]
    fn placement_waits_for_resize_and_cancels_obsolete_mode_callbacks() {
        let now = Instant::now();
        let mut saved = SavedWindows::default();
        let strip = Geometry {
            y: 798,
            ..geometry(Mode::Strip)
        };
        let generation = saved.requested(Mode::Strip, strip, now);
        saved.acknowledge_size(430, 760); // Old Float configure event.
        assert!(saved.deferred_position(generation, false).is_none());
        saved.acknowledge_size(1100, 220);
        assert_eq!(saved.deferred_position(generation, false), Some((16, 798)));
        assert!(saved.deferred_position(generation, true).is_none());
        let next = saved.requested(Mode::Float, geometry(Mode::Float), now);
        assert!(saved.deferred_position(generation, true).is_none());
        // A normalized size still gets exactly one bounded fallback placement.
        assert_eq!(saved.deferred_position(next, true), Some((16, 24)));
        assert!(saved.deferred_position(next, true).is_none());
    }

    #[test]
    fn pin_toggles_and_persistence_use_requested_state_despite_stale_native_state() {
        let now = Instant::now();
        let mut saved = SavedWindows::default();
        let native = geometry(Mode::Float); // Native pin remains true during both requests.
        saved.requested(Mode::Float, native, now);
        assert!(!saved.toggle_pin().unwrap().pinned);
        saved.remember(native, now);
        assert!(!saved.current().unwrap().pinned);
        let restored: SavedWindows =
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(!restored.current().unwrap().pinned);
        assert!(saved.toggle_pin().unwrap().pinned);
    }

    #[test]
    fn navigation_requires_current_open_metadata_at_click_time() {
        let mut market = Market {
            ticker: "KXBTC15M-26NOV162300-00".into(),
            event_ticker: "KXBTC15M-26NOV162300".into(),
            title: String::new(),
            open_ms: 1000,
            close_ms: 2000,
            strike: None,
            strike_type: String::new(),
            status: "active".into(),
            remaining_ms: 500,
            elapsed_fraction: 0.5,
            price_ranges: vec![],
            selection_state: "current".into(),
            volume_received_ms: None,
            open_interest_received_ms: None,
            volume_source: None,
            open_interest_source: None,
            volume: None,
            open_interest: None,
            ..Market::default()
        };
        assert!(current_event_url(&market, 999).is_none());
        assert!(current_event_url(&market, 1000).is_some());
        assert!(current_event_url(&market, 1999).is_some());
        // Cached remaining_ms may still be positive at/after the actual boundary.
        assert!(current_event_url(&market, 2000).is_none());
        assert!(current_event_url(&market, 2150).is_none());
        for status in ["paused", "closed", "settled", "unopened"] {
            market.status = status.into();
            assert!(current_event_url(&market, 1500).is_none());
        }
        market.status = "open".into();
        assert!(current_event_url(&market, 1500).is_some());
        market.selection_state = "unavailable".into();
        assert!(current_event_url(&market, 1500).is_none());
    }

    #[test]
    fn market_navigation_rejects_arbitrary_or_mismatched_metadata() {
        assert_eq!(
            event_url("KXBTC15M-26NOV162300").as_deref(),
            Some("https://kalshi.com/markets/kx/m/kxbtc15m-26nov162300")
        );
        for invalid in [
            "KXETH15M-26NOV162300",
            "https://example.com",
            "KXBTC15M-../../x",
            "KXBTC15M-X?x=1",
            "KXBTC15M-",
            "KXBTC15M-é",
        ] {
            assert!(event_url(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn history_folder_keeps_the_tauri_builds_identifier() {
        assert_eq!(IDENTIFIER, "com.flintglade.signal-desk");
        assert!(history_dir()
            .unwrap()
            .ends_with("com.flintglade.signal-desk/history"));
        assert!(config_dir().unwrap().ends_with("com.flintglade.signal-desk"));
    }

    #[test]
    fn view_settings_are_carried_over_once_and_never_overwritten() {
        let root = std::env::temp_dir().join(format!("signal-desk-carry-{}", std::process::id()));
        let data = root.join("data");
        let web = root.join("webview/data");
        fs::create_dir_all(data.join("localstorage")).unwrap();
        fs::write(
            data.join("localstorage/tauri_localhost_0.localstorage"),
            b"old",
        )
        .unwrap();
        fs::write(
            data.join("localstorage/tauri_localhost_0.localstorage-wal"),
            b"old wal",
        )
        .unwrap();
        carry_over_view_settings(&data, &web);
        let new = web.join("localstorage/signal-desk_localhost_0.localstorage");
        assert_eq!(fs::read(&new).unwrap(), b"old");
        assert_eq!(
            fs::read(web.join("localstorage/signal-desk_localhost_0.localstorage-wal")).unwrap(),
            b"old wal"
        );
        fs::write(&new, b"newer").unwrap();
        carry_over_view_settings(&data, &web);
        assert_eq!(fs::read(&new).unwrap(), b"newer");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn unplugged_monitor_geometry_keeps_drag_bar_and_entire_window_visible() {
        let old = Geometry {
            x: 2500,
            y: -1400,
            width: 1180,
            height: 850,
            pinned: true,
        };
        let new = clamp(old, (-1280, 0, 1280, 720), (900, 620));
        assert_eq!((new.x, new.y, new.width, new.height), (-1180, 0, 1180, 720));
        let small = clamp(old, (0, 0, 640, 480), (900, 620));
        assert_eq!(
            (small.x, small.y, small.width, small.height),
            (0, 0, 640, 480)
        );
    }
}
