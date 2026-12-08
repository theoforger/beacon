// SPDX-License-Identifier: GPL-3.0-or-later

//! The sync triggers, the echo guard, the merge rules and the first-sync
//! snapshot.

use std::time::Duration;

use jiff::Timestamp;
use url::Url;

use super::*;
use crate::model::{Enclosure, EpisodeInfo, ParsedEpisode, ShowInfo};
use crate::sync::ActionKind;

const FEED: &str = "https://example.com/feed.xml";

fn now() -> Timestamp {
    "2026-11-10T12:00:00Z".parse::<jiff::Timestamp>().unwrap()
}

fn audio(guid: &str) -> String {
    format!("https://example.com/{guid}.mp3")
}

/// An episode with audio; `guid` `None` stands for a feed without GUIDs,
/// where Beacon falls back to the enclosure URL.
fn episode(guid: Option<&str>, name: &str, duration: Option<u64>) -> ParsedEpisode {
    ParsedEpisode {
        info: EpisodeInfo {
            guid: guid.map_or_else(|| audio(name), str::to_owned),
            title: name.into(),
            duration: duration.map(Duration::from_secs),
            enclosure: Some(Enclosure {
                url: Url::parse(&audio(name)).unwrap(),
                mime_type: None,
                length: None,
            }),
            ..Default::default()
        },
        chapters: Vec::new(),
    }
}

fn add_show(store: &mut Store, feed: &str, episodes: &[ParsedEpisode]) -> ShowId {
    let info = ShowInfo {
        title: "Rooted".into(),
        ..Default::default()
    };
    let id = store
        .insert_show(&Url::parse(feed).unwrap(), &info, now())
        .unwrap();
    store.sync_episodes(id, episodes, now()).unwrap();
    id
}

fn signed_in() -> Store {
    let store = Store::open_in_memory().unwrap();
    store
        .set_sync_account(&Url::parse("https://cloud.example.com/").unwrap(), "ada")
        .unwrap();
    store
}

fn episode_id(store: &Store, show: ShowId, name: &str) -> EpisodeId {
    store
        .episodes(show)
        .unwrap()
        .into_iter()
        .find(|e| e.info.title == name)
        .unwrap()
        .id
}

fn everything(store: &Store) -> PendingMark {
    store.pending_mark().unwrap()
}

fn plays(store: &Store) -> Vec<PendingPlay> {
    store.pending_plays(everything(store)).unwrap()
}

fn action(guid: Option<&str>, episode: &str, position: u64, total: Option<u64>) -> EpisodeAction {
    EpisodeAction {
        podcast: FEED.to_owned(),
        episode: audio(episode),
        guid: guid.map(str::to_owned),
        action: ActionKind::Play,
        timestamp: "2000-01-01T00:00:00Z".parse::<jiff::Timestamp>().unwrap(),
        started: None,
        position: Some(position),
        total,
    }
}

#[test]
fn nothing_is_recorded_while_signed_out_or_switched_off() {
    let mut store = Store::open_in_memory().unwrap();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_position(id, Duration::from_secs(30)).unwrap();
    assert!(!store.has_pending_changes().unwrap());

    store
        .set_sync_account(&Url::parse("https://cloud.example.com/").unwrap(), "ada")
        .unwrap();
    store.set_sync_active(false).unwrap();
    store.set_position(id, Duration::from_secs(60)).unwrap();
    store.delete_show(show).unwrap();
    assert!(!store.has_pending_changes().unwrap());
}

#[test]
fn subscribing_and_unsubscribing_are_recorded_the_latest_winning() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[]);
    let pending = store.pending_subscriptions(everything(&store)).unwrap();
    assert_eq!(pending.add, [FEED]);
    assert_eq!(store.pending_subscription(FEED).unwrap(), Some(true));

    store.delete_show(show).unwrap();
    let pending = store.pending_subscriptions(everything(&store)).unwrap();
    assert!(pending.add.is_empty());
    assert_eq!(pending.remove, [FEED]);
    assert_eq!(store.pending_subscription(FEED).unwrap(), Some(false));
}

#[test]
fn a_position_change_is_one_pending_play_keeping_where_it_started() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_position(id, Duration::from_secs(15)).unwrap();
    store.set_position(id, Duration::from_secs(120)).unwrap();
    store.set_position(id, Duration::from_secs(120)).unwrap();

    let [play] = plays(&store).try_into().unwrap();
    assert_eq!(
        (play.started, play.position, play.total),
        (0, 120, 600),
        "the first start stays"
    );
    assert_eq!(play.feed_url, FEED);
    assert_eq!(play.guid, "g1");
    assert_eq!(play.episode_url, audio("one"));
    let sent = play.action(0);
    assert_eq!(sent.guid.as_deref(), Some("g1"));
    assert_eq!(sent.position, Some(120));
    assert_eq!(sent.timestamp.as_second(), play.changed_at);
    // Never dated before the server's time of this sync, which other
    // devices may already have as their `since`.
    let later = play.changed_at + 600;
    assert_eq!(play.action(later).timestamp.as_second(), later);
}

#[test]
fn played_sends_the_whole_length_even_after_finishing_resets_the_position() {
    let mut store = signed_in();
    let show = add_show(
        &mut store,
        FEED,
        &[
            episode(Some("g1"), "known", Some(600)),
            episode(Some("g2"), "unknown", None),
        ],
    );
    let known = episode_id(&store, show, "known");
    let unknown = episode_id(&store, show, "unknown");
    for id in [known, unknown] {
        store.set_position(id, Duration::from_secs(400)).unwrap();
        store.finish(id, now()).unwrap();
    }
    let plays = plays(&store);
    let totals: Vec<_> = plays.iter().map(|p| (p.position, p.total)).collect();
    assert_eq!(totals, [(600, 600), (400, 400)]);
    assert!(plays.iter().all(|p| crate::sync::finished(&p.action(0))));
}

#[test]
fn marking_unplayed_is_not_sent_and_drops_a_pending_play() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_played(id, true, now()).unwrap();
    assert_eq!(plays(&store).len(), 1);
    store.set_played(id, false, now()).unwrap();
    assert!(plays(&store).is_empty());
}

#[test]
fn reset_progress_is_sent_as_a_play_at_the_start() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_position(id, Duration::from_secs(90)).unwrap();
    store.set_position(id, Duration::ZERO).unwrap();
    let [play] = plays(&store).try_into().unwrap();
    assert_eq!(play.position, 0);
}

#[test]
fn episodes_without_audio_are_not_recorded() {
    let mut store = signed_in();
    let mut silent = episode(Some("g1"), "silent", None);
    silent.info.enclosure = None;
    let show = add_show(&mut store, FEED, &[silent]);
    let id = episode_id(&store, show, "silent");
    store.set_played(id, true, now()).unwrap();
    assert!(plays(&store).is_empty());
}

#[test]
fn a_pending_play_survives_unsubscribing() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_position(id, Duration::from_secs(42)).unwrap();
    store.delete_show(show).unwrap();
    let [play] = plays(&store).try_into().unwrap();
    assert_eq!((play.feed_url.as_str(), play.position), (FEED, 42));
}

#[test]
fn a_made_up_guid_is_not_sent() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(None, "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_position(id, Duration::from_secs(10)).unwrap();
    let [play] = plays(&store).try_into().unwrap();
    let sent = play.action(0);
    assert_eq!(sent.guid, None);
    assert_eq!(sent.episode, audio("one"));
}

#[test]
fn changes_written_quietly_are_not_recorded_and_the_guard_lifts() {
    let mut store = signed_in();
    let show = store
        .quietly(|store| {
            Ok(add_show(
                store,
                FEED,
                &[episode(Some("g1"), "one", Some(600))],
            ))
        })
        .unwrap();
    let id = episode_id(&store, show, "one");
    store
        .quietly(|store| store.set_position(id, Duration::from_secs(5)))
        .unwrap();
    assert!(!store.has_pending_changes().unwrap());

    // The guard lifts even when the work fails.
    let failed: Result<(), StoreError> = store.quietly(|_| {
        Err(StoreError::TooNew {
            applied: 0,
            known: 0,
        })
    });
    assert!(failed.is_err());
    store.set_position(id, Duration::from_secs(6)).unwrap();
    assert_eq!(plays(&store).len(), 1);
}

#[test]
fn a_guard_left_by_a_crash_is_lifted_when_the_library_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("beacon.db");
    {
        let store = Store::open(&path).unwrap();
        store.set_guard(true).unwrap();
    }
    let mut store = Store::open(&path).unwrap();
    store
        .set_sync_account(&Url::parse("https://cloud.example.com/").unwrap(), "ada")
        .unwrap();
    add_show(&mut store, FEED, &[]);
    assert_eq!(
        store
            .pending_subscriptions(store.pending_mark().unwrap())
            .unwrap()
            .add,
        [FEED]
    );
}

#[test]
fn a_newer_server_position_wins_and_replaces_the_local_change() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_position(id, Duration::from_secs(30)).unwrap();

    // Recorded now; an action from 2000 is older and loses.
    let old = action(Some("g1"), "one", 300, Some(600));
    assert_eq!(store.apply_play(&old).unwrap(), Applied::LocalNewer);
    assert_eq!(
        store.episode(id).unwrap().unwrap().state.position,
        Duration::from_secs(30)
    );

    let mut new = old.clone();
    new.timestamp = Timestamp::now() + jiff::SignedDuration::from_hours(1);
    assert_eq!(store.apply_play(&new).unwrap(), Applied::Changed(id));
    assert_eq!(
        store.episode(id).unwrap().unwrap().state.position,
        Duration::from_secs(300)
    );
    assert!(
        plays(&store).is_empty(),
        "the server's change is not echoed"
    );
}

#[test]
fn a_finished_play_marks_played_and_a_partial_one_never_unplays() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");

    store
        .apply_play(&action(Some("g1"), "one", 597, Some(600)))
        .unwrap();
    let state = store.episode(id).unwrap().unwrap().state;
    assert!(state.played);
    assert_eq!(state.position, Duration::ZERO);

    store
        .apply_play(&action(Some("g1"), "one", 100, Some(600)))
        .unwrap();
    let state = store.episode(id).unwrap().unwrap().state;
    assert!(state.played, "played is sticky");
    assert_eq!(
        state.position,
        Duration::from_secs(100),
        "but it resumes there"
    );
    assert!(plays(&store).is_empty());

    // The same action again, as an echo, changes nothing.
    assert_eq!(
        store
            .apply_play(&action(Some("g1"), "one", 100, Some(600)))
            .unwrap(),
        Applied::Same(id)
    );
}

#[test]
fn actions_match_by_guid_then_by_enclosure() {
    let mut store = signed_in();
    let show = add_show(
        &mut store,
        FEED,
        &[episode(Some("g1"), "one", None), episode(None, "two", None)],
    );
    let one = episode_id(&store, show, "one");
    let two = episode_id(&store, show, "two");
    // A GUID the episode does not have, but its audio file.
    assert_eq!(
        store
            .apply_play(&action(Some("other"), "one", 10, None))
            .unwrap(),
        Applied::Changed(one)
    );
    assert_eq!(
        store.apply_play(&action(None, "two", 20, None)).unwrap(),
        Applied::Changed(two)
    );
    assert_eq!(
        store.apply_play(&action(None, "three", 20, None)).unwrap(),
        Applied::Unmatched(Some(show))
    );
    let mut elsewhere = action(None, "one", 20, None);
    elsewhere.podcast = "https://elsewhere.example/feed".to_owned();
    assert_eq!(
        store.apply_play(&elsewhere).unwrap(),
        Applied::Unmatched(None)
    );
}

#[test]
fn actions_match_addresses_written_another_way() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(None, "one", None)]);
    let one = episode_id(&store, show, "one");
    let mut odd = action(None, "one", 10, None);
    odd.podcast = "HTTPS://Example.com:443/./feed.xml".to_owned();
    odd.episode = "https://EXAMPLE.COM/one.mp3".to_owned();
    assert_eq!(store.apply_play(&odd).unwrap(), Applied::Changed(one));
}

#[test]
fn the_first_sync_snapshot_holds_every_show_and_every_episode_listened_to() {
    let mut store = Store::open_in_memory().unwrap();
    let show = add_show(
        &mut store,
        FEED,
        &[
            episode(Some("g1"), "played", Some(600)),
            episode(Some("g2"), "started", Some(600)),
            episode(Some("g3"), "untouched", Some(600)),
        ],
    );
    store
        .set_played(episode_id(&store, show, "played"), true, now())
        .unwrap();
    store
        .set_position(episode_id(&store, show, "started"), Duration::from_secs(50))
        .unwrap();
    store
        .set_sync_account(&Url::parse("https://cloud.example.com/").unwrap(), "ada")
        .unwrap();
    assert!(store.sync_account().unwrap().unwrap().is_first_sync());

    store.record_library().unwrap();
    store.record_library().unwrap();
    let mark = everything(&store);
    assert_eq!(store.pending_subscriptions(mark).unwrap().add, [FEED]);
    let plays = plays(&store);
    let summary: Vec<_> = plays
        .iter()
        .map(|p| (p.guid.as_str(), p.position, p.changed_at))
        .collect();
    assert_eq!(
        summary,
        [("g1", 600, now().as_second()), ("g2", 50, 0)],
        "a played episode dates from when it was played; a position has no date"
    );
}

#[test]
fn finishing_a_sync_clears_only_what_it_sent_and_keeps_the_server_times() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_position(id, Duration::from_secs(10)).unwrap();
    let mark = store.pending_mark().unwrap();
    // A change while the sync runs.
    store.set_position(id, Duration::from_secs(20)).unwrap();

    store.finish_sync(mark, 100, 200, now()).unwrap();
    let account = store.sync_account().unwrap().unwrap();
    assert_eq!(
        (account.subscriptions_since, account.actions_since),
        (Some(100), Some(200))
    );
    assert_eq!(account.last_synced, Some(now()));
    assert!(!account.is_first_sync());
    assert!(
        store
            .pending_subscriptions(everything(&store))
            .unwrap()
            .is_empty()
    );
    let [play] = plays(&store).try_into().unwrap();
    assert_eq!(play.position, 20, "the change made meanwhile waits");
}

#[test]
fn logging_out_forgets_the_account_and_the_pending_changes() {
    let mut store = signed_in();
    add_show(&mut store, FEED, &[]);
    store.remove_sync_account().unwrap();
    assert_eq!(store.sync_account().unwrap(), None);
    assert!(!store.has_pending_changes().unwrap());
}

#[test]
fn pending_changes_are_known_until_a_sync_sends_them() {
    let mut store = signed_in();
    assert!(!store.has_pending_changes().unwrap());
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_position(id, Duration::from_secs(10)).unwrap();
    assert!(store.has_pending_changes().unwrap());
    let mark = store.pending_mark().unwrap();
    store.finish_sync(mark, 100, 200, now()).unwrap();
    assert!(!store.has_pending_changes().unwrap(), "all sent");
}

#[test]
fn a_change_after_the_newest_pending_one_went_mid_sync_is_kept() {
    let mut store = signed_in();
    let show = add_show(
        &mut store,
        FEED,
        &[
            episode(Some("g1"), "one", Some(600)),
            episode(Some("g2"), "two", Some(600)),
            episode(Some("g3"), "three", Some(600)),
        ],
    );
    let one = episode_id(&store, show, "one");
    let two = episode_id(&store, show, "two");
    let three = episode_id(&store, show, "three");
    store.set_position(one, Duration::from_secs(10)).unwrap();
    store.set_position(two, Duration::from_secs(10)).unwrap();
    let mark = store.pending_mark().unwrap();

    // The sync applies a newer server play for the newest pending change,
    // which drops it, and then a change is made here.
    let mut newer = action(Some("g2"), "two", 300, Some(600));
    newer.timestamp = Timestamp::now() + jiff::SignedDuration::from_hours(1);
    assert_eq!(store.apply_play(&newer).unwrap(), Applied::Changed(two));
    store.set_position(three, Duration::from_secs(20)).unwrap();
    // The same for subscriptions: the newest pending one goes, another
    // comes.
    store.delete_show(show).unwrap();
    store
        .quietly(|store| {
            store.conn.execute("DELETE FROM sync_shows", [])?;
            Ok(())
        })
        .unwrap();
    let other = "https://example.com/other.xml";
    add_show(&mut store, other, &[]);

    store.finish_sync(mark, 100, 200, now()).unwrap();
    let [play] = plays(&store).try_into().unwrap();
    assert_eq!(
        (play.guid.as_str(), play.position),
        ("g3", 20),
        "not sent yet"
    );
    assert_eq!(
        store.pending_subscriptions(everything(&store)).unwrap().add,
        [other]
    );
}

#[test]
fn the_change_counter_starts_past_the_changes_already_pending() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    // A library from before migration 007, with changes pending.
    for sql in &super::super::MIGRATIONS[..6] {
        conn.execute_batch(sql).unwrap();
    }
    conn.pragma_update(None, "user_version", 6).unwrap();
    conn.execute_batch(
        "INSERT INTO sync_shows (feed_url, action, seq) VALUES ('a', 'add', 4);
         INSERT INTO sync_episodes
             (feed_url, guid, episode_url, started, position, total, changed_at, seq)
         VALUES ('a', 'g', 'e', 0, 1, 2, 3, 9);",
    )
    .unwrap();
    super::super::migrate(&mut conn).unwrap();
    let counter: (i64, i64) = conn
        .query_row("SELECT shows, episodes FROM sync_seq", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(counter, (4, 9));
}

/// Send everything pending, dated no earlier than `at`, as a sync would,
/// and finish it with `at - 1` as the next `since`.
fn push_all(store: &Store, at: i64) -> Vec<EpisodeAction> {
    let mark = everything(store);
    let sent: Vec<_> = plays(store).iter().map(|p| p.action(at)).collect();
    store.record_sent(mark, &sent).unwrap();
    store.finish_sync(mark, at - 1, at - 1, now()).unwrap();
    sent
}

#[test]
fn the_echo_of_a_played_mark_does_not_undo_marking_unplayed() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_played(id, true, now()).unwrap();
    let [sent] = push_all(&store, Timestamp::now().as_second())
        .try_into()
        .unwrap();
    store.set_played(id, false, now()).unwrap();

    assert_eq!(store.apply_play(&sent).unwrap(), Applied::Echo);
    assert!(!store.episode(id).unwrap().unwrap().state.played);
}

#[test]
fn the_echo_of_a_position_does_not_undo_a_later_one_whatever_the_clocks() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_position(id, Duration::from_secs(100)).unwrap();
    // The server's clock is an hour ahead of this one.
    let ahead = Timestamp::now().as_second() + 3600;
    let [sent] = push_all(&store, ahead).try_into().unwrap();
    store.set_position(id, Duration::from_secs(200)).unwrap();

    assert_eq!(store.apply_play(&sent).unwrap(), Applied::Echo);
    assert_eq!(
        store.episode(id).unwrap().unwrap().state.position,
        Duration::from_secs(200)
    );
    let [play] = plays(&store).try_into().unwrap();
    assert_eq!(play.position, 200, "still to be sent");
}

#[test]
fn what_was_sent_is_forgotten_once_a_since_has_passed_it() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_position(id, Duration::from_secs(100)).unwrap();
    let at = Timestamp::now().as_second();
    let [sent] = push_all(&store, at).try_into().unwrap();
    // The next sync fetches from before it; the one after, from after.
    store
        .finish_sync(everything(&store), at, at, now())
        .unwrap();

    let mut other = sent.clone();
    other.position = Some(150);
    assert_eq!(store.apply_play(&other).unwrap(), Applied::Changed(id));
    assert_eq!(
        store.apply_play(&sent).unwrap(),
        Applied::Changed(id),
        "the same action again, from another device"
    );
}

#[test]
fn a_sync_from_an_earlier_login_leaves_the_next_one_alone() {
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(600))]);
    let id = episode_id(&store, show, "one");
    store.set_position(id, Duration::from_secs(100)).unwrap();
    let mark = store.pending_mark().unwrap();
    let sent: Vec<_> = plays(&store).iter().map(|p| p.action(0)).collect();

    // Log Out and in again, to the same account, while the sync runs.
    store.remove_sync_account().unwrap();
    store
        .set_sync_account(&Url::parse("https://cloud.example.com/").unwrap(), "ada")
        .unwrap();
    store.record_library().unwrap();
    assert!(!store.record_sent(mark, &sent).unwrap(), "not this login's");
    assert!(!store.finish_sync(mark, 100, 200, now()).unwrap());

    let account = store.sync_account().unwrap().unwrap();
    assert!(account.is_first_sync(), "the new login still merges");
    assert_eq!(account.last_synced, None);
    let [play] = plays(&store).try_into().unwrap();
    assert_eq!(play.position, 100, "the library is still to be sent");
    assert_ne!(store.apply_play(&sent[0]).unwrap(), Applied::Echo);
}

#[test]
fn a_sync_after_logging_out_changes_nothing() {
    let store = signed_in();
    let mark = store.pending_mark().unwrap();
    store.remove_sync_account().unwrap();
    assert!(!store.is_signed_in_as(mark).unwrap());
    assert!(!store.finish_sync(mark, 100, 200, now()).unwrap());
}

#[test]
fn a_length_of_zero_counts_as_unknown() {
    // Recorded as it happens.
    let mut store = signed_in();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(0))]);
    let id = episode_id(&store, show, "one");
    store.set_position(id, Duration::from_secs(120)).unwrap();
    store.set_played(id, true, now()).unwrap();
    let [play] = plays(&store).try_into().unwrap();
    assert_eq!((play.position, play.total), (120, 120), "as far as it went");

    // In the first sync's snapshot: marking played starts it over, so the
    // length is the one the player found while it played.
    let mut store = Store::open_in_memory().unwrap();
    let show = add_show(&mut store, FEED, &[episode(Some("g1"), "one", Some(0))]);
    let id = episode_id(&store, show, "one");
    store.learn_duration(id, Duration::from_secs(120)).unwrap();
    store.set_position(id, Duration::from_secs(60)).unwrap();
    store.set_played(id, true, now()).unwrap();
    store
        .set_sync_account(&Url::parse("https://cloud.example.com/").unwrap(), "ada")
        .unwrap();
    store.record_library().unwrap();
    let [play] = plays(&store).try_into().unwrap();
    assert_eq!((play.position, play.total), (120, 120));
}

#[test]
fn syncing_everything_again_makes_the_next_sync_a_first_one() {
    let store = signed_in();
    let mark = store.pending_mark().unwrap();
    store.finish_sync(mark, 100, 200, now()).unwrap();
    assert!(!store.sync_account().unwrap().unwrap().is_first_sync());

    let running = store.pending_mark().unwrap();
    store.reset_sync().unwrap();
    let account = store.sync_account().unwrap().unwrap();
    assert!(account.is_first_sync());
    assert_eq!(
        account.last_synced,
        Some(now()),
        "it still says when it last synced"
    );
    assert!(
        !store.is_signed_in_as(running).unwrap(),
        "a sync running across the reset marks nothing done"
    );
    assert!(!store.finish_sync(running, 300, 400, now()).unwrap());
    assert!(store.sync_account().unwrap().unwrap().is_first_sync());
}

#[test]
fn syncing_everything_again_signed_out_changes_nothing() {
    let store = Store::open_in_memory().unwrap();
    store.reset_sync().unwrap();
    assert!(store.sync_account().unwrap().is_none());
}
