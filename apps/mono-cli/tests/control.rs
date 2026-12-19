use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::{Child, Command},
    thread,
    time::Duration,
};

struct Server(Child, PathBuf);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = fs::remove_dir_all(&self.1);
    }
}

#[test]
fn control() {
    if std::env::var_os("MONO_TEST_TAKEOVER_CHILD").is_some() {
        let owner = mono_runtime::ipc::Host::start().unwrap();
        let state = owner.handoff.take().unwrap();
        assert_eq!(state.queue.current_index(), Some(1));
        assert_eq!(state.queue.len(), 2);
        assert_eq!(state.volume, 0.);
        assert_eq!(state.queue.current().unwrap().name, "two test");
        return;
    }
    let dir = std::env::temp_dir().join(format!("mono-cli-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let cli = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_mono-cli"));
        c.env("MONO_DATA_DIR", &dir).current_dir(&dir);
        c
    };
    let mut host = Server(cli().arg("serve").spawn().unwrap(), dir.clone());
    let run = |args: &[&str]| {
        let o = cli().args(args).output().unwrap();
        let v: Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(o.status.success(), v["ok"], "{v}");
        v
    };
    for _ in 0..40 {
        if run(&["status"])["ok"] == true {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(run(&["status"])["data"]["owner"], "headless");
    let report = run(&["listening", "summary", "--days", "3"]);
    assert_eq!(report["data"]["totals"]["plays"], 0, "{report}");
    assert_eq!(report["data"]["partial"], true);
    assert_eq!(run(&["listening", "--help"])["ok"], true);
    assert_eq!(run(&["listening", "likes", "--help"])["ok"], true);
    assert_eq!(
        run(&["listening", "likes", "--provider", "netease", "--all"])["ok"],
        true
    );
    assert_eq!(
        run(&["listening", "likes", "--all", "--limit", "5"])["ok"],
        false
    );
    assert_eq!(run(&["listening", "likes", "--all", "--all"])["ok"], false);
    assert_eq!(run(&["listening", "tracks", "--all"])["ok"], false);
    assert_eq!(run(&["listening", "events", "--days", "0"])["ok"], false);
    assert_eq!(run(&["serve"])["ok"], false);
    assert_eq!(run(&["play", "missing.wav"])["ok"], false);
    assert_eq!(run(&["volume", "101"])["ok"], false);
    assert_eq!(run(&["volume", "0"])["ok"], true);
    assert_eq!(run(&["status"])["data"]["volume"], 0);
    let mut wav=b"RIFF\x24\xe2\x04\x00WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x00\xe2\x04\x00".to_vec();
    wav.resize(44 + 320000, 0);
    for name in ["one.wav", "two test.wav"] {
        fs::write(dir.join(name), &wav).unwrap();
    }
    assert_eq!(run(&["play", "one.wav", "two test.wav"])["ok"], true);
    assert_eq!(run(&["queue", "list"])["data"]["count"], 2);
    assert_eq!(run(&["queue", "jump", "2"])["ok"], false);
    assert_eq!(run(&["mode", "one"])["ok"], true);
    assert_eq!(run(&["status"])["data"]["mode"], "RepeatOne");
    assert_eq!(run(&["library", "search", "test"])["ok"], true);
    let wait = |state: &str| {
        for _ in 0..40 {
            let v = run(&["status"]);
            if v["data"]["state"] == state {
                return;
            }
            assert_ne!(v["data"]["state"], "error", "{v}");
            thread::sleep(Duration::from_millis(50));
        }
        panic!("expected {state}: {}", run(&["status"]));
    };
    if std::env::var_os("MONO_TEST_AUDIO").is_some() {
        wait("playing");
        assert_eq!(run(&["history"])["data"]["tracks"][0]["name"], "one");
        run(&["pause"]);
        wait("paused");
        run(&["resume"]);
        wait("playing");
    }
    assert_eq!(run(&["next"])["ok"], true);
    assert_eq!(run(&["status"])["data"]["index"], 1);
    assert_eq!(run(&["shutdown"])["ok"], true);
    assert!(host.0.wait().unwrap().success());
    host.0 = cli().arg("serve").spawn().unwrap();
    for _ in 0..40 {
        if run(&["status"])["ok"] == true {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let saved = run(&["status"]);
    assert_eq!(saved["data"]["state"], "paused");
    assert_eq!(saved["data"]["index"], 1);
    assert_eq!(saved["data"]["mode"], "RepeatOne");
    let child = Command::new(std::env::current_exe().unwrap())
        .env("MONO_TEST_TAKEOVER_CHILD", "1")
        .env("MONO_DATA_DIR", &dir)
        .status()
        .unwrap();
    assert!(child.success());
    assert!(host.0.wait().unwrap().success());
    host.0 = cli().arg("serve").spawn().unwrap();
    for _ in 0..40 {
        if run(&["status"])["ok"] == true {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(run(&["shutdown"])["ok"], true);
    for _ in 0..50 {
        if let Some(status) = host.0.try_wait().unwrap() {
            assert!(status.success());
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("shutdown timeout");
}
