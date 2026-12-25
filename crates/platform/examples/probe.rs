//! Checks the OS features the app depends on.
//!
//!   probe                       read-only: network, saved networks, front app
//!   probe round-trip <profile>  switch to a saved network, then switch back

use std::thread::sleep;
use std::time::{Duration, Instant};

use switcheroo_platform::{WifiError, foreground, wifi::Wifi};

fn main() -> Result<(), WifiError> {
    let wifi = Wifi::open()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => {
            println!("front app: {:?}", foreground::current_app());
            println!("connected: {:?}", wifi.current()?);
            println!("saved:     {} networks", wifi.profiles()?.len());
            println!("in range:  {:?}", wifi.in_range()?);
        }
        ["round-trip", target] => {
            let Some(home) = wifi.current()? else {
                println!("not connected, so there is nothing to switch back to");
                return Ok(());
            };
            let there = switch(&wifi, target);
            println!("to {target:?}: {there:?}");
            // Always go back, even if the first switch failed.
            for attempt in 1..=3 {
                let back = switch(&wifi, &home.profile);
                println!("back to {:?}, attempt {attempt}: {back:?}", home.profile);
                if matches!(back, Ok(Some(_))) {
                    break;
                }
            }
        }
        _ => println!("usage: probe [round-trip <profile>]"),
    }
    Ok(())
}

/// Returns how long the switch took, or `None` if it did not connect in time.
fn switch(wifi: &Wifi, profile: &str) -> Result<Option<Duration>, WifiError> {
    let start = Instant::now();
    wifi.connect(profile)?;
    while start.elapsed() < Duration::from_secs(15) {
        sleep(Duration::from_millis(100));
        if wifi.current()?.is_some_and(|c| c.profile == profile) {
            return Ok(Some(start.elapsed()));
        }
    }
    Ok(None)
}
