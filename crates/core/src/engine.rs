//! Decides when to switch networks.
//!
//! The engine never sleeps or starts threads. The caller reports what happened,
//! waits until `next_wake`, then calls `run`. When `next_wake` is `None` there
//! is nothing to do, so the program can stay fully idle.

use std::time::{Duration, Instant};

use crate::Config;

/// How long an app must stay in front before it counts as being used.
pub const SETTLE: Duration = Duration::from_secs(2);
/// How long a scan for networks may take.
pub const SCAN: Duration = Duration::from_secs(5);
/// How long connecting may take.
pub const CONNECT: Duration = Duration::from_secs(15);
const FIRST_RETRY: Duration = Duration::from_secs(30);
const LONGEST_RETRY: Duration = Duration::from_secs(600);

/// The Wi-Fi operations the engine needs.
pub trait Network {
    type Error;
    /// Name of the connected network.
    fn current(&self) -> Result<Option<String>, Self::Error>;
    fn is_in_range(&self, network: &str) -> Result<bool, Self::Error>;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Check the current network when the time comes.
    Checking,
    Scanning {
        until: Instant,
    },
    Connecting {
        until: Instant,
    },
}

/// A network that could not be reached. Kept when the user moves to another app
/// and back, so that does not cause new notifications or skip the delay.
struct Failure {
    network: String,
    attempts: u32,
    retry_at: Instant,
}

pub struct Engine {
    config: Config,
    paused: bool,
    app: Option<String>,
    url: Option<String>,
    /// The network the app in front needs.
    target: Option<String>,
    phase: Phase,
    wake: Option<Instant>,
    /// Whether the target has been reached since its app came to the front.
    reached: bool,
    failure: Option<Failure>,
}

impl Engine {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            paused: false,
            app: None,
            url: None,
            target: None,
            phase: Phase::Checking,
            wake: None,
            reached: false,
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
        // Two apps (or two tabs) can share a network, so this may change nothing.
        if self.wanted() != self.target.as_deref() {
            self.start_over(now);
        }
    }

    /// The device connected, disconnected, or finished scanning.
    pub fn network_changed(&mut self, now: Instant) {
        let Some(target) = &self.target else { return };
        let waiting_to_retry = self.failure.as_ref().is_some_and(|f| f.network == *target);
        match self.phase {
            // See if what we are waiting for has happened.
            Phase::Scanning { .. } | Phase::Connecting { .. } => self.wake = Some(now),
            Phase::Checking if self.reached && self.config.periodic_check && !waiting_to_retry => {
                self.wake = Some(now);
            }
            _ => {}
        }
    }

    /// The network the app (and optional active browser URL) in front is paired with.
    fn wanted(&self) -> Option<&str> {
        self.config.network_for(self.app.as_deref()?, self.url.as_deref())
    }

    fn start_over(&mut self, now: Instant) {
        self.target = self.wanted().map(str::to_owned);
        self.phase = Phase::Checking;
        self.reached = false;
        self.wake = self.target.as_ref().map(|target| {
            let settled = now + SETTLE;
            match &self.failure {
                Some(f) if f.network == *target => settled.max(f.retry_at),
                _ => settled,
            }
        });
    }

    /// Does whatever is due. Harmless to call too early.
    pub fn run<N: Network>(&mut self, network: &N, now: Instant) -> Option<Event<N::Error>> {
        if self.next_wake().is_none_or(|wake| now < wake) {
            return None;
        }
        let target = self.target.clone()?;
        match self.step(network, &target, now) {
            Ok(()) => None,
            Err(reason) => self.fail(target, reason, now),
        }
    }

    fn step<N: Network>(
        &mut self,
        network: &N,
        target: &str,
        now: Instant,
    ) -> Result<(), Reason<N::Error>> {
        if network.current().map_err(Reason::Error)?.as_deref() == Some(target) {
            self.phase = Phase::Checking;
            self.reached = true;
            self.failure = None;
            self.wake = self.config.periodic_check.then(|| now + self.config.check_interval());
            return Ok(());
        }
        match self.phase {
            Phase::Connecting { until } if now < until => self.wake = Some(until),
            Phase::Connecting { .. } => return Err(Reason::TimedOut),
            // Joining a network that is not there would drop the current one,
            // so make sure it is in range first.
            _ if network.is_in_range(target).map_err(Reason::Error)? => {
                network.connect(target).map_err(Reason::Error)?;
                let until = now + CONNECT;
                self.phase = Phase::Connecting { until };
                self.wake = Some(until);
            }
            Phase::Checking => {
                network.scan().map_err(Reason::Error)?;
                let until = now + SCAN;
                self.phase = Phase::Scanning { until };
                self.wake = Some(until);
            }
            Phase::Scanning { until } if now < until => self.wake = Some(until),
            Phase::Scanning { .. } => return Err(Reason::OutOfRange),
        }
        Ok(())
    }

    fn fail<E>(&mut self, network: String, reason: Reason<E>, now: Instant) -> Option<Event<E>> {
        let attempts = match &self.failure {
            Some(f) if f.network == network => f.attempts + 1,
            _ => 1,
        };
        let delay = FIRST_RETRY.saturating_mul(1 << (attempts - 1).min(10)).min(LONGEST_RETRY);
        let retry_at = now + delay;
        self.phase = Phase::Checking;
        self.wake = Some(retry_at);
        self.failure = Some(Failure { network: network.clone(), attempts, retry_at });
        (attempts == 1).then_some(Event::Failed { network, reason })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::Rule;

    /// A pretend device. `connect` only takes effect if `joins` is true.
    struct Fake {
        current: RefCell<Option<String>>,
        in_range: Cell<bool>,
        joins: Cell<bool>,
        broken: Cell<bool>,
        connects: Cell<u32>,
        scans: Cell<u32>,
    }

    impl Fake {
        fn on(network: &str) -> Self {
            Self {
                current: RefCell::new(Some(network.into())),
                in_range: Cell::new(true),
                joins: Cell::new(true),
                broken: Cell::new(false),
                connects: Cell::new(0),
                scans: Cell::new(0),
            }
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
        fn is_in_range(&self, _: &str) -> Result<bool, Self::Error> {
            Ok(self.in_range.get())
        }
        fn scan(&self) -> Result<(), Self::Error> {
            self.scans.set(self.scans.get() + 1);
            Ok(())
        }
        fn connect(&self, network: &str) -> Result<(), Self::Error> {
            self.connects.set(self.connects.get() + 1);
            if self.joins.get() {
                self.move_to(network);
            }
            Ok(())
        }
    }

    fn engine(periodic_check: bool) -> Engine {
        let rule =
            |app: &str, network: &str| Rule { app: app.into(), network: network.into(), url: None };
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
    fn run_until(engine: &mut Engine, fake: &Fake, end: Instant) -> Vec<Event<&'static str>> {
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
    fn browser_tab_url_change_switches_between_specific_and_fallback_network() {
        let mut engine = Engine::new(Config {
            rules: vec![
                Rule {
                    app: "chrome.exe".into(),
                    network: "Office".into(),
                    url: Some("staging-app".into()),
                },
                Rule { app: "chrome.exe".into(), network: "Home".into(), url: None },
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
        fake.in_range.set(false);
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
        fake.in_range.set(false);
        engine.app_changed(app("mail"), None, t);
        run_until(&mut engine, &fake, t + secs(2));
        fake.in_range.set(true);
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
        fake.in_range.set(false);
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
}
