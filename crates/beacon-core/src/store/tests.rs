// SPDX-License-Identifier: GPL-3.0-or-later

use jiff::Timestamp;

use super::*;
use crate::model::{EpisodeChange, EpisodeInfo};

fn now() -> Timestamp {
    "2026-10-28T12:00:00Z".parse::<jiff::Timestamp>().unwrap()
}

fn episode(guid: &str, title: &str, day: i8) -> ParsedEpisode {
    ParsedEpisode {
        info: EpisodeInfo {
            guid: guid.into(),
            title: title.into(),
            published: Some(
                jiff::civil::date(2026, 10, day)
                    .at(8, 0, 0, 0)
                    .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                    .unwrap()
                    .timestamp(),
            ),
            ..Default::default()
        },
        chapters: Vec::new(),
    }
}

fn store_with_show() -> (Store, ShowId) {
    let store = Store::open_in_memory().unwrap();
    let url = Url::parse("https://example.com/feed.xml").unwrap();
    let info = ShowInfo {
        title: "Rooted".into(),
        ..Default::default()
    };
    let id = store.insert_show(&url, &info, now()).unwrap();
    (store, id)
}

fn version(conn: &Connection) -> u32 {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

#[test]
fn a_library_gets_the_changes_it_has_not_had() {
    let mut conn = Connection::open_in_memory().unwrap();
    // As a library made before the second change.
    conn.execute_batch(MIGRATIONS[0]).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    migrate(&mut conn).unwrap();
    assert_eq!(version(&conn) as usize, MIGRATIONS.len());
    // Applying again changes nothing.
    migrate(&mut conn).unwrap();
    assert_eq!(version(&conn) as usize, MIGRATIONS.len());
}

#[test]
fn a_library_from_a_newer_beacon_is_left_alone() {
    let mut conn = Connection::open_in_memory().unwrap();
    let newer = MIGRATIONS.len() as u32 + 1;
    conn.pragma_update(None, "user_version", newer).unwrap();
    assert!(matches!(
        migrate(&mut conn),
        Err(StoreError::TooNew { applied, known })
            if applied == newer && known as usize == MIGRATIONS.len()
    ));
}

#[test]
fn sync_adds_then_updates_without_touching_state() {
    let (mut store, show) = store_with_show();
    let first = [episode("a", "A", 1), episode("b", "B", 2)];
    assert_eq!(
        store.sync_episodes(show, &first, now()).unwrap(),
        SyncStats {
            added: 2,
            updated: 0
        }
    );

    store
        .conn
        .execute(
            "UPDATE episodes SET played = 1, favorite = 1 WHERE guid = 'a'",
            [],
        )
        .unwrap();

    let second = [
        episode("a", "A, renamed", 1),
        episode("b", "B", 2),
        episode("c", "C", 3),
    ];
    assert_eq!(
        store.sync_episodes(show, &second, now()).unwrap(),
        SyncStats {
            added: 1,
            updated: 1
        }
    );

    let episodes = store.episodes(show).unwrap();
    let titles: Vec<_> = episodes.iter().map(|e| e.info.title.as_str()).collect();
    assert_eq!(titles, ["C", "B", "A, renamed"]);
    let a = &episodes[2];
    assert!(a.state.played && a.state.favorite);
}

#[test]
fn mark_seen_except_newest_leaves_one_dot() {
    let (mut store, show) = store_with_show();
    let eps = [
        episode("a", "A", 1),
        episode("c", "C", 3),
        episode("b", "B", 2),
    ];
    store.sync_episodes(show, &eps, now()).unwrap();
    store.mark_seen_except_newest(show).unwrap();
    let unseen: Vec<_> = store
        .episodes(show)
        .unwrap()
        .into_iter()
        .filter(|e| !e.state.seen)
        .map(|e| e.info.guid)
        .collect();
    assert_eq!(unseen, ["c"]);
}

/// AntennaPod keeps the length its player finds too: it is what sync
/// sends as the length, and what rows show, when the feed gives none.
#[test]
fn a_length_the_player_found_fills_one_the_feed_lacks() {
    let (mut store, show) = store_with_show();
    let feed = [episode("a", "A", 1)];
    store.sync_episodes(show, &feed, now()).unwrap();
    let id = store.episodes(show).unwrap()[0].id;
    let length = |store: &Store| store.episode(id).unwrap().unwrap().info.duration;
    assert_eq!(length(&store), None);

    store.learn_duration(id, Duration::from_secs(1800)).unwrap();
    assert_eq!(length(&store), Some(Duration::from_secs(1800)));
    // A refresh of a feed that still gives none keeps it, and is no update.
    let stats = store.sync_episodes(show, &feed, now()).unwrap();
    assert_eq!(stats.updated, 0);
    assert_eq!(length(&store), Some(Duration::from_secs(1800)));

    // The feed's own length wins, and the player's does not replace it.
    let mut timed = episode("a", "A", 1);
    timed.info.duration = Some(Duration::from_secs(3000));
    store.sync_episodes(show, &[timed], now()).unwrap();
    store.learn_duration(id, Duration::from_secs(1700)).unwrap();
    assert_eq!(length(&store), Some(Duration::from_secs(3000)));
}

#[test]
fn chapters_are_replaced_on_sync() {
    let (mut store, show) = store_with_show();
    let mut ep = episode("a", "A", 1);
    ep.chapters = vec![Chapter {
        start: Duration::from_secs(0),
        title: "Cold open".into(),
        url: None,
        image_url: None,
    }];
    store
        .sync_episodes(show, std::slice::from_ref(&ep), now())
        .unwrap();
    ep.chapters.push(Chapter {
        start: Duration::from_secs(192),
        title: "Why quiet is hard to protect".into(),
        url: None,
        image_url: None,
    });
    store.sync_episodes(show, &[ep], now()).unwrap();
    let id = store.episodes(show).unwrap()[0].id;
    let titles: Vec<_> = store
        .chapters(id)
        .unwrap()
        .into_iter()
        .map(|c| c.title)
        .collect();
    assert_eq!(titles, ["Cold open", "Why quiet is hard to protect"]);
}

#[test]
fn unchanged_chapters_are_not_written_again() {
    let (mut store, show) = store_with_show();
    let mut ep = episode("a", "A", 1);
    ep.chapters = vec![Chapter {
        // Kept to the millisecond: the rest does not count as a change.
        start: Duration::from_micros(1_500_400),
        title: "Cold open".into(),
        url: None,
        image_url: None,
    }];
    let episodes = std::slice::from_ref(&ep);
    store.sync_episodes(show, episodes, now()).unwrap();
    let before = store.conn.total_changes();
    store.sync_episodes(show, episodes, now()).unwrap();
    assert_eq!(store.conn.total_changes(), before);
}

#[test]
fn full_text_search_follows_updates() {
    let (mut store, show) = store_with_show();
    store
        .sync_episodes(show, &[episode("a", "A dish in the desert", 1)], now())
        .unwrap();
    assert_eq!(store.search_episodes("desert").unwrap().len(), 1);
    store
        .sync_episodes(show, &[episode("a", "Listening to silence", 1)], now())
        .unwrap();
    assert!(store.search_episodes("desert").unwrap().is_empty());
    assert_eq!(store.search_episodes("silen").unwrap().len(), 1);
    assert!(store.search_episodes("\"unbalanced").unwrap().is_empty());
}

#[test]
fn search_matches_every_word_anywhere_in_the_text() {
    let (mut store, show) = store_with_show();
    store
        .sync_episodes(
            show,
            &[
                episode("a", "Riddles in the dark", 1),
                episode("b", "The dark side of riddles", 2),
                episode("c", "Only riddles", 3),
            ],
            now(),
        )
        .unwrap();
    // Every word, in any order, each as a prefix.
    assert_eq!(store.search_episodes("dark riddle").unwrap().len(), 2);
    assert_eq!(store.search_episodes("  RIDDLE  ").unwrap().len(), 3);
    assert!(store.search_episodes("   ").unwrap().is_empty());
    assert!(store.search_episodes("riddle (\"* OR").unwrap().is_empty());

    let other = store
        .insert_show(
            &Url::parse("https://example.com/other.xml").unwrap(),
            &ShowInfo {
                title: "Other Riddles".into(),
                author: Some("Dark Matter Media".into()),
                ..Default::default()
            },
            now(),
        )
        .unwrap();
    store
        .sync_episodes(other, &[episode("d", "More riddles", 4)], now())
        .unwrap();
    assert_eq!(store.search_episodes("riddles").unwrap().len(), 4);
    assert_eq!(
        store.search_show_episodes(show, "riddles").unwrap().len(),
        3
    );
    assert_eq!(
        store.search_show_episodes(other, "riddles").unwrap().len(),
        1
    );
    // Shows by title or author, the title's match first.
    assert_eq!(store.search_shows("dark").unwrap(), [other]);
    assert_eq!(store.search_shows("root").unwrap(), [show]);
    assert!(store.search_shows("silence").unwrap().is_empty());
}

#[test]
fn deleting_a_show_removes_its_episodes() {
    let (mut store, show) = store_with_show();
    store
        .sync_episodes(show, &[episode("a", "A", 1)], now())
        .unwrap();
    store.conn.execute("DELETE FROM shows", []).unwrap();
    let count: i64 = store
        .conn
        .query_row("SELECT count(*) FROM episodes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn requeuing_skips_episodes_gone_since_and_keeps_the_order() {
    let (mut store, show) = store_with_show();
    store
        .sync_episodes(
            show,
            &[
                episode("a", "A", 1),
                episode("b", "B", 2),
                episode("c", "C", 3),
            ],
            now(),
        )
        .unwrap();
    let ids: Vec<EpisodeId> = store.episodes(show).unwrap().iter().map(|e| e.id).collect();
    let gone = EpisodeId(ids.iter().map(|id| id.0).max().unwrap() + 1);
    store.requeue(&[ids[2], gone, ids[0], ids[1]]).unwrap();
    assert_eq!(store.queue().unwrap(), [ids[2], ids[0], ids[1]]);
}

#[test]
fn positions_are_saved_and_a_finished_episode_starts_over() {
    let (mut store, show) = store_with_show();
    store
        .sync_episodes(show, &[episode("a", "A", 1)], now())
        .unwrap();
    let id = store.episodes(show).unwrap()[0].id;
    store.enqueue(id).unwrap();

    store
        .set_position(id, std::time::Duration::from_millis(754_900))
        .unwrap();
    let state = store.episode(id).unwrap().unwrap().state;
    assert_eq!(state.position, std::time::Duration::from_secs(754));
    assert!(state.is_partly_played());

    store.finish(id, now()).unwrap();
    let state = store.episode(id).unwrap().unwrap().state;
    assert!(state.played);
    assert_eq!(state.position, std::time::Duration::ZERO);
    // Finishing is not dequeuing: moving on is the player's job.
    assert_eq!(store.queue().unwrap(), [id]);

    // Heard again to its end: it was played when first finished.
    let later = now() + jiff::SignedDuration::from_hours(24);
    store.set_position(id, Duration::from_secs(60)).unwrap();
    store.finish(id, later).unwrap();
    let state = store.episode(id).unwrap().unwrap().state;
    assert_eq!(state.played_at, Some(now()));
    assert_eq!(state.position, Duration::ZERO);
}

/// Marked played part way: heard again later, it starts at the beginning.
#[test]
fn marking_played_starts_an_episode_over() {
    let (mut store, show) = store_with_show();
    store
        .sync_episodes(show, &[episode("a", "A", 1), episode("b", "B", 2)], now())
        .unwrap();
    let ids: Vec<_> = store.episodes(show).unwrap().iter().map(|e| e.id).collect();
    for id in &ids {
        store.set_position(*id, Duration::from_secs(90)).unwrap();
    }
    store.set_played(ids[0], true, now()).unwrap();
    store.mark_all_played(show, now()).unwrap();
    for id in &ids {
        let state = store.episode(*id).unwrap().unwrap().state;
        assert!(state.played);
        assert_eq!(state.position, Duration::ZERO);
    }
}

#[test]
fn marking_a_show_unplayed_starts_it_over_and_keeps_the_queue() {
    let (mut store, show) = store_with_show();
    store
        .sync_episodes(show, &[episode("a", "A", 1), episode("b", "B", 2)], now())
        .unwrap();
    let ids: Vec<_> = store.episodes(show).unwrap().iter().map(|e| e.id).collect();
    store.mark_seen(ids[0]).unwrap();
    store.enqueue(ids[1]).unwrap();
    store.mark_all_played(show, now()).unwrap();
    store
        .set_position(ids[0], std::time::Duration::from_secs(90))
        .unwrap();

    assert_eq!(store.mark_all_unplayed(show).unwrap(), 2);
    for id in &ids {
        let state = store.episode(*id).unwrap().unwrap().state;
        assert!(!state.played && state.played_at.is_none());
        assert_eq!(state.position, std::time::Duration::ZERO);
    }
    // The seen episode keeps no dot; the queue is untouched.
    assert!(!store.episode(ids[0]).unwrap().unwrap().state.is_new());
    assert_eq!(store.queue().unwrap(), [ids[1]]);
}

#[test]
fn a_change_applies_to_every_episode_chosen() {
    let (mut store, show) = store_with_show();
    store
        .sync_episodes(
            show,
            &[
                episode("a", "A", 1),
                episode("b", "B", 2),
                episode("c", "C", 3),
            ],
            now(),
        )
        .unwrap();
    let ids: Vec<_> = store.episodes(show).unwrap().iter().map(|e| e.id).collect();
    store.enqueue(ids[2]).unwrap();

    // Queued in the order chosen, after what was queued; one already
    // queued keeps its place.
    let chosen = [ids[1], ids[2], ids[0]];
    store
        .change_episodes(&chosen, EpisodeChange::Queued(true), now())
        .unwrap();
    assert_eq!(store.queue().unwrap(), [ids[2], ids[1], ids[0]]);

    store
        .change_episodes(&ids[..2], EpisodeChange::Played(true), now())
        .unwrap();
    store
        .change_episodes(&ids[1..], EpisodeChange::Favorite(true), now())
        .unwrap();
    let states: Vec<_> = ids
        .iter()
        .map(|id| store.episode(*id).unwrap().unwrap().state)
        .collect();
    assert_eq!(
        states
            .iter()
            .map(|s| (s.played, s.favorite))
            .collect::<Vec<_>>(),
        [(true, false), (true, true), (false, true)]
    );
    // Marking played never touches the queue.
    assert_eq!(store.queue().unwrap().len(), 3);

    store
        .change_episodes(&ids, EpisodeChange::Queued(false), now())
        .unwrap();
    assert!(store.queue().unwrap().is_empty());
}

/// How SQLite would run `sql`, as `EXPLAIN QUERY PLAN` words it.
fn plan(store: &Store, sql: &str) -> String {
    let mut stmt = store
        .conn
        .prepare(&format!("EXPLAIN QUERY PLAN {}", sql.replace("?1", "1")))
        .unwrap();
    let steps: Vec<String> = stmt
        .query_map([], |row| row.get(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    steps.join("; ")
}

#[test]
fn the_views_read_only_their_own_episodes() {
    // Each of these runs after every change to an episode; none may read
    // the whole library to find its few.
    let (store, _) = store_with_show();
    for (sql, index) in [
        (views::counts_sql(), "episodes_new"),
        (views::new_counts_sql(), "episodes_new"),
        (episodes_sql(views::FAVORITE), "episodes_favorite"),
        (episodes_sql(views::DOWNLOADED), "episodes_downloaded"),
        (episodes_sql("show_id = ?1"), "episodes_by_show"),
        (episodes_sql("published_at >= ?1"), "episodes_by_date"),
    ] {
        let plan = plan(&store, &sql);
        assert!(plan.contains(index), "{sql}: {plan}");
        assert!(
            !plan.contains("SCAN episodes") || plan.contains("USING"),
            "{sql}: {plan}"
        );
        assert!(!plan.contains("TEMP B-TREE FOR ORDER"), "{sql}: {plan}");
    }
}

#[test]
fn a_feed_keeps_what_identifies_its_stored_copy() {
    let (store, id) = store_with_show();
    assert_eq!(store.feed_validators(id).unwrap(), Validators::default());
    let validators = Validators {
        etag: Some("\"abc\"".into()),
        last_modified: Some("Wed, 28 Oct 2026 08:00:00 GMT".into()),
    };
    store.set_feed_validators(id, &validators).unwrap();
    assert_eq!(store.feed_validators(id).unwrap(), validators);
    // Refreshing the show's details leaves them alone.
    store.update_show(id, &ShowInfo::default(), now()).unwrap();
    assert_eq!(store.feed_validators(id).unwrap(), validators);
}

#[test]
fn a_stored_zero_duration_reads_as_unknown() {
    let (mut store, show) = store_with_show();
    store
        .sync_episodes(show, &[episode("a", "A", 1)], now())
        .unwrap();
    // As saved before a zero length was read as unknown.
    store
        .conn
        .execute("UPDATE episodes SET duration_secs = 0", [])
        .unwrap();
    assert_eq!(store.episodes(show).unwrap()[0].info.duration, None);
}
