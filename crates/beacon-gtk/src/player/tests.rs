// SPDX-License-Identifier: GPL-3.0-or-later

//! The playback scenario on a real `GstPlay`: a short local file, a silent
//! sink that keeps real time, and a real store for the position.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use beacon_core::model::{EpisodeInfo, ParsedEpisode, ShowInfo};
use beacon_core::playback;
use beacon_core::store::Store;
use jiff::Timestamp;
use url::Url;

use super::*;

fn fixture_uri() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/tone-30s.ogg");
    glib::filename_to_uri(path.canonicalize().unwrap(), None)
        .unwrap()
        .to_string()
}

/// A sink that plays nothing but keeps real time, so the position moves.
fn silent_sink() -> gst::Element {
    gst::ElementFactory::make("fakesink")
        .property("sync", true)
        .build()
        .unwrap()
}

/// Run `context` until `done` says so, or fail after a while.
fn run_until(
    context: &glib::MainContext,
    events: &mpsc::Receiver<PlayerEvent>,
    mut done: impl FnMut(&PlayerEvent) -> bool,
) -> PlayerEvent {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        while context.iteration(false) {}
        while let Ok(event) = events.try_recv() {
            if let PlayerEvent::Error(err) = &event {
                panic!("playback failed: {err}");
            }
            if done(&event) {
                return event;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the player"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn player(context: &glib::MainContext) -> (Player, mpsc::Receiver<PlayerEvent>) {
    gst::init().unwrap();
    let (send, events) = mpsc::channel();
    let player = Player::with_audio_sink(context, silent_sink, move |event| {
        let _ = send.send(event);
    });
    (player, events)
}

#[test]
fn playback_resumes_where_it_was_paused_after_closing() {
    let context = glib::MainContext::new();
    let _guard = context.acquire().unwrap();
    let mut store = Store::open_in_memory().unwrap();
    let show = store
        .insert_show(
            &Url::parse("https://example.com/feed.xml").unwrap(),
            &ShowInfo::default(),
            Timestamp::now(),
        )
        .unwrap();
    let parsed = ParsedEpisode {
        info: EpisodeInfo {
            guid: "tone".into(),
            title: "Tone".into(),
            ..Default::default()
        },
        chapters: Vec::new(),
    };
    store
        .sync_episodes(show, &[parsed], Timestamp::now())
        .unwrap();
    let id = store.episodes(show).unwrap()[0].id;
    let uri = fixture_uri();

    // Play about two seconds, pause, save where it got to, close.
    let (first, events) = player(&context);
    first.load(&uri, Duration::ZERO);
    let duration = match run_until(&context, &events, |e| matches!(e, PlayerEvent::Duration(_))) {
        PlayerEvent::Duration(d) => d,
        _ => unreachable!(),
    };
    assert!(duration > Duration::from_secs(29) && duration < Duration::from_secs(31));
    run_until(
        &context,
        &events,
        |e| matches!(e, PlayerEvent::Position(p) if *p >= Duration::from_secs(2)),
    );
    first.pause();
    run_until(&context, &events, |e| {
        matches!(e, PlayerEvent::State(PlaybackState::Paused))
    });
    let paused_at = first.position().unwrap();
    store.set_position(id, paused_at).unwrap();
    first.stop();
    drop(first);

    // Reopen: the episode resumes at the saved second, and plays on.
    let state = store.episode(id).unwrap().unwrap().state;
    let start = playback::resume_position(&state, Some(duration));
    assert_eq!(start.as_secs(), paused_at.as_secs());
    assert!(start >= Duration::from_secs(2));

    let (second, events) = player(&context);
    second.load(&uri, start);
    let resumed = match run_until(
        &context,
        &events,
        |e| matches!(e, PlayerEvent::Position(p) if *p >= start),
    ) {
        PlayerEvent::Position(p) => p,
        _ => unreachable!(),
    };
    assert!(
        resumed < start + Duration::from_secs(1),
        "resumed at {resumed:?}, expected about {start:?}"
    );
    second.stop();
}

/// A preloaded episode starts in the slot that buffered it, from the
/// position asked, and reports its length then, which the waiting slot
/// kept to itself.
#[test]
fn a_preloaded_episode_starts_where_it_was_preloaded() {
    let context = glib::MainContext::new();
    let _guard = context.acquire().unwrap();
    let uri = fixture_uri();
    let (player, events) = player(&context);
    player.load(&uri, Duration::ZERO);
    run_until(&context, &events, |e| matches!(e, PlayerEvent::Position(_)));
    assert_eq!(player.active_slot(), 0);

    // The next one, the same file here, opens paused in the other slot.
    let next = format!("{uri}?next");
    player.preload(Some(&next));
    let settle = Instant::now() + Duration::from_millis(500);
    while Instant::now() < settle {
        while context.iteration(false) {}
        std::thread::sleep(Duration::from_millis(10));
    }
    // Its events stay quiet: still the first slot's position.
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(event, PlayerEvent::State(PlaybackState::Paused)),
            "the preloaded slot reported its pause"
        );
    }

    let start = Duration::from_secs(5);
    player.load(&next, start);
    assert_eq!(player.active_slot(), 1, "the preloaded slot plays");
    run_until(&context, &events, |e| matches!(e, PlayerEvent::Duration(_)));
    let resumed = match run_until(
        &context,
        &events,
        |e| matches!(e, PlayerEvent::Position(p) if *p >= start),
    ) {
        PlayerEvent::Position(p) => p,
        _ => unreachable!(),
    };
    assert!(resumed < start + Duration::from_secs(1), "at {resumed:?}");

    // Not preloaded: the playing slot opens it.
    player.load(&uri, Duration::ZERO);
    assert_eq!(player.active_slot(), 1);
    player.stop();
}

#[test]
fn an_episode_opened_paused_buffers_without_playing() {
    let context = glib::MainContext::new();
    let _guard = context.acquire().unwrap();
    let (player, events) = player(&context);
    player.open_paused(&fixture_uri(), Duration::from_secs(10));
    // A local file is held whole as soon as it is open.
    run_until(&context, &events, |e| {
        assert!(
            !matches!(e, PlayerEvent::State(PlaybackState::Playing)),
            "it should wait to be played"
        );
        matches!(e, PlayerEvent::Buffered(share) if *share >= 0.999)
    });
    // Played, it starts where it was opened.
    player.play();
    run_until(&context, &events, |e| {
        matches!(e, PlayerEvent::State(PlaybackState::Playing))
    });
    assert!(player.position().unwrap() >= Duration::from_secs(10));
}

/// Run `context` for `ms` milliseconds, leaving the events where they are.
fn settle(context: &glib::MainContext, ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        while context.iteration(false) {}
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn held_whole(event: &PlayerEvent) -> bool {
    matches!(event, PlayerEvent::Buffered(share) if *share >= 0.999)
}

/// Every episode opened says how much of it is held, even when it is held
/// as whole as the one before: the app preloads the next one only once it
/// hears so.
#[test]
fn each_episode_opened_reports_what_it_holds() {
    let context = glib::MainContext::new();
    let _guard = context.acquire().unwrap();
    let uri = fixture_uri();
    let (player, events) = player(&context);
    player.open_paused(&uri, Duration::ZERO);
    run_until(&context, &events, held_whole);

    // Preloaded, then played: the slot it waited in holds it whole already.
    let next = format!("{uri}?next");
    player.preload(Some(&next));
    settle(&context, 500);
    while events.try_recv().is_ok() {}
    player.load(&next, Duration::ZERO);
    assert_eq!(player.active_slot(), 1);
    run_until(&context, &events, held_whole);

    // Opened afresh in the playing slot.
    player.load(&format!("{uri}?again"), Duration::ZERO);
    run_until(&context, &events, held_whole);
    player.stop();
}

/// A seek made while the episode still opens wins over where it was
/// opened to resume.
#[test]
fn a_seek_while_opening_replaces_the_resume_point() {
    let context = glib::MainContext::new();
    let _guard = context.acquire().unwrap();
    let (player, events) = player(&context);
    player.open_paused(&fixture_uri(), Duration::from_secs(20));
    player.seek(Duration::from_secs(3));
    run_until(&context, &events, held_whole);
    player.play();
    run_until(&context, &events, |e| {
        matches!(e, PlayerEvent::State(PlaybackState::Playing))
    });
    settle(&context, 300);
    let at = player.position().unwrap();
    assert!(
        at >= Duration::from_secs(3) && at < Duration::from_secs(10),
        "at {at:?}"
    );
    player.stop();
}
