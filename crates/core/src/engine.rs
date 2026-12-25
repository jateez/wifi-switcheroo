//! Decides when to switch networks.
//!
//! The engine never sleeps or starts threads. The caller reports what happened,
//! waits until `next_wake`, then calls `run`. When `next_wake` is `None` there
//! is nothing to do, so the program can stay fully idle.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::Config;

/// How long an app must stay in front before it counts as being used.
pub const SETTLE: Duration = Duration::from_secs(2);
/// How long a scan for networks may take.
pub const SCAN: Duration = Duration::from_secs(5);
/// How long connecting may take.
pub const CONNECT: Duration = Duration::from_secs(15);
const FIRST_RETRY: Duration = Duration::from_secs(30);
const FIRST_TIMEOUT_BACKOFF: Duration = Duration::from_secs(60);
const LONGEST_RETRY: Duration = Duration::from_secs(600);

/// The Wi-Fi operations the engine needs.
pub trait Network {
    type Error;
    /// Name of the connected network.
    fn current(&self) -> Result<Option<String>, Self::Error>;
    /// Saved networks currently in range as of the latest scan.
    fn in_range(&self) -> Result<Vec<String>, Self::Error>;
    /// Starts looking for networks, without waiting for the result.
    fn scan(&self) -> Result<(), Self::Error>;
    /// Starts connecting, without waiting for the result.
    fn connect(&self, network: &str) -> Result<(), Self::Error>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event<E> {
    /// Reported once per problem, not on every retry.
    Failed { network: String, reason: Reason<E> },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reason<E> {
    OutOfRange,
    TimedOut,
    Error(E),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    /// Check the current network when the time comes.
    Checking,
    Scanning {
        until: Instant,
    },
    Connecting {
        target: String,
        until: Instant,
    },
}

/// A target list that could not be reached. Kept when the user moves to another app
/// and back, so that does not cause new notifications or skip the delay.
struct Failure {
    targets: Vec<String>,
    attempts: u32,
    retry_at: Instant,
}

pub struct Engine {
    config: Config,
    paused: bool,
    app: Option<String>,
    url: Option<String>,
    /// Prioritized networks the app in front wants (`targets[0]` is highest priority).
    targets: Option<Vec<String>>,
    phase: Phase,
    wake: Option<Instant>,
    /// Whether any target in the current priority list has been reached since the app focused.
    reached: bool,
    /// Per-network timeout backoff `(attempts, retry_after)` so a broken higher-priority SSID
    /// does not thrash the connection every periodic check while comfortably on a fallback.
    timed_out: HashMap<String, (u32, Instant)>,
    failure: Option<Failure>,
}

impl Engine {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            paused: false,
            app: None,
            url: None,
            targets: None,
            phase: Phase::Checking,
            wake: None,
            reached: false,
            timed_out: HashMap::new(),
            failure: None,
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// When `run` should be called next.
    pub fn next_wake(&self) -> Option<Instant> {
        if self.paused { None } else { self.wake }
    }

    pub fn set_config(&mut self, config: Config, now: Instant) {
        self.config = config;
        self.failure = None;
        self.start_over(now);
    }

    pub fn set_paused(&mut self, paused: bool, now: Instant) {
        self.paused = paused;
        if !paused {
            self.start_over(now);
        }
    }

    /// Another app came to the front, or the active browser tab navigated to a new URL.
    pub fn app_changed(&mut self, app: Option<String>, url: Option<String>, now: Instant) {
        self.app = app;
        self.url = url;
        // Two apps (or two tabs) can share the same priority list, so this may change nothing.
        if self.wanted() != self.targets {
            self.start_over(now);
        }
    }

    /// The device connected, disconnected, or finished scanning.
    pub fn network_changed(&mut self, now: Instant) {
        let Some(targets) = &self.targets else { return };
        let waiting_to_retry = self.failure.as_ref().is_some_and(|f| f.targets == *targets);
        match self.phase {
            // See if what we are waiting for has happened.
            Phase::Scanning { .. } | Phase::Connecting { .. } => self.wake = Some(now),
            Phase::Checking if self.reached && self.config.periodic_check && !waiting_to_retry => {
                self.wake = Some(now);
            }
            _ => {}
        }
    }

    /// The prioritized networks the app (and optional active browser URL) in front wants.
    fn wanted(&self) -> Option<Vec<String>> {
        self.config.networks_for(self.app.as_deref()?, self.url.as_deref())
    }

    fn start_over(&mut self, now: Instant) {
        self.targets = self.wanted();
        self.phase = Phase::Checking;
        self.reached = false;
        self.timed_out.clear();
        self.wake = self.targets.as_ref().map(|targets| {
            let settled = now + SETTLE;
            match &self.failure {
                Some(f) if f.targets == *targets => settled.max(f.retry_at),
                _ => settled,
            }
        });
    }

    /// Does whatever is due. Harmless to call too early.
    pub fn run<N: Network>(&mut self, network: &N, now: Instant) -> Option<Event<N::Error>> {
        if self.next_wake().is_none_or(|wake| now < wake) {
            return None;
        }
        let targets = self.targets.clone()?;
        match self.step(network, &targets, now) {
            Ok(()) => None,
            Err((failed_label, reason)) => self.fail(targets, failed_label, reason, now),
        }
    }

    fn step<N: Network>(
        &mut self,
        network: &N,
        targets: &[String],
        now: Instant,
    ) -> Result<(), (String, Reason<N::Error>)> {
        let label = || targets.join(", ");
        let current = network.current().map_err(|e| (label(), Reason::Error(e)))?;

        // Highest priority target already connected: nothing more to do until next check.
        if current.as_deref() == targets.first().map(String::as_str) {
            self.timed_out.remove(targets[0].as_str());
            self.mark_reached(now);
            return Ok(());
        }

        // If we are currently connecting to a specific candidate, see if it finished or timed out.
        if let Phase::Connecting { target, until } = self.phase.clone() {
            if current.as_deref() == Some(target.as_str()) {
                self.timed_out.remove(target.as_str());
                self.mark_reached(now);
                return Ok(());
            }
            if now < until {
                self.wake = Some(until);
                return Ok(());
            }
            self.record_timeout(target.clone(), now);
            self.phase = Phase::Checking;
            // Try the next in-range fallback in the priority list before failing.
            let available = network.in_range().map_err(|e| (label(), Reason::Error(e)))?;
            if let Some(next) = self.best_candidate(targets, current.as_deref(), &available, now) {
                if current.as_deref() == Some(next) {
                    self.timed_out.remove(next);
                    self.mark_reached(now);
                    return Ok(());
                }
                network.connect(next).map_err(|e| (next.to_owned(), Reason::Error(e)))?;
                let until = now + CONNECT;
                self.phase = Phase::Connecting { target: next.to_owned(), until };
                self.wake = Some(until);
                return Ok(());
            }
            self.timed_out.clear();
            return Err((target, Reason::TimedOut));
        }

        let available = network.in_range().map_err(|e| (label(), Reason::Error(e)))?;
        let primary = &targets[0];
        let primary_available =
            available.iter().any(|name| name == primary) && !self.is_backed_off(primary, now);

        // Priority #1 is ready right now: connect immediately.
        if primary_available {
            network.connect(primary).map_err(|e| (primary.clone(), Reason::Error(e)))?;
            let until = now + CONNECT;
            self.phase = Phase::Connecting { target: primary.clone(), until };
            self.wake = Some(until);
            return Ok(());
        }

        // If already on a lower-priority target and priority #1 is not in range (or is backed off),
        // stay put without triggering unnecessary scans or drops.
        if let Some(best) = self.best_candidate(targets, current.as_deref(), &available, now)
            && current.as_deref() == Some(best)
        {
            self.mark_reached(now);
            return Ok(());
        }

        match self.phase {
            Phase::Checking => {
                // Scan once before falling back or giving up, so Windows refreshes nearby SSIDs.
                network.scan().map_err(|e| (label(), Reason::Error(e)))?;
                let until = now + SCAN;
                self.phase = Phase::Scanning { until };
                self.wake = Some(until);
            }
            Phase::Scanning { until } if now < until => {
                // Still scanning, wait for scan-complete event or deadline.
                self.wake = Some(until);
            }
            Phase::Scanning { .. } => {
                // Scan finished (or timed out): connect to the highest-priority target in range,
                // or stay on the default connected Wi-Fi if none exist in range.
                if let Some(best) =
                    self.best_candidate(targets, current.as_deref(), &available, now)
                {
                    if current.as_deref() == Some(best) {
                        self.timed_out.remove(best);
                        self.mark_reached(now);
                        return Ok(());
                    }
                    network.connect(best).map_err(|e| (best.to_owned(), Reason::Error(e)))?;
                    let until = now + CONNECT;
                    self.phase = Phase::Connecting { target: best.to_owned(), until };
                    self.wake = Some(until);
                } else {
                    self.timed_out.clear();
                    return Err((label(), Reason::OutOfRange));
                }
            }
            Phase::Connecting { .. } => unreachable!(),
        }
        Ok(())
    }

    fn is_backed_off(&self, network: &str, now: Instant) -> bool {
        self.timed_out.get(network).is_some_and(|&(_, until)| now < until)
    }

    fn record_timeout(&mut self, network: String, now: Instant) {
        let attempts = self.timed_out.get(&network).map_or(1, |&(n, _)| n + 1);
        let delay =
            FIRST_TIMEOUT_BACKOFF.saturating_mul(1 << (attempts - 1).min(10)).min(LONGEST_RETRY);
        self.timed_out.insert(network, (attempts, now + delay));
    }

    fn best_candidate<'a>(
        &self,
        targets: &'a [String],
        current: Option<&str>,
        available: &[String],
        now: Instant,
    ) -> Option<&'a str> {
        targets
            .iter()
            .find(|target| {
                !self.is_backed_off(target, now)
                    && (current == Some(target.as_str())
                        || available.iter().any(|name| name == *target))
            })
            .map(String::as_str)
    }

    fn mark_reached(&mut self, now: Instant) {
        self.phase = Phase::Checking;
        self.reached = true;
        self.failure = None;
        self.wake = self.config.periodic_check.then(|| now + self.config.check_interval());
    }

    fn fail<E>(
        &mut self,
        targets: Vec<String>,
        network: String,
        reason: Reason<E>,
        now: Instant,
    ) -> Option<Event<E>> {
        let attempts = match &self.failure {
            Some(f) if f.targets == targets => f.attempts + 1,
            _ => 1,
        };
        let delay = FIRST_RETRY.saturating_mul(1 << (attempts - 1).min(10)).min(LONGEST_RETRY);
        let retry_at = now + delay;
        self.phase = Phase::Checking;
        self.wake = Some(retry_at);
        self.failure = Some(Failure { targets, attempts, retry_at });
        (attempts == 1).then_some(Event::Failed { network, reason })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::Rule;

    /// A pretend device. `connect` only takes effect if `joins` allows it.
    struct Fake {
        current: RefCell<Option<String>>,
        available: RefCell<Vec<String>>,
        fail_connect_to: RefCell<Vec<String>>,
        joins: Cell<bool>,
        broken: Cell<bool>,
        connects: Cell<u32>,
        scans: Cell<u32>,
    }

    impl Fake {
        fn on(network: &str) -> Self {
            Self {
                current: RefCell::new(Some(network.into())),
                available: RefCell::new(vec!["Office".into(), "Home".into()]),
                fail_connect_to: RefCell::new(Vec::new()),
                joins: Cell::new(true),
                broken: Cell::new(false),
                connects: Cell::new(0),
                scans: Cell::new(0),
            }
        }

        fn set_available(&self, names: &[&str]) {
            *self.available.borrow_mut() = names.iter().map(|s| (*s).to_owned()).collect();
        }

        fn move_to(&self, network: &str) {
            *self.current.borrow_mut() = Some(network.into());
        }
    }

    impl Network for Fake {
        type Error = &'static str;
        fn current(&self) -> Result<Option<String>, Self::Error> {
            if self.broken.get() { Err("blocked") } else { Ok(self.current.borrow().clone()) }
        }
        fn in_range(&self) -> Result<Vec<String>, Self::Error> {
            Ok(self.available.borrow().clone())
        }
        fn scan(&self) -> Result<(), Self::Error> {
            self.scans.set(self.scans.get() + 1);
            Ok(())
        }
        fn connect(&self, network: &str) -> Result<(), Self::Error> {
            self.connects.set(self.connects.get() + 1);
            let blocked = self.fail_connect_to.borrow().iter().any(|n| n == network);
            if self.joins.get() && !blocked {
                self.move_to(network);
            }
            Ok(())
        }
    }

    fn engine(periodic_check: bool) -> Engine {
        let rule = |app: &str, network: &str| Rule {
            app: app.into(),
            network: network.into(),
            fallbacks: Vec::new(),
            url: None,
        };
        Engine::new(Config {
            periodic_check,
            check_every_seconds: 30,
            rules: vec![rule("mail", "Office"), rule("chat", "Office"), rule("game", "Home")],
            ..Config::default()
        })
    }

    fn app(name: &str) -> Option<String> {
        Some(name.into())
    }

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// Runs everything due up to `end`, the way the real program does.
    fn run_until<N: Network<Error = &'static str>>(
        engine: &mut Engine,
        fake: &N,
        end: Instant,
    ) -> Vec<Event<&'static str>> {
        let mut events = Vec::new();
        for _ in 0..1000 {
            match engine.next_wake() {
                Some(wake) if wake <= end => events.extend(engine.run(fake, wake)),
                _ => return events,
            }
        }
        panic!("the engine keeps waking up without waiting");
    }

    #[test]
    fn switches_only_after_the_app_settles() {
        let (mut engine, fake, t) = (engine(true), Fake::on("Home"), Instant::now());
        engine.app_changed(app("mail"), None, t);
        run_until(&mut engine, &fake, t + secs(1));
        assert_eq!(fake.connects.get(), 0);
        run_until(&mut engine, &fake, t + secs(2));
        assert_eq!(fake.connects.get(), 1);
        assert_eq!(fake.current.borrow().as_deref(), Some("Office"));
    }

    #[test]
    fn prioritizes_wifi_a_then_falls_back_to_b_or_keeps_default() {
        let mut engine = Engine::new(Config {
            rules: vec![Rule {
                app: "dev.exe".into(),
                network: "WifiA".into(),
                fallbacks: vec!["WifiB".into()],
                url: None,
            }],
            ..Config::default()
        });
        let (fake, t) = (Fake::on("DefaultWifi"), Instant::now());

        // 1. Neither WifiA nor WifiB is in range -> stay on DefaultWifi.
        fake.set_available(&["DefaultWifi"]);
        engine.app_changed(app("dev.exe"), None, t);
        let events = run_until(&mut engine, &fake, t + secs(10));
        assert_eq!(
            events,
            [Event::Failed { network: "WifiA, WifiB".into(), reason: Reason::OutOfRange }]
        );
        assert_eq!(fake.connects.get(), 0);
        assert_eq!(fake.current.borrow().as_deref(), Some("DefaultWifi"));

        // 2. WifiB comes into range (WifiA still missing) -> connects to WifiB.
        fake.set_available(&["DefaultWifi", "WifiB"]);
        let events = run_until(&mut engine, &fake, t + secs(50));
        assert!(events.is_empty());
        assert_eq!(fake.current.borrow().as_deref(), Some("WifiB"));

        // 3. WifiA later comes into range -> upgrades from WifiB to WifiA on next periodic check.
        fake.set_available(&["DefaultWifi", "WifiB", "WifiA"]);
        let events = run_until(&mut engine, &fake, t + secs(100));
        assert!(events.is_empty());
        assert_eq!(fake.current.borrow().as_deref(), Some("WifiA"));
    }

    #[test]
    fn falls_through_to_wifi_b_if_wifi_a_times_out() {
        let mut engine = Engine::new(Config {
            rules: vec![Rule {
                app: "dev.exe".into(),
                network: "WifiA".into(),
                fallbacks: vec!["WifiB".into()],
                url: None,
            }],
            ..Config::default()
        });
        let (fake, t) = (Fake::on("DefaultWifi"), Instant::now());
        fake.set_available(&["DefaultWifi", "WifiA", "WifiB"]);
        fake.fail_connect_to.borrow_mut().push("WifiA".into());

        engine.app_changed(app("dev.exe"), None, t);
        // Settles at +2s -> tries WifiA, times out at +17s -> falls back to WifiB!
        let events = run_until(&mut engine, &fake, t + secs(20));
        assert!(events.is_empty());
        assert_eq!(fake.current.borrow().as_deref(), Some("WifiB"));
        assert_eq!(fake.connects.get(), 2);
    }

    #[test]
    fn browser_tab_url_change_switches_between_specific_and_fallback_network() {
        let mut engine = Engine::new(Config {
            rules: vec![
                Rule {
                    app: "chrome.exe".into(),
                    network: "Office".into(),
                    fallbacks: Vec::new(),
                    url: Some("staging-app".into()),
                },
                Rule {
                    app: "chrome.exe".into(),
                    network: "Home".into(),
                    fallbacks: Vec::new(),
                    url: None,
                },
            ],
            ..Config::default()
        });
        let (fake, t) = (Fake::on("Home"), Instant::now());
        engine.app_changed(app("chrome.exe"), Some("https://staging-app.example.com".into()), t);
        run_until(&mut engine, &fake, t + secs(2));
        assert_eq!(fake.current.borrow().as_deref(), Some("Office"));

        engine.app_changed(app("chrome.exe"), Some("https://docs.rs".into()), t + secs(5));
        run_until(&mut engine, &fake, t + secs(7));
        assert_eq!(fake.current.borrow().as_deref(), Some("Home"));
    }

    #[test]
    fn passing_through_an_app_does_nothing() {
        let (mut engine, fake, t) = (engine(true), Fake::on("Home"), Instant::now());
        engine.app_changed(app("mail"), None, t);
        engine.app_changed(app("browser"), None, t + secs(1));
        assert_eq!(engine.next_wake(), None);
        run_until(&mut engine, &fake, t + secs(60));
        assert_eq!(fake.connects.get(), 0);
    }

    #[test]
    fn apps_sharing_a_network_do_not_restart_the_wait() {
        let (mut engine, t) = (engine(true), Instant::now());
        engine.app_changed(app("mail"), None, t);
        engine.app_changed(app("chat"), None, t + secs(1));
        assert_eq!(engine.next_wake(), Some(t + secs(2)));
    }

    #[test]
    fn already_on_the_right_network() {
        let (mut engine, fake, t) = (engine(true), Fake::on("Office"), Instant::now());
        engine.app_changed(app("mail"), None, t);
        run_until(&mut engine, &fake, t + secs(300));
        assert_eq!(fake.connects.get(), 0);
    }

    #[test]
    fn periodic_check_corrects_the_network() {
        let (mut engine, fake, t) = (engine(true), Fake::on("Office"), Instant::now());
        engine.app_changed(app("mail"), None, t);
        run_until(&mut engine, &fake, t + secs(3));
        fake.move_to("Home");
        run_until(&mut engine, &fake, t + secs(31));
        assert_eq!(fake.connects.get(), 0);
        run_until(&mut engine, &fake, t + secs(32));
        assert_eq!(fake.connects.get(), 1);
    }

    #[test]
    fn network_events_are_handled_right_away() {
        let (mut engine, fake, t) = (engine(true), Fake::on("Office"), Instant::now());
        engine.app_changed(app("mail"), None, t);
        run_until(&mut engine, &fake, t + secs(3));
        fake.move_to("Home");
        engine.network_changed(t + secs(5));
        run_until(&mut engine, &fake, t + secs(5));
        assert_eq!(fake.connects.get(), 1);
    }

    #[test]
    fn with_periodic_check_off_it_switches_once_then_stays_idle() {
        let (mut engine, fake, t) = (engine(false), Fake::on("Home"), Instant::now());
        engine.app_changed(app("mail"), None, t);
        run_until(&mut engine, &fake, t + secs(2));
        engine.network_changed(t + secs(3));
        run_until(&mut engine, &fake, t + secs(3));
        assert_eq!(engine.next_wake(), None);
        fake.move_to("Home");
        engine.network_changed(t + secs(10));
        assert_eq!(engine.next_wake(), None);
        assert_eq!(fake.connects.get(), 1);
    }

    #[test]
    fn never_leaves_the_current_network_for_one_out_of_range() {
        let (mut engine, fake, t) = (engine(true), Fake::on("Home"), Instant::now());
        fake.set_available(&["Home"]);
        engine.app_changed(app("mail"), None, t);
        let events = run_until(&mut engine, &fake, t + secs(3600));
        assert_eq!(
            events,
            [Event::Failed { network: "Office".into(), reason: Reason::OutOfRange }]
        );
        assert_eq!(fake.connects.get(), 0);
        // 30 s, 1, 2, 4 and 8 min, then every 10 min: far fewer than every 30 s.
        assert!((6..=12).contains(&fake.scans.get()), "{} scans", fake.scans.get());
    }

    #[test]
    fn connects_as_soon_as_a_scan_finds_the_network() {
        let (mut engine, fake, t) = (engine(true), Fake::on("Home"), Instant::now());
        fake.set_available(&["Home"]);
        engine.app_changed(app("mail"), None, t);
        run_until(&mut engine, &fake, t + secs(2));
        fake.set_available(&["Home", "Office"]);
        engine.network_changed(t + secs(4));
        assert!(run_until(&mut engine, &fake, t + secs(4)).is_empty());
        assert_eq!(fake.connects.get(), 1);
    }

    #[test]
    fn a_connection_that_never_comes_up_times_out() {
        let (mut engine, fake, t) = (engine(true), Fake::on("Home"), Instant::now());
        fake.joins.set(false);
        engine.app_changed(app("mail"), None, t);
        run_until(&mut engine, &fake, t + secs(2));
        // The disconnect that comes first must not trigger a second attempt.
        engine.network_changed(t + secs(3));
        assert!(run_until(&mut engine, &fake, t + secs(16)).is_empty());
        assert_eq!(fake.connects.get(), 1);
        let events = run_until(&mut engine, &fake, t + secs(17));
        assert_eq!(events, [Event::Failed { network: "Office".into(), reason: Reason::TimedOut }]);
    }

    #[test]
    fn leaving_and_returning_keeps_the_retry_delay() {
        let (mut engine, fake, t) = (engine(true), Fake::on("Home"), Instant::now());
        fake.set_available(&["Home"]);
        engine.app_changed(app("mail"), None, t);
        assert_eq!(run_until(&mut engine, &fake, t + secs(7)).len(), 1);
        engine.app_changed(app("browser"), None, t + secs(8));
        engine.app_changed(app("mail"), None, t + secs(9));
        assert_eq!(engine.next_wake(), Some(t + secs(37)));
        assert!(run_until(&mut engine, &fake, t + secs(60)).is_empty());
    }

    #[test]
    fn a_new_problem_after_recovery_is_reported_again() {
        let (mut engine, fake, t) = (engine(true), Fake::on("Home"), Instant::now());
        fake.broken.set(true);
        engine.app_changed(app("mail"), None, t);
        assert_eq!(run_until(&mut engine, &fake, t + secs(2)).len(), 1);
        fake.broken.set(false);
        assert!(run_until(&mut engine, &fake, t + secs(100)).is_empty());
        assert_eq!(fake.current.borrow().as_deref(), Some("Office"));
        fake.broken.set(true);
        assert_eq!(run_until(&mut engine, &fake, t + secs(140)).len(), 1);
    }

    #[test]
    fn pausing_stops_everything_until_resumed() {
        let (mut engine, fake, t) = (engine(true), Fake::on("Home"), Instant::now());
        engine.app_changed(app("mail"), None, t);
        engine.set_paused(true, t);
        engine.network_changed(t + secs(5));
        assert_eq!(engine.next_wake(), None);
        assert_eq!(engine.run(&fake, t + secs(60)), None);
        assert_eq!(fake.connects.get(), 0);
        engine.set_paused(false, t + secs(60));
        run_until(&mut engine, &fake, t + secs(62));
        assert_eq!(fake.connects.get(), 1);
    }

    #[test]
    fn resuming_with_no_paired_app_stays_idle() {
        let (mut engine, t) = (engine(true), Instant::now());
        engine.app_changed(app("mail"), None, t);
        engine.set_paused(true, t);
        engine.app_changed(app("browser"), None, t);
        engine.set_paused(false, t);
        assert_eq!(engine.next_wake(), None);
    }

    #[test]
    fn removing_the_rule_stops_the_checks() {
        let (mut engine, t) = (engine(true), Instant::now());
        engine.app_changed(app("mail"), None, t);
        engine.set_config(Config::default(), t);
        assert_eq!(engine.next_wake(), None);
    }

    #[test]
    fn timed_out_primary_backs_off_while_staying_on_fallback() {
        struct SelectiveFake {
            current: RefCell<Option<String>>,
            available: RefCell<Vec<String>>,
            connects: RefCell<Vec<String>>,
            reject: &'static str,
        }
        impl Network for SelectiveFake {
            type Error = &'static str;
            fn current(&self) -> Result<Option<String>, Self::Error> {
                Ok(self.current.borrow().clone())
            }
            fn in_range(&self) -> Result<Vec<String>, Self::Error> {
                Ok(self.available.borrow().clone())
            }
            fn scan(&self) -> Result<(), Self::Error> {
                Ok(())
            }
            fn connect(&self, network: &str) -> Result<(), Self::Error> {
                self.connects.borrow_mut().push(network.to_owned());
                if network != self.reject {
                    *self.current.borrow_mut() = Some(network.to_owned());
                }
                Ok(())
            }
        }

        let config = Config {
            periodic_check: true,
            check_every_seconds: 30,
            rules: vec![Rule {
                app: "mail".into(),
                network: "WifiA".into(),
                fallbacks: vec!["WifiB".into()],
                url: None,
            }],
            ..Config::default()
        };
        let fake = SelectiveFake {
            current: RefCell::new(Some("Home".into())),
            available: RefCell::new(vec!["WifiA".into(), "WifiB".into()]),
            connects: RefCell::new(Vec::new()),
            reject: "WifiA",
        };
        let (mut engine, t) = (Engine::new(config), Instant::now());
        engine.app_changed(app("mail"), None, t);

        // t+2: tries WifiA; t+17: WifiA times out (60s backoff until t+77) and engine falls back
        // to WifiB; t+32: confirms WifiB and schedules next periodic check at t+62.
        assert!(run_until(&mut engine, &fake, t + secs(35)).is_empty());
        assert_eq!(fake.current.borrow().as_deref(), Some("WifiB"));
        assert_eq!(fake.connects.borrow().as_slice(), ["WifiA", "WifiB"]);

        // t+62 periodic check: WifiA is still in 60s timeout backoff, so we stay smoothly on WifiB
        // without thrashing.
        assert!(run_until(&mut engine, &fake, t + secs(70)).is_empty());
        assert_eq!(fake.current.borrow().as_deref(), Some("WifiB"));
        assert_eq!(fake.connects.borrow().as_slice(), ["WifiA", "WifiB"]);

        // After the 60s backoff expires (t+77), the t+92 periodic check retries WifiA once more.
        assert!(run_until(&mut engine, &fake, t + secs(115)).is_empty());
        assert_eq!(fake.connects.borrow().iter().filter(|n| n.as_str() == "WifiA").count(), 2);
        assert_eq!(fake.current.borrow().as_deref(), Some("WifiB"));
    }
}
