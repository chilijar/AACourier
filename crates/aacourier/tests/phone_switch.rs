//! 两台手机依次连入真实守护进程，检查无线引导读取的换机通知。
#[path = "../../aahost/tests/support/mock_phone.rs"]
mod mock_phone;
mod support;

use std::fs;
use std::time::{Duration, Instant};

use aacourier::Config;
use aahost::link::LinkStrategy;

fn wait_until(ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn goodbye_is_bound_to_one_wireless_session() {
    let dir = support::temp_dir("switch");
    let addr = support::unused_addr();
    let old_runtime = std::env::var_os("AAC_RUNTIME_DIR");
    std::env::set_var("AAC_RUNTIME_DIR", &dir);
    let cfg = Config {
        link: LinkStrategy::Listen(addr),
        run_for: Some(Duration::from_secs(4)),
        ..Default::default()
    };
    let daemon = std::thread::spawn(move || aacourier::run(cfg));
    let ready = dir.join("aa-ready");
    let switch = dir.join("aa-switch");
    let first = mock_phone::MockPhone::spawn();
    first.connect_when_ready(addr, Duration::from_secs(3));
    assert!(first.wait_for(Duration::from_secs(4), |o| !o.acks.is_empty()));
    let event = fs::read_to_string(&ready).unwrap();
    assert!(event.starts_with(&format!("{addr} ")));
    assert!(!switch.exists());
    first.send(0, false, 15, vec![8, 2]);
    wait_until(|| switch.exists() && !dir.join("aa-online").exists());
    assert_eq!(fs::read_to_string(&switch).unwrap(), event);
    assert!(!dir.join("aa-online").exists());
    fs::remove_file(&switch).unwrap();

    let second = mock_phone::MockPhone::spawn();
    second.connect_to(addr);
    assert!(second.wait_for(Duration::from_secs(4), |o| !o.acks.is_empty()));
    assert_ne!(fs::read_to_string(ready).unwrap(), event);
    let summary = daemon.join().unwrap();
    match old_runtime {
        Some(path) => std::env::set_var("AAC_RUNTIME_DIR", path),
        None => std::env::remove_var("AAC_RUNTIME_DIR"),
    }
    assert_eq!(summary.sessions, 2);
    assert_eq!(
        summary.last_end,
        Some(aahost::session::SessionEnd::Deadline)
    );
    assert!(!switch.exists());
    fs::remove_dir_all(dir).unwrap();
}
