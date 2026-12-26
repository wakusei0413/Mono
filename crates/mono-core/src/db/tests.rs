use super::*;
use crate::{Album, Artist, LyricLine, LyricWord, PlayMode, ProviderId, TrackKey, UserProfile};

fn sample_track(provider: ProviderId, id: &str) -> Track {
    Track {
        key: TrackKey {
            provider,
            id: id.into(),
        },
        name: format!("Track {id}"),
        alias: None,
        artists: vec![Artist {
            id: "a1".into(),
            name: "Artist".into(),
        }],
        album: Album {
            id: "alb1".into(),
            name: "Album".into(),
            cover_url: Some("https://example.com/c.jpg".into()),
        },
        duration_ms: 210_000,
        vip: false,
    }
}

#[test]
fn kv_round_trip() {
    let db = Database::open_in_memory().unwrap();
    assert_eq!(db.kv_get::<String>("k"), None);
    db.kv_set("k", &"hello".to_string()).unwrap();
    assert_eq!(db.kv_get::<String>("k").as_deref(), Some("hello"));
    db.kv_set("k", &"world".to_string()).unwrap();
    assert_eq!(db.kv_get::<String>("k").as_deref(), Some("world"));
    db.kv_remove("k").unwrap();
    assert_eq!(db.kv_get::<String>("k"), None);
}

#[test]
fn play_history_deduplicates_and_orders_newest_first() {
    let db = Database::open_in_memory().unwrap();
    let t1 = sample_track(ProviderId::from_static("netease"), "1");
    let t2 = sample_track(ProviderId::from_static("qqmusic"), "2");
    db.record_play(&t1).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2));
    db.record_play(&t2).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2));
    db.record_play(&t1).unwrap();

    let list = db.list_play_history(10);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].key, t1.key);
    assert_eq!(list[1].key, t2.key);
    assert_eq!(db.play_history_count(), 2);

    db.clear_play_history().unwrap();
    assert_eq!(db.play_history_count(), 0);
}

#[test]
fn playback_full_save_and_position_only_update() {
    let db = Database::open_in_memory().unwrap();
    let mut q = PlayQueue::default();
    q.replace(
        vec![
            sample_track(ProviderId::from_static("netease"), "a"),
            sample_track(ProviderId::from_static("netease"), "b"),
            sample_track(ProviderId::from_static("netease"), "c"),
        ],
        1,
    );
    q.set_mode(PlayMode::Shuffle);
    let expected_order = q.order().to_vec();
    let expected_cursor = q.cursor();

    let initial = SavedPosition {
        position_ms: 12_345,
        duration_ms: 210_000,
        updated_at_ms: 42,
    };
    let progress = SavedPosition {
        position_ms: 54_321,
        ..initial
    };
    db.save_playback_full(&q, initial).unwrap();
    assert_eq!(db.load_playback().unwrap().progress, initial);
    assert!(db.save_playback_position(progress).unwrap());

    let loaded = db.load_playback().unwrap();
    assert_eq!(loaded.progress, progress);
    assert_eq!(loaded.queue.mode(), PlayMode::Shuffle);
    assert_eq!(loaded.queue.order(), expected_order.as_slice());
    assert_eq!(loaded.queue.cursor(), expected_cursor);
    assert_eq!(loaded.queue.current().unwrap().id(), "b");

    db.clear_playback().unwrap();
    assert!(db.load_playback().is_none());
    assert!(!db.save_playback_position(progress).unwrap());
}

#[test]
fn track_positions_round_trip() {
    let db = Database::open_in_memory().unwrap();
    assert_eq!(
        db.load_track_position(ProviderId::from_static("bilibili"), "BV1abc"),
        None
    );
    let progress = SavedPosition {
        position_ms: 45_000,
        duration_ms: 300_000,
        updated_at_ms: 42,
    };
    db.save_track_position(ProviderId::from_static("bilibili"), "BV1abc", progress)
        .unwrap();
    assert_eq!(
        db.load_track_position(ProviderId::from_static("bilibili"), "BV1abc"),
        Some(progress)
    );
    let all = db.list_track_positions();
    assert_eq!(
        all.get(&(ProviderId::from_static("bilibili"), "BV1abc".into())),
        Some(&progress)
    );
    db.clear_track_position(ProviderId::from_static("bilibili"), "BV1abc")
        .unwrap();
    assert_eq!(
        db.load_track_position(ProviderId::from_static("bilibili"), "BV1abc"),
        None
    );
}

#[test]
fn account_page_and_lyrics_caches() {
    let db = Database::open_in_memory().unwrap();
    let user = UserProfile {
        id: "u1".into(),
        nickname: "Alice".into(),
        avatar_url: None,
    };
    db.save_account_profile(ProviderId::from_static("netease"), &user)
        .unwrap();
    assert_eq!(
        db.load_account_profile(ProviderId::from_static("netease")),
        Some(user)
    );

    db.save_collection(ProviderId::from_static("netease"), "liked", &vec!["1", "2"])
        .unwrap();
    assert_eq!(
        db.load_collection::<Vec<String>>(ProviderId::from_static("netease"), "liked"),
        Some(vec!["1".into(), "2".into()])
    );

    db.save_page(
        "playlist:netease:100",
        ProviderId::from_static("netease"),
        &"cached",
    )
    .unwrap();
    let (val, ts) = db.load_page::<String>("playlist:netease:100").unwrap();
    assert_eq!(val, "cached");
    assert!(ts > 0);

    db.clear_provider_cache(ProviderId::from_static("netease"))
        .unwrap();
    assert!(
        db.load_account_profile(ProviderId::from_static("netease"))
            .is_none()
    );
    assert!(
        db.load_collection::<Vec<String>>(ProviderId::from_static("netease"), "liked")
            .is_none()
    );
    assert!(db.load_page::<String>("playlist:netease:100").is_none());

    let lyrics = Lyrics {
        lines: vec![LyricLine {
            time_ms: 1000,
            duration_ms: 2000,
            text: "hello".into(),
            words: vec![LyricWord {
                time_ms: 1000,
                duration_ms: 2000,
                text: "hello".into(),
                is_explicit_emphasis: false,
            }],
            translation: Some("你好".into()),
            romaji: Some("ni hao".into()),
            is_duet_secondary: false,
            bg_text: None,
            bg_words: Vec::new(),
        }],
    };
    db.save_lyrics(ProviderId::from_static("spotify"), "sp1", &lyrics)
        .unwrap();
    let cached = db
        .load_lyrics(ProviderId::from_static("spotify"), "sp1")
        .unwrap();
    assert!(cached.has_word_timing);
    assert_eq!(cached.lyrics, lyrics);
}

#[test]
fn local_library_crud() {
    let db = Database::open_in_memory().unwrap();
    let folder = PathBuf::from("D:/Music");
    db.local_add_folders(std::slice::from_ref(&folder)).unwrap();
    assert_eq!(db.local_folders(), vec![folder.clone()]);

    let rec = LocalTrackRecord {
        track: sample_track(ProviderId::LOCAL, "loc1"),
        path: PathBuf::from("D:/Music/song.flac"),
        file_mtime_ms: 123456,
        file_size: 987654,
        cue_path: None,
        cue_mtime_ms: None,
        format: "flac".into(),
        bitrate: 1_000_000,
        size: 987654,
        quality: Quality::Lossless,
        range_start_ms: None,
        range_end_ms: None,
        embedded_lyrics: None,
        sidecar_lrc: None,
        sidecar_lrc_mtime_ms: None,
        has_local_cover: true,
        has_local_lyrics: false,
        sample_rate: Some(96_000),
        bit_depth: Some(24),
        channels: Some(2),
        rg_track_gain_mb: Some(-720),
        rg_track_peak_ppm: Some(985_000),
        rg_album_gain_mb: Some(-680),
        rg_album_peak_ppm: Some(992_000),
    };
    db.local_replace_tracks(std::slice::from_ref(&rec)).unwrap();
    assert_eq!(db.local_load_tracks(), vec![rec]);

    db.local_set_liked("loc1", true).unwrap();
    assert_eq!(db.local_liked_ids(), vec!["loc1"]);
    db.local_set_liked("loc1", false).unwrap();
    assert!(db.local_liked_ids().is_empty());

    db.local_create_playlist("pl1", "My Mix").unwrap();
    assert!(db.local_add_track_to_playlist("pl1", "loc1").unwrap());
    assert!(!db.local_add_track_to_playlist("pl1", "loc1").unwrap());
    assert!(db.local_rename_playlist("pl1", "Renamed").unwrap());
    let pls = db.local_playlists();
    assert_eq!(pls.len(), 1);
    assert_eq!(pls[0].name, "Renamed");
    assert_eq!(pls[0].track_ids, vec!["loc1"]);
    db.local_remove_track_from_playlist("pl1", "loc1").unwrap();
    assert!(db.local_playlists()[0].track_ids.is_empty());
    db.local_delete_playlist("pl1").unwrap();
    assert!(db.local_playlists().is_empty());

    let enrich = LocalEnrichmentRecord {
        cover_url: Some("https://img".into()),
        lrc: Some("[00:01.00]hi".into()),
        tlyric: None,
        attempted: true,
    };
    db.local_upsert_enrichment("loc1", &enrich).unwrap();
    assert_eq!(db.local_load_enrichments().get("loc1"), Some(&enrich));

    db.local_remove_folder(&folder).unwrap();
    assert!(db.local_folders().is_empty());
}

#[test]
fn migrates_legacy_json_files_and_backs_them_up() {
    let dir = std::env::temp_dir().join(format!(
        "mono-db-migrate-test-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    std::fs::write(
        dir.join("settings.json"),
        r#"{"volume":0.5,"language":"en"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("spotify-ops.json"),
        r#"{"fetched_at":1,"ops":{"a":"b"}}"#,
    )
    .unwrap();

    let t1 = sample_track(ProviderId::from_static("netease"), "10");
    let t2 = sample_track(ProviderId::from_static("netease"), "20");
    std::fs::write(
        dir.join("recent.json"),
        serde_json::to_vec(&vec![t1.clone(), t2.clone()]).unwrap(),
    )
    .unwrap();

    let mut q = PlayQueue::default();
    q.replace(vec![t1.clone(), t2.clone()], 1);
    std::fs::write(
        dir.join("playback.json"),
        serde_json::to_vec(&serde_json::json!({
            "queue": q,
            "position_ms": 42_000,
            "duration_ms": 210_000,
        }))
        .unwrap(),
    )
    .unwrap();

    std::fs::write(
        dir.join("local-library.json"),
        serde_json::to_vec(&serde_json::json!({
            "folders": ["D:/Songs"],
            "liked_ids": ["l1", "l2"],
            "playlists": [{"id": "p1", "name": "Favs", "track_ids": ["l1"]}],
            "enrichment": {"l1": {"cover_url": "https://c", "lrc": "[00:00.00]x", "tlyric": null, "attempted": true}},
        }))
        .unwrap(),
    )
    .unwrap();

    let db = Database::open_in_dir(&dir).unwrap();
    assert_eq!(
        db.kv_get::<serde_json::Value>("settings").unwrap()["language"],
        "en"
    );
    assert_eq!(
        db.kv_get::<serde_json::Value>("spotify_ops").unwrap()["ops"]["a"],
        "b"
    );

    let recent = db.list_play_history(10);
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].id(), "10");
    assert_eq!(recent[1].id(), "20");

    let pb = db.load_playback().unwrap();
    assert_eq!(pb.progress.position_ms, 42_000);
    assert_eq!(pb.queue.current().unwrap().id(), "20");

    assert_eq!(db.local_folders(), vec![PathBuf::from("D:/Songs")]);
    assert_eq!(db.local_liked_ids(), vec!["l1", "l2"]);
    assert_eq!(db.local_playlists()[0].name, "Favs");
    assert_eq!(db.local_playlists()[0].track_ids, vec!["l1"]);
    assert_eq!(
        db.local_load_enrichments()["l1"].cover_url.as_deref(),
        Some("https://c")
    );

    // Original files were safely backed up.
    assert!(!dir.join("settings.json").exists());
    assert!(dir.join("settings.json.bak").exists());
    assert!(dir.join("recent.json.bak").exists());
    assert!(dir.join("playback.json.bak").exists());
    assert!(dir.join("local-library.json.bak").exists());
    assert!(dir.join("spotify-ops.json.bak").exists());

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lyric_offsets_and_hybrid_playlists_round_trip() {
    let db = Database::open_in_memory().unwrap();
    let t1 = sample_track(ProviderId::from_static("netease"), "n1");
    let t2 = sample_track(ProviderId::from_static("bilibili"), "BV1xx");
    let t3 = sample_track(ProviderId::LOCAL, "loc1");

    // Lyric offsets
    assert_eq!(db.load_lyric_offset(&t1.key), 0);
    db.save_lyric_offset(&t1.key, -1500).unwrap();
    assert_eq!(db.load_lyric_offset(&t1.key), -1500);
    db.save_lyric_offset(&t1.key, 0).unwrap();
    assert_eq!(db.load_lyric_offset(&t1.key), 0);

    // Hybrid cross-platform playlists
    db.hybrid_create_playlist("hyb-1", "跨平台精选").unwrap();
    assert!(db.hybrid_add_track("hyb-1", &t1).unwrap());
    assert!(!db.hybrid_add_track("hyb-1", &t1).unwrap());
    assert!(db.hybrid_add_track("hyb-1", &t2).unwrap());
    assert!(db.hybrid_add_track("hyb-1", &t3).unwrap());

    db.hybrid_rename_playlist("hyb-1", "我的聚合歌单").unwrap();
    let list = db.hybrid_playlists();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "我的聚合歌单");
    assert_eq!(list[0].tracks.len(), 3);
    assert_eq!(list[0].tracks[0].key, t1.key);
    assert_eq!(list[0].tracks[1].key, t2.key);
    assert_eq!(list[0].tracks[2].key, t3.key);

    assert!(db.hybrid_remove_track("hyb-1", &t2.key).unwrap());
    assert_eq!(db.hybrid_playlists()[0].tracks.len(), 2);

    db.hybrid_delete_playlist("hyb-1").unwrap();
    assert!(db.hybrid_playlists().is_empty());
}

#[test]
fn corrupt_database_is_quarantined_and_recovered() {
    let dir = std::env::temp_dir().join(format!(
        "mono-db-corrupt-test-{}-{}",
        std::process::id(),
        now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(DB_FILE), b"not a valid sqlite database file!").unwrap();

    let db = Database::open_in_dir_with_recovery(&dir);
    assert!(db.path().is_some());
    let warning = db.take_startup_warning();
    match warning {
        Some(DatabaseStartupWarning::RecoveredFromCorruption { backup_path }) => {
            assert!(backup_path.is_file());
        }
        other => panic!("expected RecoveredFromCorruption, got {other:?}"),
    }
    assert!(db.take_startup_warning().is_none());
    db.kv_set("ok", &true).unwrap();
    assert_eq!(db.kv_get::<bool>("ok"), Some(true));

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}
