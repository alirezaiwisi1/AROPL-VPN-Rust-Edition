//! The Slint interface and the controller that binds it to the core: the
//! settings file, the connection state machine, and the server list.

use aropl_core::config::{self, Config};
use aropl_core::control;
use aropl_core::serverlist::{self, Choice, Country, Preference};
use aropl_core::state::{Connection, Event, State};
use std::cell::RefCell;
use std::collections::HashMap;
use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

slint::include_modules!();

/// What carries traffic. The transport (the HTTP/2 and HTTP/3 tunnels to
/// Mozilla, the WARP engine) implements this; the interface only needs to
/// know whether it opened.
pub trait Tunnel {
    /// Open the tunnel for `cfg`, reporting where it landed.
    fn start(&mut self, cfg: &Config) -> Result<String, String>;
    /// Close it.
    fn stop(&mut self);
    /// The measured speed of the live tunnel, for the home page.
    fn speed(&self) -> String {
        "—".to_string()
    }

    /// Down to the concrete tunnel, so the window can ask the Android
    /// service's report from it.
    fn as_any(&self) -> &dyn std::any::Any;
}

/// The tunnel used until the transport crate is linked in: it fails with a
/// reason the user can read instead of pretending to connect.
pub struct UnavailableTunnel;

impl Tunnel for UnavailableTunnel {
    fn start(&mut self, _cfg: &Config) -> Result<String, String> {
        Err("the tunnel transport is not part of this build yet".to_string())
    }

    fn stop(&mut self) {}

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// On Android the VPN interface belongs to a service, so the interface cannot
/// open the tunnel itself: it asks for it in a file the service reads, and
/// reads the service's answer back.
pub struct ServiceTunnel {
    dir: std::path::PathBuf,
}

impl ServiceTunnel {
    pub fn new(dir: std::path::PathBuf) -> Self {
        Self { dir }
    }

    /// Where the service says the tunnel is, or `Off` when it has not said.
    pub fn service_state(&self) -> control::State {
        control::state(&self.dir).unwrap_or(control::State::Off)
    }
}

impl Tunnel for ServiceTunnel {
    fn start(&mut self, _cfg: &Config) -> Result<String, String> {
        control::set_want(&self.dir, true)
            .map_err(|e| format!("asking the VPN service to start: {e}"))?;
        // Not connected yet: the service establishes the interface, and the
        // window shows `starting` until its report says otherwise.
        Ok(String::new())
    }

    fn stop(&mut self) {
        let _ = control::set_want(&self.dir, false);
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The measured delay of every country, in milliseconds, by country code.
pub type Latencies = HashMap<String, u32>;

struct Core {
    cfg: Config,
    connection: Connection,
    countries: Vec<Country>,
    /// Shared with the measuring thread, which is why it is not a plain map.
    latencies: Arc<Mutex<Latencies>>,
    chosen: Option<Choice>,
    tunnel: Box<dyn Tunnel>,
}

pub struct App {
    ui: AppWindow,
    dir: PathBuf,
    core: RefCell<Core>,
}

impl App {
    /// Load the settings from `dir` and build the window.
    pub fn new(dir: PathBuf, tunnel: Box<dyn Tunnel>) -> Result<Rc<Self>, String> {
        let path = dir.join(config::FILE_NAME);
        let loaded = config::load(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        for warning in &loaded.warnings {
            eprintln!("config: {warning}");
        }
        let countries = load_cached_serverlist(&dir).unwrap_or_default();
        let app = Rc::new(App {
            ui: AppWindow::new().map_err(|e| e.to_string())?,
            dir,
            core: RefCell::new(Core {
                cfg: loaded.config,
                connection: Connection::new(),
                countries,
                latencies: Arc::new(Mutex::new(Latencies::new())),
                chosen: None,
                tunnel,
            }),
        });
        app.bind();
        app.refresh();
        Ok(app)
    }

    /// Run the window; returns when it closes.
    pub fn run(&self) -> Result<(), slint::PlatformError> {
        self.ui.run()
    }

    pub fn config(&self) -> Config {
        self.core.borrow().cfg.clone()
    }

    pub fn state(&self) -> State {
        self.core.borrow().connection.state().clone()
    }

    /// Switch the VPN on or off, opening or closing the tunnel.
    pub fn toggle(&self) {
        let mut core = self.core.borrow_mut();
        let event = if core.connection.pending() || core.connection.is_on() {
            Event::Disconnect
        } else {
            Event::Connect
        };
        let state = core.connection.apply(event, Instant::now()).clone();
        match state {
            State::Connecting => {
                let cfg = core.cfg.clone();
                match core.tunnel.start(&cfg) {
                    // An empty endpoint is the Android service: it has the
                    // request and is bringing the interface up. The window
                    // stays on `connecting` until its report moves it, which
                    // the timer is watching for.
                    Ok(endpoint) if endpoint.is_empty() => {}
                    Ok(endpoint) => {
                        core.connection
                            .apply(Event::Connected { endpoint }, Instant::now());
                    }
                    Err(reason) => {
                        core.connection.apply(Event::Failed { reason }, Instant::now());
                    }
                }
            }
            _ => core.tunnel.stop(),
        }
        drop(core);
        self.refresh();
    }

    /// Follow the service's report: what the platform did with the request
    /// the interface left it. Called on a timer while the window is open.
    pub fn follow_service(&self) {
        let mut core = self.core.borrow_mut();
        let Some(tunnel) = core.tunnel.as_any().downcast_ref::<ServiceTunnel>() else {
            return;
        };
        let event = match tunnel.service_state() {
            control::State::Off => {
                if core.connection.is_on() || core.connection.pending() {
                    Some(Event::Disconnect)
                } else {
                    None
                }
            }
            control::State::Starting => None,
            control::State::On => {
                if core.connection.is_on() {
                    None
                } else {
                    Some(Event::Connected {
                        endpoint: String::new(),
                    })
                }
            }
            control::State::Failed(reason) => {
                if core.connection.last_error() == reason {
                    None
                } else {
                    Some(Event::Failed { reason })
                }
            }
        };
        match event {
            Some(e) => {
                core.connection.apply(e, Instant::now());
                drop(core);
                self.refresh();
            }
            None => {}
        }
    }

    fn save(&self) {
        let core = self.core.borrow();
        let path = self.dir.join(config::FILE_NAME);
        if let Err(e) = config::save(&path, &core.cfg) {
            eprintln!("saving settings: {e}");
        }
    }

    fn mutate(&self, change: impl FnOnce(&mut Config)) {
        change(&mut self.core.borrow_mut().cfg);
        self.save();
        self.refresh();
    }

    /// Write the state and the settings into the window's properties.
    pub fn refresh(&self) {
        let core = self.core.borrow();
        let ui = &self.ui;
        let state = core.connection.state().clone();
        ui.set_connected(core.connection.is_on());
        ui.set_pending(core.connection.pending());
        ui.set_state_text(state_text(&state).into());
        ui.set_detail(detail_text(&state, core.connection.last_error()).into());
        ui.set_server_name(
            core.chosen
                .as_ref()
                .map(|c| format!("{} ({})", c.country, c.city))
                .unwrap_or_else(|| {
                    if core.cfg.proxy.server.is_empty() {
                        "recommended".to_string()
                    } else {
                        core.cfg.proxy.server.clone()
                    }
                })
                .into(),
        );
        ui.set_speed(core.tunnel.speed().into());

        let cfg = &core.cfg;
        ui.set_transport(cfg.proxy.transport.clone().into());
        ui.set_ip_version(display_ip_version(&cfg.proxy.ip_version).into());
        ui.set_mtu(
            if cfg.tun.mtu == 0 {
                "automatic".to_string()
            } else {
                cfg.tun.mtu.to_string()
            }
            .into(),
        );
        ui.set_dns(display_dns(&cfg.dns.servers).into());
        ui.set_dns_fallback(cfg.dns.fallback_to_system);
        ui.set_routing_enabled(cfg.routing.enabled);
        ui.set_routing_region(cfg.routing.region.clone().into());
        ui.set_warp_enabled(cfg.network.warp_enabled);
        ui.set_warp_only(cfg.network.warp_only);
        ui.set_quic(cfg.tun.quic);
        ui.set_verbose_logs(cfg.logging.verbose);
        ui.set_hello_split(cfg.network.hello_split.clone().into());
        ui.set_app_rules(
            if cfg.tun.programs.is_empty() {
                "all apps".to_string()
            } else {
                format!("{} left out", cfg.tun.programs.len())
            }
            .into(),
        );
        ui.set_version(format!("AROPL VPN {} (Rust)", aropl_core::VERSION).into());

        let entries: Vec<ServerEntry> = core
            .countries
            .iter()
            .map(|c| ServerEntry {
                name: c.name.clone().into(),
                code: c.code.to_uppercase().into(),
                latency: core
                    .latencies
                    .lock()
                    .ok()
                    .and_then(|l| l.get(&c.code).map(|ms| format!("{ms} ms")))
                    .unwrap_or_else(|| "—".to_string())
                    .into(),
                selected: core
                    .chosen
                    .as_ref()
                    .map(|ch| ch.country == c.name)
                    .unwrap_or(false),
            })
            .collect();
        ui.set_server_status(
            if core.countries.is_empty() {
                "No server list yet: it is fetched with the first connection."
            } else {
                ""
            }
            .into(),
        );
        ui.set_servers(Rc::new(slint::VecModel::from(entries)).into());
    }

    fn bind(self: &Rc<Self>) {
        let ui = &self.ui;

        {
            let weak = Rc::downgrade(self);
            ui.on_toggle(move || {
                if let Some(app) = weak.upgrade() {
                    app.toggle();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_picked(move |index| {
                let Some(app) = weak.upgrade() else { return };
                let code = {
                    let core = app.core.borrow();
                    core.countries.get(index as usize).map(|c| c.code.clone())
                };
                if let Some(code) = code {
                    app.mutate(|cfg| cfg.proxy.country = code);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_measure(move || {
                if let Some(app) = weak.upgrade() {
                    app.measure_latencies();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_transport_tapped(move || {
                if let Some(app) = weak.upgrade() {
                    let next = next_transport(&app.core.borrow().cfg.proxy.transport);
                    app.mutate(|cfg| cfg.proxy.transport = next.to_string());
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_ip_version_tapped(move || {
                if let Some(app) = weak.upgrade() {
                    let next = next_ip_version(&app.core.borrow().cfg.proxy.ip_version);
                    app.mutate(|cfg| cfg.proxy.ip_version = next.to_string());
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_mtu_tapped(move || {
                if let Some(app) = weak.upgrade() {
                    let next = next_mtu(app.core.borrow().cfg.tun.mtu);
                    app.mutate(|cfg| cfg.tun.mtu = next);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_hello_split_tapped(move || {
                if let Some(app) = weak.upgrade() {
                    let next = next_hello_split(&app.core.borrow().cfg.network.hello_split);
                    app.mutate(|cfg| cfg.network.hello_split = next.to_string());
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_routing_region_tapped(move || {
                if let Some(app) = weak.upgrade() {
                    let (from, to) = {
                        let core = app.core.borrow();
                        (
                            core.cfg.routing.region.clone(),
                            next_region(&core.cfg.routing.region).to_string(),
                        )
                    };
                    app.mutate(|cfg| {
                        cfg.routing.region = to.clone();
                        cfg.routing.direct =
                            aropl_core::routing::swap_region_rules(&from, &to, &cfg.routing.direct);
                    });
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_dns_fallback_toggled(move |on| {
                if let Some(app) = weak.upgrade() {
                    app.mutate(|cfg| cfg.dns.fallback_to_system = on);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_routing_toggled(move |on| {
                if let Some(app) = weak.upgrade() {
                    app.mutate(|cfg| cfg.routing.enabled = on);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_warp_toggled(move |on| {
                if let Some(app) = weak.upgrade() {
                    app.mutate(|cfg| cfg.network.warp_enabled = on);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_warp_only_toggled(move |on| {
                if let Some(app) = weak.upgrade() {
                    app.mutate(|cfg| cfg.network.warp_only = on);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_quic_toggled(move |on| {
                if let Some(app) = weak.upgrade() {
                    app.mutate(|cfg| cfg.tun.quic = on);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            ui.on_verbose_toggled(move |on| {
                if let Some(app) = weak.upgrade() {
                    app.mutate(|cfg| cfg.logging.verbose = on);
                }
            });
        }
    }

    /// Measure every country's delay in the background, then show it.
    fn measure_latencies(self: &Rc<Self>) {
        let countries = self.core.borrow().countries.clone();
        if countries.is_empty() {
            return;
        }
        self.ui.set_measuring(true);
        self.ui.set_server_status("Testing…".into());
        let latencies = Arc::clone(&self.core.borrow().latencies);
        let ui_handle = self.ui.as_weak();
        std::thread::spawn(move || {
            let results = measure(&countries);
            if let Ok(mut shared) = latencies.lock() {
                *shared = results.clone();
            }
            let entries: Vec<ServerEntry> = countries
                .iter()
                .map(|c| ServerEntry {
                    name: c.name.clone().into(),
                    code: c.code.to_uppercase().into(),
                    latency: results
                        .get(&c.code)
                        .map(|ms| format!("{ms} ms"))
                        .unwrap_or_else(|| "—".to_string())
                        .into(),
                    selected: false,
                })
                .collect();
            // Hop back to the UI thread before touching any property.
            ui_handle
                .upgrade_in_event_loop(move |ui| {
                    ui.set_servers(Rc::new(slint::VecModel::from(entries)).into());
                    ui.set_measuring(false);
                    ui.set_server_status(slint::SharedString::new());
                })
                .ok();
        });
    }
}

/// Measure each country's delay: the TCP handshake to its first endpoints.
pub fn measure(countries: &[Country]) -> Latencies {
    let mut out = Latencies::new();
    for country in countries {
        let mut best: Option<u32> = None;
        for endpoint in serverlist::endpoints(country).iter().take(3) {
            let Some((host, port)) = aropl_core::config::split_host_port(endpoint) else {
                continue;
            };
            let Ok(mut addrs) = (host.as_str(), port).to_socket_addrs() else {
                continue;
            };
            let Some(addr) = addrs.next() else { continue };
            let started = Instant::now();
            if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(1500)).is_err() {
                continue;
            }
            let ms = started.elapsed().as_millis() as u32;
            best = Some(best.map_or(ms, |b: u32| b.min(ms)));
        }
        if let Some(ms) = best {
            out.insert(country.code.clone(), ms);
        }
    }
    out
}

fn load_cached_serverlist(dir: &Path) -> Result<Vec<Country>, String> {
    let path = dir.join("serverlist.json");
    let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let env = serverlist::Environment {
        firefox_version: String::new(),
        country: String::new(),
    };
    let (kept, _dropped) = serverlist::filter(serverlist::parse(&data)?, &env);
    Ok(kept)
}

fn state_text(state: &State) -> &'static str {
    match state {
        State::Off => "Off",
        State::Connecting => "Connecting…",
        State::On { .. } => "Connected",
        State::Reconnecting { .. } => "Reconnecting…",
        State::Sleeping => "Idle",
        State::Failed { .. } => "Not connected",
    }
}

fn detail_text(state: &State, last_error: &str) -> String {
    let text = match state {
        State::Off => "Tap the circle to connect".to_string(),
        State::Connecting => "Opening the tunnel…".to_string(),
        State::On { endpoint } => format!("Through {endpoint}"),
        State::Reconnecting { attempt } => format!("Attempt {attempt}…"),
        State::Sleeping => "Wakes on the next connection".to_string(),
        State::Failed { reason } => reason.clone(),
    };
    if text.is_empty() {
        last_error.to_string()
    } else {
        text
    }
}

fn display_ip_version(value: &str) -> &'static str {
    match value {
        "dual" => "dual stack",
        "ipv6_first" => "IPv6 first",
        "ipv4" => "IPv4 only",
        "ipv6" => "IPv6 only",
        _ => "automatic",
    }
}

fn display_dns(servers: &[String]) -> String {
    match servers.len() {
        0 => "system".to_string(),
        1 => servers[0].clone(),
        n => format!("{n} servers"),
    }
}

fn next_transport(current: &str) -> &'static str {
    match current {
        "h2" => "h3",
        "h3" => "h1",
        _ => "h2",
    }
}

fn next_ip_version(current: &str) -> &'static str {
    match current {
        "auto" | "" => "dual",
        "dual" => "ipv6_first",
        "ipv6_first" => "ipv4",
        "ipv4" => "ipv6",
        _ => "auto",
    }
}

fn next_mtu(current: u32) -> u32 {
    const CHOICES: [u32; 5] = [0, 1280, 1400, 1500, 9000];
    let index = CHOICES.iter().position(|c| *c == current).unwrap_or(0);
    CHOICES[(index + 1) % CHOICES.len()]
}

fn next_region(current: &str) -> &'static str {
    let regions = aropl_core::routing::REGIONS;
    let index = regions.iter().position(|r| *r == current).unwrap_or(0);
    regions[(index + 1) % regions.len()]
}

fn next_hello_split(current: &str) -> &'static str {
    match current {
        "auto" | "" => "off",
        "off" => "sni",
        "sni" => "first-byte",
        "first-byte" => "record",
        _ => "auto",
    }
}

/// The entry point Android calls: the activity's native side (see the
/// manifest's `android.app.lib_name`). Without the `android-backend`
/// feature there is no platform to install, so the build that ships the APK
/// turns it on.
#[cfg(all(target_os = "android", feature = "android-backend"))]
#[no_mangle]
pub fn android_main(app: slint::android::AndroidApp) {
    // The working directory is `/` here, so the relative default is not
    // writable; use the app's files dir, the one MainActivity watches.
    let dir = app
        .internal_data_path()
        .unwrap_or_else(aropl_core::config::default_data_dir);
    if let Err(e) = slint::android::init(app) {
        eprintln!("AROPL VPN: the Android platform did not start: {e}");
        return;
    }
    match App::new(dir.clone(), Box::new(ServiceTunnel::new(dir))) {
        Ok(app) => {
            // The service establishes the interface on its own thread, so the
            // window has to ask it where it got to; a third of a second keeps
            // the switch responsive without waking the phone needlessly.
            let timer = slint::Timer::default();
            {
                let weak = Rc::downgrade(&app);
                timer.start(
                    slint::TimerMode::Repeated,
                    Duration::from_millis(330),
                    move || {
                        if let Some(app) = weak.upgrade() {
                            app.follow_service();
                        }
                    },
                );
            }
            if let Err(e) = slint::run_event_loop() {
                eprintln!("AROPL VPN: the interface stopped: {e}");
            }
            timer.stop();
        }
        Err(e) => eprintln!("AROPL VPN: {e}"),
    }
}

/// The preference the settings name, for the server list.
pub fn preference(cfg: &Config) -> Preference {
    if !cfg.proxy.server.trim().is_empty() {
        return Preference::Country(cfg.proxy.server.clone());
    }
    Preference::parse(&cfg.proxy.country)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_cycle() {
        assert_eq!(next_transport("h2"), "h3");
        assert_eq!(next_transport("h1"), "h2");
        assert_eq!(next_ip_version("auto"), "dual");
        assert_eq!(next_mtu(9000), 0);
        assert_eq!(next_mtu(0), 1280);
        assert_eq!(next_hello_split("record"), "auto");
        assert_eq!(next_region("ir"), "cn");
    }

    #[test]
    fn state_texts_are_readable() {
        assert_eq!(state_text(&State::Off), "Off");
        assert_eq!(
            state_text(&State::Failed {
                reason: "x".into()
            }),
            "Not connected"
        );
        assert!(detail_text(&State::Off, "").contains("Tap"));
    }

    #[test]
    fn unavailable_tunnel_reports_why() {
        let mut tunnel = UnavailableTunnel;
        let err = tunnel.start(&Config::default()).unwrap_err();
        assert!(err.contains("transport"));
        assert_eq!(tunnel.speed(), "—");
    }

    #[test]
    fn preference_follows_the_settings() {
        let mut cfg = Config::default();
        assert_eq!(preference(&cfg), Preference::Recommended);
        cfg.proxy.country = "fastest".into();
        assert_eq!(preference(&cfg), Preference::Fastest);
        cfg.proxy.country = "de".into();
        assert_eq!(preference(&cfg), Preference::Country("de".into()));
        cfg.proxy.server = "ber1.example:443".into();
        assert_eq!(
            preference(&cfg),
            Preference::Country("ber1.example:443".into())
        );
    }
}
