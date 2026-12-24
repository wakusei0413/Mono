//! A process that exits while a thread-local still owns the control host must
//! end normally: a crash or hang there keeps the profile locked, and the next
//! launch fails with "deadline has elapsed".
use mono_runtime::ipc::Host;
use std::{cell::RefCell, process::Command, thread, time::Duration};

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

#[test]
fn exits_with_a_live_host() {
    if std::env::var_os("MONO_TEST_EXIT_CHILD").is_some() {
        HOST.set(Some(Host::start().unwrap()));
        std::process::exit(0);
    }
    let dir = std::env::temp_dir().join(format!("mono-exit-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    // The second run also proves that the first released the profile.
    for _ in 0..2 {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .env("MONO_TEST_EXIT_CHILD", "1")
            .env("MONO_DATA_DIR", &dir)
            .spawn()
            .unwrap();
        let mut status = None;
        for _ in 0..200 {
            status = child.try_wait().unwrap();
            if status.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        if status.is_none() {
            let _ = child.kill();
        }
        assert!(status.expect("hung on exit").success(), "{status:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
