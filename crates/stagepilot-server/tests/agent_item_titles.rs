//! AG-21: change the song names in Planning Center to match Playback, for a person (the Update Services window's
//! routes `/api/v1/playback-api/planning-center-titles/*`) and for an AI (`update_planning_center_item_titles`): the same
//! core. Fakes only: a fake Planning Center that keeps every item and records every request (and can be told to keep the
//! old title the way a song item's own name may be kept), a fake Library Link helper, a fake Playback. No rig.

#[path = "support/order_rig.rs"]
mod order_rig;

use order_rig::*;
use serde_json::{json, Value};
use std::time::Duration;

const TITLES: &str = "update_planning_center_item_titles";
const RESTORE: &str = "restore_planning_center_plan_items";
const REORDER: &str = "reorder_planning_center_plan_items";
const BASE: &str = "/api/v1/playback-api/planning-center-titles";
const ORDER_BASE: &str = "/api/v1/playback-api/planning-center-order";

/// Playback's names. i1 is the same, i2 and i3 differ by a bracket and a "feat." tail (a close pair), i4 differs only by
/// punctuation (the same name), and "Closer" is a song the plan lacks.
const SONGS: [(i64, &str); 5] = [
    (11, "Song 1 (Acoustic)"),
    (12, "Song 0"),
    (13, "Song 2 feat. Guest"),
    (14, "Song 3!"),
    (15, "Closer"),
];

async fn the_rig() -> Rig {
    rig(&SONGS).await
}

fn item(r: &Rig, id: &str) -> Row {
    r.remote_rows(PLAN)
        .into_iter()
        .find(|x| x.id == id)
        .unwrap_or_else(|| panic!("no item {id}"))
}

fn edit(r: &Rig, id: &str, change: impl FnOnce(&mut Row)) {
    let mut s = r.pco.lock().unwrap();
    let row = s
        .items
        .get_mut(PLAN)
        .unwrap()
        .iter_mut()
        .find(|x| x.id == id)
        .unwrap();
    change(row);
}

/// The fields of every item PATCH the fake Planning Center saw, in order.
fn patched_fields(r: &Rig) -> Vec<Vec<String>> {
    r.pco
        .lock()
        .unwrap()
        .posts
        .iter()
        .filter(|(p, _)| !p.ends_with("/items") && !p.ends_with("item_reorder"))
        .map(|(_, b)| {
            let mut names: Vec<String> = b["data"]["attributes"]
                .as_object()
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            names.sort();
            names
        })
        .collect()
}

fn only_title_patches(r: &Rig, expected: usize) {
    assert_eq!(
        patched_fields(r),
        vec![vec!["title".to_string()]; expected],
        "{:?}",
        r.pco_writes()
    );
    for (method, path) in r.pco_writes() {
        assert!(
            method == "PATCH" && path.contains("/plans/") && path.contains("/items/"),
            "unexpected Planning Center write: {method} {path}"
        );
        assert!(!path.contains("/songs/") && !path.contains("/arrangements"));
    }
    assert!(r.pco_log().iter().all(|(m, _)| m != "DELETE"));
}

async fn titles(r: &Rig, what: &str, body: Value) -> (u16, Value) {
    let (code, body) = r.call("POST", &format!("{BASE}/{what}"), Some(body)).await;
    (code.as_u16(), body)
}

async fn preview(r: &Rig) -> Value {
    let (code, body) = titles(r, "preview", r.args(json!({}))).await;
    assert_eq!(code, 200, "{body}");
    body
}

async fn confirm(r: &Rig, token: &str) -> (u16, Value) {
    let out = titles(r, "confirm", json!({"token": token, "confirm": true})).await;
    r.until_connected().await;
    out
}

async fn restore(r: &Rig) -> (u16, Value) {
    let out = titles(r, "restore", json!({"confirm": true})).await;
    r.until_connected().await;
    out
}

fn pairs(preview: &Value) -> Vec<(String, String, String)> {
    preview["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["item_id"].as_str().unwrap().to_string(),
                i["old"].as_str().unwrap().to_string(),
                i["new"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn s3(a: &str, b: &str, c: &str) -> (String, String, String) {
    (a.into(), b.into(), c.into())
}

// ---- the person's routes -------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_preview_lists_only_paired_items_whose_name_really_differs_and_writes_nothing() {
    let r = the_rig().await;
    // An unpaired song item (Playback has no such song) with a different name, and the headers and the plain item
    // the plan already has: none of them is a row.
    {
        let mut s = r.pco.lock().unwrap();
        s.items
            .get_mut(PLAN)
            .unwrap()
            .push(row("i9", "Mystery Song", "song", Some(200)));
        // A plan song that is only ALIKE a Playback song ("Clser" / "Closer", one letter off): an uncertain pair, never used.
        s.items
            .get_mut(PLAN)
            .unwrap()
            .push(row("i8", "Closer Song", "song", Some(200)));
    }
    let body = preview(&r).await;
    assert_eq!(body["count"], 2, "{body}");
    assert_eq!(
        pairs(&body),
        vec![
            s3("i2", "Song 1", "Song 1 (Acoustic)"),
            s3("i3", "Song 2", "Song 2 feat. Guest")
        ],
        "{body}"
    );
    // The same name but for punctuation ("Song 3" / "Song 3!") and the exact one are not rows.
    assert!(!body.to_string().contains("Song 3!"), "{body}");
    assert!(!body.to_string().contains("Mystery"), "{body}");
    assert!(
        !body.to_string().contains("Closer Song") && !body.to_string().contains("Closer"),
        "{body}"
    );
    assert!(!body["token"].as_str().unwrap().is_empty());
    assert!(r.pco_writes().is_empty(), "a preview writes nothing");
    assert!(!body.to_string().contains(PCO_CANARY));
    r.runtime.stop().await;
}

#[tokio::test]
async fn nothing_differs_means_no_rows_no_token_and_no_write() {
    let r = the_rig().await;
    edit(&r, "i2", |row| row.title = "Song 1 (Acoustic)".into());
    edit(&r, "i3", |row| row.title = "song 2 feat. guest".into());
    let body = preview(&r).await;
    assert_eq!(body["count"], 0, "{body}");
    assert_eq!(body["token"], "", "{body}");
    assert!(body["message"]
        .as_str()
        .unwrap()
        .contains("No change needed"));
    assert!(r.pco_writes().is_empty());
    r.runtime.stop().await;
}

#[tokio::test]
async fn confirm_writes_only_the_title_of_each_changed_item_and_reads_it_back() {
    let r = the_rig().await;
    let before = r.remote_rows(PLAN);
    let body = preview(&r).await;
    let token = body["token"].as_str().unwrap().to_string();
    // A confirm needs the token and confirm: true.
    let (code, _) = titles(&r, "confirm", json!({"token": token})).await;
    assert_eq!(code, 422);
    let (code, done) = confirm(&r, &token).await;
    assert_eq!(code, 200, "{done}");
    assert_eq!(done["outcome"], "done", "{done}");
    assert_eq!(done["changed"], 2, "{done}");
    let statuses: Vec<&str> = done["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, vec!["done", "done"], "{done}");
    // Exactly two PATCHes, each carrying the title and nothing else.
    only_title_patches(&r, 2);
    assert_eq!(item(&r, "i2").title, "Song 1 (Acoustic)");
    assert_eq!(item(&r, "i3").title, "Song 2 feat. Guest");
    // Everything else of every item is exactly as it was: order, kinds, lengths, keys, notes, descriptions, and the
    // titles of the items that were not rows.
    for (was, now) in before.iter().zip(r.remote_rows(PLAN)) {
        assert_eq!(was.id, now.id);
        assert_eq!(
            (
                &was.kind,
                was.length,
                &was.key_id,
                &was.description,
                was.notes.len()
            ),
            (
                &now.kind,
                now.length,
                &now.key_id,
                &now.description,
                now.notes.len()
            )
        );
        if was.id != "i2" && was.id != "i3" {
            assert_eq!(was.title, now.title, "{}", was.id);
        }
    }
    // The token is single use.
    let (code, _) = confirm(&r, &token).await;
    assert_ne!(code, 200);
    assert_eq!(patched_fields(&r).len(), 2);
    assert!(!done.to_string().contains(PCO_CANARY));
    r.runtime.stop().await;
}

#[tokio::test]
async fn when_planning_center_keeps_the_old_title_it_is_unchanged_never_done_and_nothing_is_kept_to_restore(
) {
    let r = the_rig().await;
    r.pco.lock().unwrap().keeps_titles = true;
    let body = preview(&r).await;
    let (code, done) = confirm(&r, body["token"].as_str().unwrap()).await;
    assert_eq!(code, 200, "{done}");
    assert_eq!(done["outcome"], "unchanged", "{done}");
    assert_eq!(done["changed"], 0, "{done}");
    for i in done["items"].as_array().unwrap() {
        assert_eq!(i["status"], "unchanged", "{done}");
    }
    let message = done["message"].as_str().unwrap();
    assert!(
        message.contains(
            "Planning Center kept the song's own name; change it in Planning Center's song."
        ),
        "{message}"
    );
    assert!(!message.to_lowercase().contains("changed 2"), "{message}");
    assert_eq!(item(&r, "i2").title, "Song 1", "the old name stays");
    // Two requests were sent (once each, no blind retry, no other field tried).
    only_title_patches(&r, 2);
    // Nothing was written, so there is nothing to put back.
    let (code, back) = restore(&r).await;
    assert_eq!(code, 409, "{back}");
    r.runtime.stop().await;
}

#[tokio::test]
async fn restore_puts_the_old_titles_back_even_after_the_times_and_the_order_changed_but_not_over_a_persons_edit(
) {
    let r = the_rig().await;
    let body = preview(&r).await;
    let (_, done) = confirm(&r, body["token"].as_str().unwrap()).await;
    assert_eq!(done["outcome"], "done", "{done}");
    // The song times are written after the names, as one Update Services press does (by item id), and a person moves
    // an item: neither is a reason to refuse putting the names back.
    {
        let mut pco = r.pco.lock().unwrap();
        for row in pco.items.get_mut(PLAN).unwrap().iter_mut() {
            if row.kind == "song" {
                row.length = Some(row.length.unwrap_or(0) + 23);
            }
        }
        pco.items.get_mut(PLAN).unwrap().swap(1, 3);
    }
    // One of the two names is edited by a person since: it is left alone.
    edit(&r, "i3", |row| {
        row.title = "Song 2 (our arrangement)".into()
    });
    let (code, back) = restore(&r).await;
    assert_eq!(code, 200, "{back}");
    assert_eq!(item(&r, "i2").title, "Song 1", "{back}");
    assert_eq!(
        item(&r, "i3").title,
        "Song 2 (our arrangement)",
        "a person's own edit is kept"
    );
    let results = back["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert!(
        results[0]["message"]
            .as_str()
            .unwrap()
            .contains("Put 1 song name(s) back"),
        "{back}"
    );
    only_title_patches(&r, 3);
    r.runtime.stop().await;
}

#[tokio::test]
async fn the_orders_restore_never_uses_up_a_titles_record_and_the_other_way_round() {
    let r = the_rig().await;
    // Names first (a record of a person's titles is kept) ...
    let body = preview(&r).await;
    let (_, done) = confirm(&r, body["token"].as_str().unwrap()).await;
    assert_eq!(done["outcome"], "done", "{done}");
    // ... the order's Restore finds no order of a person's to put back and leaves the names' copy alone ...
    let (code, back) = r
        .call(
            "POST",
            &format!("{ORDER_BASE}/restore"),
            Some(json!({"confirm": true})),
        )
        .await;
    assert_eq!(code, 409, "{back}");
    assert!(
        back["detail"]
            .as_str()
            .unwrap()
            .contains("no earlier order"),
        "{back}"
    );
    assert_eq!(item(&r, "i2").title, "Song 1 (Acoustic)");
    // ... and the names' Restore still has its copy.
    let (code, back) = restore(&r).await;
    assert_eq!(code, 200, "{back}");
    assert_eq!(item(&r, "i2").title, "Song 1");
    assert_eq!(item(&r, "i3").title, "Song 2");
    r.runtime.stop().await;
}

#[tokio::test]
async fn reorder_then_names_then_times_then_restore_all_three_parts_in_order() {
    let r = the_rig().await;
    // The one Update Services press: the order first (its digest covers titles), then the names, then the times.
    let (_, order_preview) = r
        .call(
            "POST",
            &format!("{ORDER_BASE}/preview"),
            Some(r.args(json!({"match": "playback_order"}))),
        )
        .await;
    // The names preview is asked at the same time as the order preview (both before any write).
    let names = preview(&r).await;
    let (code, done) = r
        .call(
            "POST",
            &format!("{ORDER_BASE}/confirm"),
            Some(json!({"token": order_preview["token"], "confirm": true})),
        )
        .await;
    assert_eq!(code.as_u16(), 200, "{done}");
    r.until_connected().await;
    // The reorder moved items; the names preview survives it (it covers ids and titles only).
    let (code, done) = confirm(&r, names["token"].as_str().unwrap()).await;
    assert_eq!(code, 200, "{done}");
    assert_eq!(done["outcome"], "done", "{done}");
    // The times (by item id) are written last.
    {
        let mut pco = r.pco.lock().unwrap();
        for row in pco.items.get_mut(PLAN).unwrap().iter_mut() {
            if row.kind == "song" {
                row.length = Some(row.length.unwrap_or(0) + 7);
            }
        }
    }
    let after_order = r.remote(PLAN);
    // Restore in the reverse sequence: the names, then the order; neither is blocked by the writes after it.
    let (code, back) = restore(&r).await;
    assert_eq!(code, 200, "{back}");
    assert_eq!(back["results"][0]["outcome"], "done", "{back}");
    assert_eq!(item(&r, "i2").title, "Song 1");
    assert_eq!(
        r.remote(PLAN),
        after_order,
        "restoring names does not move anything"
    );
    let (code, back) = r
        .call(
            "POST",
            &format!("{ORDER_BASE}/restore"),
            Some(json!({"confirm": true})),
        )
        .await;
    assert_eq!(code.as_u16(), 200, "{back}");
    assert_eq!(back["results"][0]["outcome"], "done", "{back}");
    assert_eq!(
        r.remote(PLAN),
        vec!["h1", "i1", "x1", "i2", "h2", "i3", "i4"],
        "the old order is back although titles and lengths changed since"
    );
    r.runtime.stop().await;
}

#[tokio::test]
async fn the_wrong_plan_date_or_shape_is_refused_with_zero_writes() {
    let r = the_rig().await;
    for body in [
        json!({"plan_id": PLAN, "expected_date": "2031-01-01"}),
        json!({"plan_id": "plan-999", "expected_date": r.date()}),
        json!({"plan_id": PLAN, "expected_date": r.date(), "expected_title": "Not this one"}),
        json!({"plan_id": PLAN, "expected_date": r.date(), "delete": ["i1"]}),
        json!({"plan_id": PLAN}),
    ] {
        let (code, out) = titles(&r, "preview", body.clone()).await;
        assert!(code == 409 || code == 422, "{body}: {code} {out}");
    }
    assert!(r.pco_writes().is_empty());
    let (code, _) = titles(&r, "confirm", json!({"token": "nope", "confirm": true})).await;
    assert_eq!(code, 409);
    assert!(r.pco_writes().is_empty());
    r.runtime.stop().await;
}

#[tokio::test]
async fn a_name_changed_in_planning_center_between_preview_and_confirm_goes_stale_and_writes_nothing(
) {
    let r = the_rig().await;
    let body = preview(&r).await;
    edit(&r, "i2", |row| row.title = "Song One".into());
    let (code, out) = confirm(&r, body["token"].as_str().unwrap()).await;
    assert_eq!(code, 409, "{out}");
    assert!(
        out["detail"].as_str().unwrap().contains("changed since"),
        "{out}"
    );
    assert!(r.pco_writes().is_empty());
    assert_eq!(item(&r, "i2").title, "Song One");
    r.runtime.stop().await;
}

#[tokio::test]
async fn a_playing_song_refuses_the_preview_the_confirm_and_the_restore() {
    let r = the_rig().await;
    let body = preview(&r).await;
    let token = body["token"].as_str().unwrap().to_string();
    r.playback.state.lock().unwrap().playing = true;
    for _ in 0..500 {
        if r.runtime
            .playback
            .status()
            .heartbeat
            .is_some_and(|h| h.playing)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(r
        .runtime
        .playback
        .status()
        .heartbeat
        .is_some_and(|h| h.playing));
    for what in ["preview", "confirm", "restore"] {
        let body = match what {
            "preview" => r.args(json!({})),
            "confirm" => json!({"token": token, "confirm": true}),
            _ => json!({"confirm": true}),
        };
        let (code, out) = titles(&r, what, body).await;
        assert_eq!(code, 409, "{what}: {out}");
        assert!(
            out["detail"]
                .as_str()
                .unwrap()
                .to_lowercase()
                .contains("playback")
                || out["detail"]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
                    .contains("playing"),
            "{what}: {out}"
        );
    }
    assert!(r.pco_writes().is_empty());
    r.playback.state.lock().unwrap().playing = false;
    r.runtime.stop().await;
}

#[tokio::test]
async fn restore_with_nothing_to_put_back_is_a_409_and_needs_confirm() {
    let r = the_rig().await;
    let (code, _) = titles(&r, "restore", json!({})).await;
    assert_eq!(code, 400);
    let (code, out) = titles(&r, "restore", json!({"confirm": true})).await;
    assert_eq!(code, 409, "{out}");
    r.runtime.stop().await;
}

// ---- the AI step ----------------------------------------------------------------------------------------------------

fn status(view: &Value) -> String {
    view["steps"][0]["status"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn result(view: &Value) -> &Value {
    &view["steps"][0]["result"]
}

#[tokio::test]
async fn the_ai_step_previews_every_old_and_new_name_and_writes_only_the_title() {
    let r = the_rig().await;
    let made =
        order_rig::agent::waiting(&r.router, &r.runtime, &r.cookie, TITLES, r.args(json!({})))
            .await;
    let made = r.view(&made).await;
    let step = &made["steps"][0]["preview"];
    let changes = step["changes"].to_string();
    assert!(
        changes.contains("\\\"Song 1\\\" -> \\\"Song 1 (Acoustic)\\\""),
        "{made}"
    );
    assert!(
        changes.contains("\\\"Song 2\\\" -> \\\"Song 2 feat. Guest\\\""),
        "{made}"
    );
    assert!(
        step["summary"].as_str().unwrap().contains("2 song item(s)"),
        "{made}"
    );
    assert!(step["warnings"].to_string().contains("Nothing is deleted"));
    assert!(r.pco_writes().is_empty(), "a dry run writes nothing");
    let id = order_rig::agent::approve(&r.router, &r.cookie, &made).await;
    let view = order_rig::agent::finish(&r.router, &r.cookie, &id).await;
    r.until_connected().await;
    assert_eq!(status(&view), "done", "{view}");
    only_title_patches(&r, 2);
    assert_eq!(result(&view)["outcome"], "done", "{view}");
    assert_eq!(
        result(&view)["changed_names"].as_array().unwrap().len(),
        2,
        "{view}"
    );
    assert!(
        result(&view)["message"]
            .as_str()
            .unwrap()
            .contains("TELL THE USER"),
        "{view}"
    );
    assert!(result(&view)["tell_the_user"]
        .as_str()
        .unwrap()
        .contains("I changed the name \"Song 1\" to \"Song 1 (Acoustic)\""));
    assert_eq!(result(&view)["restore"]["restore_with"], RESTORE);
    // The restore step the result names puts both names back.
    let back = r.run(RESTORE, json!({"proposal_id": id})).await;
    r.until_connected().await;
    assert_eq!(status(&back), "done", "{back}");
    assert_eq!(item(&r, "i2").title, "Song 1");
    assert_eq!(item(&r, "i3").title, "Song 2");
    assert!(!view.to_string().contains(PCO_CANARY));
    r.runtime.stop().await;
}

#[tokio::test]
async fn the_ai_step_says_no_change_needed_when_every_name_matches() {
    let r = the_rig().await;
    edit(&r, "i2", |row| row.title = "Song 1 (Acoustic)".into());
    edit(&r, "i3", |row| row.title = "Song 2 feat. Guest".into());
    let view = r.run(TITLES, r.args(json!({}))).await;
    assert_eq!(status(&view), "done", "{view}");
    assert!(
        result(&view)["message"]
            .as_str()
            .unwrap()
            .contains("No change needed"),
        "{view}"
    );
    assert_eq!(result(&view)["outcome"], "unchanged");
    assert!(r.pco_writes().is_empty());
    r.runtime.stop().await;
}

#[tokio::test]
async fn the_ai_step_tells_it_when_planning_center_kept_the_name() {
    let r = the_rig().await;
    r.pco.lock().unwrap().keeps_titles = true;
    let view = r.run(TITLES, r.args(json!({}))).await;
    r.until_connected().await;
    assert_eq!(result(&view)["outcome"], "unchanged", "{view}");
    let message = result(&view)["message"].as_str().unwrap();
    assert!(message.contains("kept the song's own name"), "{message}");
    assert!(
        !message.contains("TELL THE USER"),
        "nothing changed, nothing to tell: {message}"
    );
    for i in result(&view)["items"].as_array().unwrap() {
        assert_eq!(i["status"], "unchanged", "{view}");
    }
    assert_eq!(result(&view)["restore"], Value::Null);
    r.runtime.stop().await;
}

#[tokio::test]
async fn the_ai_step_refuses_the_wrong_plan_and_unknown_arguments_and_without_allow_mcp_actions_starts_nothing(
) {
    let r = the_rig().await;
    r.refused(
        TITLES,
        json!({"plan_id": PLAN, "expected_date": "2031-01-01"}),
        "date",
    )
    .await;
    r.refused(
        TITLES,
        json!({"plan_id": "plan-999", "expected_date": r.date()}),
        "",
    )
    .await;
    r.refused(TITLES, r.args(json!({"new_title": "x"})), "not accepted")
        .await;
    r.refused(TITLES, r.args(json!({"items": ["i1"]})), "not accepted")
        .await;
    assert!(r.pco_writes().is_empty());
    order_rig::agent::allow(&r.router, &r.cookie, false).await;
    let (code, body) = r.step(TITLES, r.args(json!({}))).await;
    assert_eq!(code.as_u16(), 200, "{body}");
    assert_eq!(body["started"], false, "{body}");
    order_rig::agent::allow(&r.router, &r.cookie, true).await;
    let (_, reader) = order_rig::agent::token(&r.router, &r.runtime, "read").await;
    let (_, tools) = order_rig::agent::request(
        &r.router,
        "GET",
        order_rig::agent::TOOLS,
        None,
        Some(&reader),
        Value::Null,
    )
    .await;
    assert!(!tools.to_string().contains(TITLES), "{tools}");
    assert!(
        order_rig::agent::propose(&r.router, &reader, TITLES, r.args(json!({})))
            .await
            .0
            .is_client_error()
    );
    assert!(r.pco_writes().is_empty());
    r.runtime.stop().await;
}

#[tokio::test]
async fn the_ai_step_is_stale_when_a_name_changed_after_the_dry_run() {
    let r = the_rig().await;
    let made =
        order_rig::agent::waiting(&r.router, &r.runtime, &r.cookie, TITLES, r.args(json!({})))
            .await;
    let made = r.view(&made).await;
    edit(&r, "i3", |row| row.title = "Song Two".into());
    let id = order_rig::agent::approve(&r.router, &r.cookie, &made).await;
    let view = order_rig::agent::finish(&r.router, &r.cookie, &id).await;
    assert_ne!(status(&view), "done", "{view}");
    assert!(r.pco_writes().is_empty(), "{:?}", r.pco_writes());
    r.runtime.stop().await;
}

/// One propose_setup request with several steps.
async fn one_request(r: &Rig, steps: Vec<(&str, Value)>) -> (axum::http::StatusCode, Value) {
    let steps: Vec<Value> = steps
        .into_iter()
        .map(|(tool, args)| json!({"tool": tool, "why": "w", "args": args}))
        .collect();
    order_rig::agent::tool(
        &r.router,
        &r.bearer,
        "propose_setup",
        json!({"title": "Names", "reason": "test", "steps": steps}),
    )
    .await
}

#[tokio::test]
async fn names_after_a_reorder_in_one_request_and_a_reorder_after_names_are_both_checked_when_they_run(
) {
    let r = the_rig().await;
    // Reorder first, then the names: the names' digest ignores the order, so it still matches.
    let (code, made) = one_request(
        &r,
        vec![
            (REORDER, r.args(json!({"match": "playback_order"}))),
            (TITLES, r.args(json!({}))),
        ],
    )
    .await;
    assert_eq!(code.as_u16(), 200, "{made}");
    let id = order_rig::agent::approve(&r.router, &r.cookie, &made).await;
    let view = order_rig::agent::finish(&r.router, &r.cookie, &id).await;
    r.until_connected().await;
    assert_eq!(view["steps"][0]["status"], "done", "{view}");
    assert_eq!(view["steps"][1]["status"], "done", "{view}");
    assert_eq!(item(&r, "i2").title, "Song 1 (Acoustic)");
    r.runtime.stop().await;
    // Names first, then a reorder: the reorder's check (its digest covers titles) is made when it runs.
    let r = the_rig().await;
    let (code, made) = one_request(
        &r,
        vec![
            (TITLES, r.args(json!({}))),
            (REORDER, r.args(json!({"match": "playback_order"}))),
        ],
    )
    .await;
    assert_eq!(code.as_u16(), 200, "{made}");
    let id = order_rig::agent::approve(&r.router, &r.cookie, &made).await;
    let view = order_rig::agent::finish(&r.router, &r.cookie, &id).await;
    r.until_connected().await;
    assert_eq!(view["steps"][0]["status"], "done", "{view}");
    assert_eq!(view["steps"][1]["status"], "done", "{view}");
    assert_eq!(item(&r, "i2").title, "Song 1 (Acoustic)");
    assert_ne!(
        r.remote(PLAN),
        vec!["h1", "i1", "x1", "i2", "h2", "i3", "i4"],
        "the reorder ran"
    );
    r.runtime.stop().await;
}

// ---- what the code can never do -------------------------------------------------------------------------------------

#[test]
fn the_names_code_has_no_delete_and_writes_only_the_title() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
    let code = |text: String| -> String {
        text.lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    for name in [
        "stagepilot-server/src/pco_titles.rs",
        "stagepilot-server/src/agent_pco_titles.rs",
    ] {
        let text = code(read(name));
        for word in [
            "Method::DELETE",
            ".delete(",
            "Method::PUT",
            "read_song(",
            "update_plan_item_length",
            "reorder_plan_items",
            "create_plan_item",
            "ItemPatch::description",
            "ItemPatch::key",
            "FieldChange::Description",
            "FieldChange::Key",
            "FieldChange::Note",
        ] {
            assert!(!text.contains(word), "{name} uses {word}");
        }
    }
    // The only change the names code can build is a Title, written as an item PATCH carrying `title`.
    let item_fields = code(read("stagepilot-pco/src/item_fields.rs"));
    assert!(item_fields.contains("ItemPatch::title(new)"));
    let client = code(read("stagepilot-pco/src/client.rs"));
    assert!(!client.contains("Method::DELETE") && !client.contains(".delete("));
}
