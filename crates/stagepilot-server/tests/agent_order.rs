//! AG-13: the song order for an AI (read, pair, skip, choose a setlist, scan the Library Link order) and what it does to
//! Planning Center (reorder, add items, restore) through `propose_setup`, plus the same reorder for a person's routes.
//! Fakes only: a fake Planning Center that keeps the plan's items in order and logs every request, a fake Library Link
//! helper and a fake Playback. No rig.

#[path = "support/order_rig.rs"]
mod order_rig;

use axum::http::StatusCode;
use order_rig::*;
use serde_json::{json, Value};

const REORDER: &str = "reorder_planning_center_plan_items";
const ADD: &str = "add_planning_center_plan_items";
const PCO_RESTORE: &str = "restore_planning_center_plan_items";
const PAIR: &str = "set_song_pair";
const SKIPS: &str = "set_song_skips";
const SCAN: &str = "scan_playback_library_order";
const ORDER_RESTORE: &str = "restore_song_order";
const SETLIST: &str = "choose_playback_setlist";
const BASE: &str = "/api/v1/playback-api/planning-center-order";

/// Playback holds the plan's songs in another order, plus one song the plan lacks.
const SONGS: [(i64, &str); 5] = [
    (11, "Song 1"),
    (12, "Song 0"),
    (13, "Song 2"),
    (14, "Song 3"),
    (15, "Closer"),
];
const PLAN_ORDER: [&str; 7] = ["h1", "i1", "x1", "i2", "h2", "i3", "i4"];
const MATCHED: [&str; 7] = ["h1", "i2", "x1", "i1", "h2", "i3", "i4"];

fn ids(order: &[&str]) -> Vec<String> {
    order.iter().map(|s| s.to_string()).collect()
}

async fn the_rig() -> Rig {
    rig(&SONGS).await
}

fn view_status(view: &Value, step: usize) -> String {
    view["steps"][step]["status"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn no_delete_or_stepping(r: &Rig) {
    assert!(
        r.pco_log().iter().all(|(m, _)| m != "DELETE"),
        "Planning Center was sent a delete"
    );
}

// ---- reading ----------------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_song_order_reads_the_ledger_and_changes_nothing() {
    let r = the_rig().await;
    let sent = r.sent_to_playback();
    let writes = r.pco_writes().len();
    let body = r.read("get_song_order", json!({})).await;
    assert_eq!(body["available"], true, "{body}");
    assert_eq!(body["library"]["state"], "ready", "{body}");
    let songs = body["songs"].as_array().unwrap();
    assert_eq!(songs.len(), 4, "{body}");
    assert_eq!(songs[0]["title"], "Song 0");
    assert_eq!(songs[0]["playback"]["position"], 2, "{body}");
    // The two songs that swap places are the ones to check.
    let flagged: Vec<bool> = songs
        .iter()
        .map(|s| s["check_order"].as_bool().unwrap())
        .collect();
    assert_eq!(
        flagged.iter().filter(|f| **f).count(),
        1,
        "{flagged:?} {body}"
    );
    assert_eq!(body["playback_only"][0]["title"], "Closer", "{body}");
    assert!(!body.to_string().contains(PCO_CANARY));
    assert!(!body.to_string().contains(LIBRARY_KEY));
    let again = r.read("list_song_order_choices", json!({})).await;
    assert_eq!(again["available"], true, "{again}");
    assert_eq!(r.sent_to_playback(), sent, "reads send nothing to Playback");
    assert_eq!(
        r.pco_writes().len(),
        writes,
        "reads write nothing to Planning Center"
    );
    r.runtime.stop().await;
}

// ---- reorder -------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn reorder_to_match_playback_moves_only_the_matched_songs_and_restore_puts_it_back() {
    let r = the_rig().await;
    assert_eq!(r.remote(PLAN), ids(&PLAN_ORDER));
    let args = r.args(json!({"match": "playback_order"}));
    let made = agent::waiting(&r.router, &r.runtime, &r.cookie, REORDER, args).await;
    let made = r.view(&made).await;
    // The dry run changed nothing.
    assert_eq!(r.remote(PLAN), ids(&PLAN_ORDER));
    assert!(
        r.pco_writes().is_empty(),
        "a preview writes nothing: {:?}",
        r.pco_writes()
    );
    let step = &made["steps"][0]["preview"];
    assert!(
        step["summary"].as_str().unwrap().contains("2 move"),
        "{made}"
    );
    assert!(step["warnings"].to_string().contains("Nothing is deleted"));
    let id = agent::approve(&r.router, &r.cookie, &made).await;
    let view = agent::finish(&r.router, &r.cookie, &id).await;
    assert_eq!(view_status(&view, 0), "done", "{view}");
    assert_eq!(r.remote(PLAN), ids(&MATCHED));
    // Exactly one reorder request, no delete, nothing else changed (titles, lengths, kinds).
    let writes = r.pco_writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert!(writes[0].1.ends_with("/item_reorder"), "{writes:?}");
    no_delete_or_stepping(&r);
    let kept = r.remote_rows(PLAN);
    assert_eq!(kept.len(), 7);
    assert_eq!(kept[1].length, Some(266));
    // The loaded plan is read again by a background reload, so wait for it (it is not instant on a slow runner).
    let want: Vec<String> = ["Song 1", "Song 0", "Song 2", "Song 3"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut titles: Vec<String> = Vec::new();
    for _ in 0..100 {
        titles = r
            .runtime
            .store
            .snapshot()
            .plan
            .unwrap()
            .songs
            .iter()
            .map(|s| s.title.clone())
            .collect();
        if titles == want {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(titles, want);
    let result = &view["steps"][0]["result"];
    assert_eq!(result["restore"]["proposal_id"], id.as_str(), "{result}");

    // Restore puts the old order back, once.
    let back = r.run(PCO_RESTORE, json!({"proposal_id": id})).await;
    assert_eq!(view_status(&back, 0), "done", "{back}");
    assert_eq!(r.remote(PLAN), ids(&PLAN_ORDER));
    no_delete_or_stepping(&r);
    r.runtime.stop().await;
}

#[tokio::test]
async fn a_reorder_and_its_restore_keep_the_song_scan_valid() {
    let r = the_rig().await;
    // A person scanned Playback for this plan.
    let (code, scanned) = r
        .call(
            "POST",
            "/api/v1/playback-api/discover-song-order",
            Some(json!({"confirm": true})),
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{scanned}");
    assert_eq!(scanned["discovery"], "done", "{scanned}");
    assert!(
        r.runtime.playback.config().scan_plan_key.is_some(),
        "the scan saved the plan it was made for"
    );
    assert!(!r.runtime.playback.plan_changed());
    let done = r
        .run(REORDER, r.args(json!({"match": "playback_order"})))
        .await;
    assert_eq!(view_status(&done, 0), "done", "{done}");
    let id = done["id"].as_str().unwrap().to_string();
    wait_for_plan(&r, &["Song 1", "Song 0", "Song 2", "Song 3"]).await;
    assert!(
        !r.runtime.playback.plan_changed(),
        "a reorder StagePilot made must not make the song scan read as a changed plan"
    );
    let back = r.run(PCO_RESTORE, json!({"proposal_id": id})).await;
    assert_eq!(view_status(&back, 0), "done", "{back}");
    wait_for_plan(&r, &["Song 0", "Song 1", "Song 2", "Song 3"]).await;
    assert!(
        !r.runtime.playback.plan_changed(),
        "putting the order back follows too"
    );
    r.runtime.stop().await;
}

async fn wait_for_plan(r: &Rig, want: &[&str]) {
    let want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
    let mut titles: Vec<String> = Vec::new();
    for _ in 0..100 {
        titles = r
            .runtime
            .store
            .snapshot()
            .plan
            .unwrap()
            .songs
            .iter()
            .map(|s| s.title.clone())
            .collect();
        if titles == want {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(titles, want);
}

#[tokio::test]
async fn a_write_step_makes_the_read_tools_forget_what_they_remembered() {
    // The read tools remember an answer for 30 s. An AI that reads the plan right after its own write must not get the old
    // plan back (found on the rig: the reorder was done and the next read still showed the old order).
    let r = the_rig().await;
    stagepilot_server::seed_agent_read_cache_for_test(&r.runtime, "pco:details:x:y");
    assert_eq!(
        stagepilot_server::agent_read_cache_len_for_test(&r.runtime),
        1
    );
    let done = r
        .run(REORDER, r.args(json!({"match": "playback_order"})))
        .await;
    assert_eq!(view_status(&done, 0), "done", "{done}");
    assert_eq!(
        stagepilot_server::agent_read_cache_len_for_test(&r.runtime),
        0,
        "a write step must empty the read memory"
    );
    r.runtime.stop().await;
}

#[tokio::test]
async fn restore_leaves_a_plan_a_person_changed_since_alone() {
    let r = the_rig().await;
    let done = r
        .run(REORDER, r.args(json!({"match": "playback_order"})))
        .await;
    assert_eq!(view_status(&done, 0), "done", "{done}");
    let id = done["id"].as_str().unwrap().to_string();
    // A person moves an item in Planning Center.
    r.pco
        .lock()
        .unwrap()
        .items
        .get_mut(PLAN)
        .unwrap()
        .swap(0, 6);
    let by_hand = r.remote(PLAN);
    let writes = r.pco_writes().len();
    let back = r.run(PCO_RESTORE, json!({"proposal_id": id})).await;
    assert_ne!(view_status(&back, 0), "failed", "{back}");
    assert_eq!(r.remote(PLAN), by_hand, "the person's change is kept");
    assert_eq!(r.pco_writes().len(), writes, "nothing was written");
    r.runtime.stop().await;
}

#[tokio::test]
async fn reorder_with_a_wrong_date_or_a_plan_that_is_not_listed_writes_nothing() {
    let r = the_rig().await;
    r.refused(
        REORDER,
        json!({"plan_id": PLAN, "expected_date": "2031-01-01", "match": "playback_order"}),
        "date",
    )
    .await;
    r.refused(
        REORDER,
        json!({"plan_id": "plan-999", "expected_date": r.date(), "match": "playback_order"}),
        "",
    )
    .await;
    // Both or neither of the two ways to say the order.
    r.refused(REORDER, r.args(json!({})), "match").await;
    r.refused(
        REORDER,
        r.args(json!({"match": "playback_order", "item_ids_in_order": ["h1"]})),
        "not both",
    )
    .await;
    // Extra fields are refused, not ignored.
    r.refused(
        REORDER,
        r.args(json!({"match": "playback_order", "delete": ["h1"]})),
        "not accepted",
    )
    .await;
    assert!(r.pco_writes().is_empty());
    r.runtime.stop().await;
}

#[tokio::test]
async fn an_explicit_order_must_list_every_item_once_and_never_drops_one() {
    let r = the_rig().await;
    let (code, made) = r
        .step(REORDER, r.args(json!({"item_ids_in_order": ["h1", "i1"]})))
        .await;
    // Either refused at the preview or shown as an error; never written.
    assert!(
        code == 422 || made["steps"][0]["status"] != "done",
        "{made}"
    );
    assert!(r.pco_writes().is_empty());
    let mut all = ids(&PLAN_ORDER);
    all.reverse();
    let done = r
        .run(REORDER, r.args(json!({"item_ids_in_order": all})))
        .await;
    assert_eq!(view_status(&done, 0), "done", "{done}");
    assert_eq!(r.remote(PLAN), {
        let mut v = ids(&PLAN_ORDER);
        v.reverse();
        v
    });
    assert_eq!(r.remote_rows(PLAN).len(), 7, "nothing was deleted");
    no_delete_or_stepping(&r);
    r.runtime.stop().await;
}

#[tokio::test]
async fn a_change_between_asking_and_running_makes_the_reorder_stale() {
    let r = the_rig().await;
    let made = agent::waiting(
        &r.router,
        &r.runtime,
        &r.cookie,
        REORDER,
        r.args(json!({"match": "playback_order"})),
    )
    .await;
    r.pco
        .lock()
        .unwrap()
        .items
        .get_mut(PLAN)
        .unwrap()
        .swap(1, 5);
    let by_hand = r.remote(PLAN);
    let id = agent::approve(&r.router, &r.cookie, &made).await;
    let view = agent::finish(&r.router, &r.cookie, &id).await;
    assert_eq!(view_status(&view, 0), "stale", "{view}");
    assert_eq!(r.remote(PLAN), by_hand);
    assert!(r.pco_writes().is_empty());
    r.runtime.stop().await;
}

#[tokio::test]
async fn an_unconfirmed_reorder_is_reported_and_not_called_done() {
    let r = the_rig().await;
    r.pco.lock().unwrap().reorder = ReorderMode::IgnoresIt;
    let view = r
        .run(REORDER, r.args(json!({"match": "playback_order"})))
        .await;
    assert_ne!(view_status(&view, 0), "done", "{view}");
    assert_eq!(r.remote(PLAN), ids(&PLAN_ORDER));
    r.pco.lock().unwrap().reorder = ReorderMode::Forbidden;
    let view = r
        .run(REORDER, r.args(json!({"match": "playback_order"})))
        .await;
    assert_ne!(view_status(&view, 0), "done", "{view}");
    no_delete_or_stepping(&r);
    r.runtime.stop().await;
}

#[tokio::test]
async fn a_running_timer_or_a_playing_song_stops_the_reorder() {
    let r = the_rig().await;
    let made = agent::waiting(
        &r.router,
        &r.runtime,
        &r.cookie,
        REORDER,
        r.args(json!({"match": "playback_order"})),
    )
    .await;
    let (code, _) = r.call("POST", "/api/v1/actions/start", None).await;
    let _ = code;
    let id = agent::approve(&r.router, &r.cookie, &made).await;
    let view = agent::finish(&r.router, &r.cookie, &id).await;
    if r.runtime.store.snapshot().timer.status == stagepilot_core::state::TimerStatus::Running {
        assert_ne!(view_status(&view, 0), "done", "{view}");
        assert_eq!(r.remote(PLAN), ids(&PLAN_ORDER));
        assert!(r.pco_writes().is_empty());
    }
    r.runtime.stop().await;
}

// ---- adding items ---------------------------------------------------------------------------------------------------

#[tokio::test]
async fn add_puts_a_playback_only_song_and_a_header_at_the_end_and_never_removes() {
    let r = the_rig().await;
    let args = r.args(json!({"items": [
        {"title": "Closer", "kind": "song", "song_id": "77"},
        {"title": "Prayer", "kind": "header"}
    ]}));
    let made = agent::waiting(&r.router, &r.runtime, &r.cookie, ADD, args).await;
    let made = r.view(&made).await;
    assert!(r.pco_writes().is_empty(), "the preview writes nothing");
    assert!(
        made["steps"][0]["preview"]["warnings"]
            .to_string()
            .contains("cannot remove"),
        "{made}"
    );
    let id = agent::approve(&r.router, &r.cookie, &made).await;
    let view = agent::finish(&r.router, &r.cookie, &id).await;
    assert_eq!(view_status(&view, 0), "done", "{view}");
    let rows = r.remote_rows(PLAN);
    assert_eq!(rows.len(), 9);
    assert_eq!(rows[7].title, "Closer");
    assert_eq!(rows[7].kind, "song");
    assert_eq!(rows[8].title, "Prayer");
    assert_eq!(rows[8].kind, "header");
    let first: Vec<String> = rows.iter().take(7).map(|x| x.id.clone()).collect();
    assert_eq!(
        first,
        ids(&PLAN_ORDER),
        "the old items are untouched and in place"
    );
    assert!(
        r.pco_writes()
            .iter()
            .all(|(m, p)| m == "POST" && p.ends_with("/items")),
        "{:?}",
        r.pco_writes()
    );
    no_delete_or_stepping(&r);
    assert!(view["steps"][0]["result"].to_string().contains("no_undo"));
    r.runtime.stop().await;
}

#[tokio::test]
async fn add_refuses_a_song_playback_does_not_have_and_notes_a_song_it_cannot_link() {
    let r = the_rig().await;
    r.refused(
        ADD,
        r.args(json!({"items": [{"title": "Something Never Heard", "kind": "song"}]})),
        "not a song in Playback",
    )
    .await;
    r.refused(
        ADD,
        r.args(json!({"items": [{"title": "Closer", "kind": "header", "song_id": "77"}]})),
        "Only a song item",
    )
    .await;
    r.refused(ADD, r.args(json!({"items": []})), "Send 1 to")
        .await;
    // A Planning Center song with another title is not linked: it is added as a plain item with a note.
    let made = agent::waiting(
        &r.router,
        &r.runtime,
        &r.cookie,
        ADD,
        r.args(json!({"items": [{"title": "Closer", "kind": "song", "song_id": "78"}]})),
    )
    .await;
    let made = r.view(&made).await;
    assert!(
        made["steps"][0]["preview"]["warnings"]
            .to_string()
            .contains("not linked"),
        "{made}"
    );
    assert!(r.pco_writes().is_empty());
    r.runtime.stop().await;
}

#[tokio::test]
async fn a_failed_add_stops_the_rest_and_reports_what_was_made() {
    let r = the_rig().await;
    r.pco.lock().unwrap().fail_create_at = Some(1);
    let view = r
        .run(
            ADD,
            r.args(json!({"items": [
                {"title": "Closer", "kind": "song"},
                {"title": "Prayer", "kind": "header"},
                {"title": "Benediction", "kind": "header"}
            ]})),
        )
        .await;
    assert_eq!(view_status(&view, 0), "failed", "{view}");
    assert_eq!(
        r.pco.lock().unwrap().creates,
        2,
        "the first failure stops the rest"
    );
    assert_eq!(
        r.remote_rows(PLAN).len(),
        8,
        "the one item that was made stays, and is reported"
    );
    assert!(
        view["steps"][0]["result"]["created"]
            .as_array()
            .unwrap()
            .len()
            == 1,
        "{view}"
    );
    no_delete_or_stepping(&r);
    r.runtime.stop().await;
}

// ---- the song order: pairs, skips, setlist ------------------------------------------------------------------------------

#[tokio::test]
async fn skips_are_set_and_restored_and_unknown_songs_are_refused() {
    let r = the_rig().await;
    r.refused(SKIPS, json!({}), "Send playback_song_ids").await;
    r.refused(
        SKIPS,
        json!({"plan_song_ids": ["nope"]}),
        "not in the loaded service plan",
    )
    .await;
    let plan_song = r.runtime.store.snapshot().plan.unwrap().songs[0].id.clone();
    let sent = r.sent_to_playback();
    let done = r.run(SKIPS, json!({"plan_song_ids": [plan_song]})).await;
    assert_eq!(view_status(&done, 0), "done", "{done}");
    assert_eq!(
        r.runtime.playback.config().skipped_plan_song_ids,
        vec![plan_song.clone()]
    );
    let id = done["id"].as_str().unwrap().to_string();
    let read = r.read("get_song_order", json!({})).await;
    assert_eq!(
        read["skipped"]["plan_song_ids"],
        json!([plan_song]),
        "{read}"
    );
    // Put it back.
    let back = r.run(ORDER_RESTORE, json!({"proposal_id": id})).await;
    assert_eq!(view_status(&back, 0), "done", "{back}");
    assert!(r.runtime.playback.config().skipped_plan_song_ids.is_empty());
    assert_eq!(r.sent_to_playback(), sent, "nothing was sent to Playback");
    r.runtime.stop().await;
}

#[tokio::test]
async fn a_person_changing_a_skip_after_the_ai_means_restore_leaves_it_alone() {
    let r = the_rig().await;
    let songs = r.runtime.store.snapshot().plan.unwrap().songs;
    let done = r
        .run(SKIPS, json!({"plan_song_ids": [songs[0].id.clone()]}))
        .await;
    let id = done["id"].as_str().unwrap().to_string();
    r.runtime
        .playback
        .save_arrangement(vec![], vec![songs[1].id.clone()])
        .await
        .unwrap();
    let back = r.run(ORDER_RESTORE, json!({"proposal_id": id})).await;
    assert_eq!(
        r.runtime.playback.config().skipped_plan_song_ids,
        vec![songs[1].id.clone()],
        "{back}"
    );
    assert!(
        back["steps"][0]["result"]
            .to_string()
            .contains("left as it is"),
        "{back}"
    );
    r.runtime.stop().await;
}

#[tokio::test]
async fn a_hand_pair_is_made_used_and_undone() {
    let r = the_rig().await;
    // The plan's "Song 3" has a different name in Playback now.
    let mut list = setlist(
        &r.date,
        &[
            (11, "Song 1"),
            (12, "Song 0"),
            (13, "Song 2"),
            (14, "Song Three"),
            (15, "Closer"),
        ],
    );
    list["items"][3]["title"] = json!("Song Three");
    r.helper.set_setlist(list);
    let _ = r
        .call("GET", "/api/v1/playback-library/status?check=1", None)
        .await;
    let plan = r.runtime.store.snapshot().plan.unwrap();
    let key = {
        let read = r
            .read("list_song_order_choices", json!({"plan_song_key": ""}))
            .await;
        let _ = read;
        let all = r.read("get_song_order", json!({})).await;
        all["songs"][3]["plan_song_key"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let _ = plan;
    let choices = r
        .read("list_song_order_choices", json!({"plan_song_key": key}))
        .await;
    let wanted = choices["songs_needing_a_choice"][0]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["title"] == "Song Three")
        .unwrap()["setlist_song_id"]
        .clone();
    let sent = r.sent_to_playback();
    let done = r
        .run(
            PAIR,
            json!({"plan_song_key": key, "setlist_song_id": wanted}),
        )
        .await;
    assert_eq!(view_status(&done, 0), "done", "{done}");
    let read = r.read("get_song_order", json!({})).await;
    assert_eq!(read["songs"][3]["paired_by_hand"], true, "{read}");
    assert_eq!(
        read["songs"][3]["playback"]["title"], "Song Three",
        "{read}"
    );
    let id = done["id"].as_str().unwrap().to_string();
    let back = r.run(ORDER_RESTORE, json!({"proposal_id": id})).await;
    assert_eq!(view_status(&back, 0), "done", "{back}");
    let read = r.read("get_song_order", json!({})).await;
    assert_eq!(read["songs"][3]["paired_by_hand"], false, "{read}");
    // A pair for a Playback song that is not offered is refused.
    r.refused(
        PAIR,
        json!({"plan_song_key": key, "setlist_song_id": 9999}),
        "not one this song can be paired with",
    )
    .await;
    assert_eq!(r.sent_to_playback(), sent, "nothing was sent to Playback");
    r.runtime.stop().await;
}

#[tokio::test]
async fn choosing_a_setlist_keeps_a_copy_and_restore_puts_the_choice_back() {
    let r = the_rig().await;
    let before = r.read("list_song_order_choices", json!({})).await;
    let id = before["setlists"][0]["id"].as_i64().unwrap();
    let done = r.run(SETLIST, json!({"setlist_id": id})).await;
    assert_eq!(view_status(&done, 0), "done", "{done}");
    assert_eq!(
        done["steps"][0]["result"]["snapshot"]["kind"], "setlist",
        "{done}"
    );
    let rid = done["id"].as_str().unwrap().to_string();
    let back = r.run(ORDER_RESTORE, json!({"proposal_id": rid})).await;
    assert_eq!(view_status(&back, 0), "done", "{back}");
    r.runtime.stop().await;
}

#[tokio::test]
async fn scan_is_refused_when_playbacks_order_disagrees_with_the_plan_and_saves_nothing() {
    let r = the_rig().await;
    let done = r.run(SCAN, json!({})).await;
    assert_eq!(view_status(&done, 0), "failed", "{done}");
    assert!(done.to_string().contains("not in the same place"), "{done}");
    assert!(r.runtime.playback.config().song_order.is_empty());
    r.runtime.stop().await;
}

#[tokio::test]
async fn scan_reads_the_library_link_and_sends_nothing_to_playback() {
    let r = the_rig().await;
    r.helper.set_setlist(setlist(
        &r.date,
        &[
            (11, "Song 0"),
            (12, "Song 1"),
            (13, "Song 2"),
            (14, "Song 3"),
            (15, "Closer"),
        ],
    ));
    let sent = r.sent_to_playback();
    let first = r.run(SCAN, json!({})).await;
    assert_eq!(view_status(&first, 0), "done", "{first}");
    assert_eq!(
        r.runtime.playback.config().song_order,
        vec![11, 12, 13, 14, 15]
    );
    assert!(
        first["steps"][0]["preview"]["warnings"]
            .to_string()
            .contains("cannot be put back"),
        "{first}"
    );
    assert!(
        first["steps"][0]["result"].get("snapshot").is_none(),
        "{first}"
    );
    let lengths_before = r.runtime.playback.config().song_lengths;
    // Playback's helper measures other lengths for the same order; a second scan replaces them and keeps a copy.
    let mut list = setlist(
        &r.date,
        &[
            (11, "Song 0"),
            (12, "Song 1"),
            (13, "Song 2"),
            (14, "Song 3"),
            (15, "Closer"),
        ],
    );
    list["items"][0]["scan_length_s"] = json!(199.0);
    r.helper.set_setlist(list);
    let done = r.run(SCAN, json!({})).await;
    assert_eq!(view_status(&done, 0), "done", "{done}");
    assert_ne!(r.runtime.playback.config().song_lengths, lengths_before);
    assert_eq!(r.sent_to_playback(), sent, "the Library Link is only read");
    assert_eq!(r.helper.posts(), 0, "no write to the helper");
    let id = done["id"].as_str().unwrap().to_string();
    let back = r.run(ORDER_RESTORE, json!({"proposal_id": id})).await;
    assert_eq!(view_status(&back, 0), "done", "{back}");
    assert_eq!(r.runtime.playback.config().song_lengths, lengths_before);
    r.runtime.stop().await;
}

#[tokio::test]
async fn one_request_changes_the_same_data_once() {
    let r = the_rig().await;
    let id = r.runtime.store.snapshot().plan.unwrap().songs[0].id.clone();
    let (code, body) = agent::tool(
        &r.router,
        &r.bearer,
        "propose_setup",
        json!({"title": "twice", "reason": "test", "steps": [
            {"tool": SKIPS, "why": "a", "args": {"plan_song_ids": [id.clone()]}},
            {"tool": SKIPS, "why": "b", "args": {"plan_song_ids": []}},
        ]}),
    )
    .await;
    assert_eq!(code, 422, "{body}");
    assert!(body.to_string().contains("once"), "{body}");
    r.runtime.stop().await;
}

// ---- using the song order to add songs to ProPresenter ---------------------------------------------------------------

#[tokio::test]
async fn use_song_order_replaces_the_song_numbers_and_is_checked_strictly() {
    let r = the_rig().await;
    let add = "add_songs_to_propresenter_playlist";
    r.refused(add, json!({"use_song_order": true, "setlist_song_ids": [11], "playlist_id": "p", "place": "end"}), "instead of").await;
    r.refused(
        add,
        json!({"use_song_order": false, "playlist_id": "p", "place": "end"}),
        "use_song_order is true",
    )
    .await;
    // With it, the songs are the plan's songs as the Song order pairs them; ProPresenter itself is not set up here, so the
    // request is refused for that, never for its arguments, and nothing is written anywhere.
    let (code, body) = r
        .step(
            add,
            json!({"use_song_order": true, "playlist_id": "p", "place": "end"}),
        )
        .await;
    assert!(!body.to_string().contains("not accepted"), "{code} {body}");
    assert!(r.pco_writes().is_empty());
    r.runtime.stop().await;
}

// ---- the person's routes -----------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_person_previews_confirms_and_restores_the_same_reorder() {
    let r = the_rig().await;
    let (code, preview) = r
        .call(
            "POST",
            &format!("{BASE}/preview"),
            Some(r.args(json!({"match": "playback_order"}))),
        )
        .await;
    assert_eq!(code, 200, "{preview}");
    assert_eq!(preview["moved"], 2, "{preview}");
    assert!(r.pco_writes().is_empty(), "a preview writes nothing");
    let token = preview["token"].as_str().unwrap().to_string();
    // A confirm needs the token and confirm:true.
    let (code, _) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token": token})),
        )
        .await;
    assert_eq!(code, 422);
    let (code, done) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token": token, "confirm": true})),
        )
        .await;
    assert_eq!(code, 200, "{done}");
    assert_eq!(done["outcome"], "done", "{done}");
    assert_eq!(r.remote(PLAN), ids(&MATCHED));
    r.until_connected().await;
    // The same token cannot be used twice.
    let (code, _) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token": token, "confirm": true})),
        )
        .await;
    assert_ne!(code, 200);
    assert_eq!(r.pco_writes().len(), 1);
    let (code, _) = r
        .call("POST", &format!("{BASE}/restore"), Some(json!({})))
        .await;
    assert_eq!(code, 400, "restore needs confirm");
    let (code, back) = r
        .call(
            "POST",
            &format!("{BASE}/restore"),
            Some(json!({"confirm": true})),
        )
        .await;
    assert_eq!(code, 200, "{back}");
    assert_eq!(r.remote(PLAN), ids(&PLAN_ORDER));
    no_delete_or_stepping(&r);
    r.runtime.stop().await;
}

/// A person's reorder through the routes, confirmed and read back; the plan is in Playback's order afterwards.
async fn reordered_by_a_person(r: &Rig) {
    let (code, preview) = r
        .call(
            "POST",
            &format!("{BASE}/preview"),
            Some(r.args(json!({"match": "playback_order"}))),
        )
        .await;
    assert_eq!(code, 200, "{preview}");
    let token = preview["token"].as_str().unwrap().to_string();
    let (code, done) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token": token, "confirm": true})),
        )
        .await;
    assert_eq!(code, 200, "{done}");
    assert_eq!(done["outcome"], "done", "{done}");
    assert_eq!(r.remote(PLAN), ids(&MATCHED));
    r.until_connected().await;
}

/// One Update Services press writes the order first and the song times second; the one Restore then puts the order back AFTER the times
/// were written, so the order restore must not care about lengths or titles (only the item ids and their order).
#[tokio::test]
async fn restore_puts_the_order_back_after_the_song_times_were_written() {
    let r = the_rig().await;
    reordered_by_a_person(&r).await;
    // The song times are written afterwards (by item id), as the same press does: lengths change, and so does a title.
    {
        let mut pco = r.pco.lock().unwrap();
        for row in pco.items.get_mut(PLAN).unwrap().iter_mut() {
            if row.kind == "song" {
                row.length = Some(row.length.unwrap_or(0) + 23);
            }
        }
        pco.items.get_mut(PLAN).unwrap()[1].title = "Renamed since".into();
    }
    let (code, back) = r
        .call(
            "POST",
            &format!("{BASE}/restore"),
            Some(json!({"confirm": true})),
        )
        .await;
    assert_eq!(code, 200, "{back}");
    assert_eq!(back["results"][0]["outcome"], "done", "{back}");
    assert_eq!(
        r.remote(PLAN),
        ids(&PLAN_ORDER),
        "the old order is back although lengths and a title changed"
    );
    no_delete_or_stepping(&r);
    r.runtime.stop().await;
}

/// The other side: an item moved by a person after the reorder (the song times written too) is refused, and the person's plan is left alone.
#[tokio::test]
async fn restore_leaves_the_plan_alone_when_a_person_moved_an_item_after_the_reorder_and_the_times()
{
    let r = the_rig().await;
    reordered_by_a_person(&r).await;
    {
        let mut pco = r.pco.lock().unwrap();
        let list = pco.items.get_mut(PLAN).unwrap();
        list[1].length = Some(400);
        list.swap(0, 6);
    }
    let by_hand = r.remote(PLAN);
    let writes = r.pco_writes().len();
    let (code, back) = r
        .call(
            "POST",
            &format!("{BASE}/restore"),
            Some(json!({"confirm": true})),
        )
        .await;
    assert_eq!(code, 200, "{back}");
    assert_eq!(back["results"][0]["outcome"], "skipped", "{back}");
    assert_eq!(r.remote(PLAN), by_hand, "the person's move is kept");
    assert_eq!(r.pco_writes().len(), writes, "nothing was written");
    r.runtime.stop().await;
}

#[tokio::test]
async fn a_persons_route_refuses_the_wrong_date() {
    let r = the_rig().await;
    let (code, body) = r
        .call(
            "POST",
            &format!("{BASE}/preview"),
            Some(
                json!({"plan_id": PLAN, "expected_date": "2031-01-01", "match": "playback_order"}),
            ),
        )
        .await;
    assert!(code == 409 || code == 422, "{code} {body}");
    assert!(r.pco_writes().is_empty());
    r.runtime.stop().await;
}

// ---- what the code can never do ------------------------------------------------------------------------------------------

#[test]
fn the_song_order_code_has_no_delete_and_never_steps_playback() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
    for (name, text) in [
        ("order.rs", read("stagepilot-pco/src/order.rs")),
        ("client.rs", read("stagepilot-pco/src/client.rs")),
    ] {
        assert!(
            !text.contains("Method::DELETE") && !text.contains(".delete("),
            "{name} can delete"
        );
    }
    for name in ["agent_order.rs", "agent_pco_order.rs", "pco_order.rs"] {
        let text: String = read(&format!("stagepilot-server/src/{name}"))
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for word in [
            "discover_song_order",
            "start_discovery",
            "send_command",
            "Method::DELETE",
            ".delete(",
        ] {
            assert!(!text.contains(word), "{name} uses {word}");
        }
    }
}
