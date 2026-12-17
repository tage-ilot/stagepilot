//! AG-19b: the item writes of the Planning Center client (description, key, item notes) and how items with their notes
//! are read. In-process mock server; nothing real.

mod support;

use serde_json::{json, Value};
use stagepilot_pco::client::{PcoApi, PcoClient};
use stagepilot_pco::errors::PcoError;
use stagepilot_pco::item_fields::{ItemPatch, MAX_DESCRIPTION};
use std::sync::{Arc, Mutex};
use support::*;

fn client(mock: &Mock) -> PcoClient {
    PcoClient::new(&pat_settings(), Some(mock.url.clone())).expect("client builds")
}

fn open() -> impl Fn() -> Result<(), String> + Send + Sync {
    || Ok(())
}

#[tokio::test]
async fn an_item_patch_carries_exactly_one_field_and_a_429_is_waited_out_once() {
    let calls = Arc::new(Mutex::new(Vec::<(String, String, Value)>::new()));
    let seen = calls.clone();
    let mock = Mock::start(move |r| {
        let mut calls = seen.lock().unwrap();
        calls.push((r.method.clone(), r.path.clone(), r.json()));
        if calls.len() == 1 {
            Resp::json(429, json!({})).header("Retry-After", "0")
        } else {
            Resp::json(
                200,
                json!({"data": {"type": "Item", "id": "i1", "attributes": {}}}),
            )
        }
    })
    .await;
    let c = client(&mock);
    c.patch_plan_item(
        "t",
        "p",
        "i1",
        &ItemPatch::description("[StagePilot] Key G"),
        &open(),
    )
    .await
    .unwrap();
    {
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 2, "one 429, one retry");
        assert!(calls
            .iter()
            .all(|(m, p, _)| m == "PATCH" && p.ends_with("/plans/p/items/i1")));
        assert_eq!(
            calls[1].2["data"]["attributes"],
            json!({"description": "[StagePilot] Key G"})
        );
    }
    c.patch_plan_item("t", "p", "i1", &ItemPatch::key("k2"), &open())
        .await
        .unwrap();
    assert_eq!(
        calls.lock().unwrap().last().unwrap().2["data"]["attributes"],
        json!({"key_id": "k2"})
    );
    // A patch with no field or two fields is refused before any request; so is a long description or a bad id.
    let sent = calls.lock().unwrap().len();
    let both = ItemPatch {
        description: Some("x".into()),
        key_id: Some("k1".into()),
        title: None,
    };
    let none = ItemPatch {
        description: None,
        key_id: None,
        title: None,
    };
    for bad in [
        both,
        none,
        ItemPatch::description(&"x".repeat(MAX_DESCRIPTION + 1)),
        ItemPatch::key("k 1/../x"),
    ] {
        assert!(c
            .patch_plan_item("t", "p", "i1", &bad, &open())
            .await
            .is_err());
    }
    assert!(c
        .patch_plan_item("t", "p", "../i1", &ItemPatch::key("k1"), &open())
        .await
        .is_err());
    assert_eq!(calls.lock().unwrap().len(), sent, "nothing was sent");
}

#[tokio::test]
async fn a_second_429_a_403_and_a_closed_gate_send_nothing_more_and_carry_no_body() {
    let mock = Mock::start(|_| {
        Resp::json(429, json!({"errors": [{"detail": "SECRET-BODY"}]})).header("Retry-After", "0")
    })
    .await;
    let error = client(&mock)
        .patch_plan_item("t", "p", "i1", &ItemPatch::key("k1"), &open())
        .await
        .unwrap_err();
    assert!(matches!(error, PcoError::RateLimit { .. }), "{error:?}");
    assert!(!format!("{error:?}").contains("SECRET-BODY"));
    assert_eq!(mock.requests().len(), 2);
    let forbidden =
        Mock::start(|_| Resp::json(403, json!({"errors": [{"detail": "SECRET-BODY"}]}))).await;
    let error = client(&forbidden)
        .create_item_note("t", "p", "i1", "c1", "[StagePilot] x", &open())
        .await
        .unwrap_err();
    assert!(matches!(error, PcoError::Permission(_)), "{error:?}");
    assert!(!format!("{error:?}").contains("SECRET-BODY"));
    // The "still allowed" check is asked before the request: a refusal sends nothing.
    let quiet =
        Mock::start(|_| Resp::json(200, json!({"data": {"type": "ItemNote", "id": "n1"}}))).await;
    let closed = || Err("Revoked.".to_string());
    let error = client(&quiet)
        .update_item_note("t", "p", "i1", "n1", "[StagePilot] x", &closed)
        .await
        .unwrap_err();
    assert!(matches!(error, PcoError::Configuration(_)), "{error:?}");
    assert!(quiet.requests().is_empty());
}

#[tokio::test]
async fn item_notes_are_created_in_a_category_and_refreshed_by_text_only() {
    let calls = Arc::new(Mutex::new(Vec::<(String, String, Value)>::new()));
    let seen = calls.clone();
    let mock = Mock::start(move |r| {
        seen.lock()
            .unwrap()
            .push((r.method.clone(), r.path.clone(), r.json()));
        Resp::json(
            if r.method == "POST" { 201 } else { 200 },
            json!({"data": {"type": "ItemNote", "id": "n7"}}),
        )
    })
    .await;
    let c = client(&mock);
    let id = c
        .create_item_note("t", "p", "i1", "c1", "[StagePilot] Key G", &open())
        .await
        .unwrap();
    assert_eq!(id, "n7");
    c.update_item_note("t", "p", "i1", "n7", "[StagePilot] Key A", &open())
        .await
        .unwrap();
    let calls = calls.lock().unwrap();
    assert_eq!(calls[0].0, "POST");
    assert!(calls[0].1.ends_with("/plans/p/items/i1/item_notes"));
    assert_eq!(
        calls[0].2["data"],
        json!({"type": "ItemNote", "attributes": {"content": "[StagePilot] Key G", "item_note_category_id": "c1"}})
    );
    assert_eq!(calls[1].0, "PATCH");
    assert!(calls[1].1.ends_with("/items/i1/item_notes/n7"));
    // The category cannot be changed by an update: the body is the text alone.
    assert_eq!(
        calls[1].2["data"],
        json!({"type": "ItemNote", "attributes": {"content": "[StagePilot] Key A"}})
    );
}

#[tokio::test]
async fn items_are_read_with_description_key_arrangement_and_note_ids_and_categories() {
    let mock = Mock::start(|r| {
        if r.path.ends_with("/item_note_categories") {
            return Resp::json(200, page(vec![json!({"type": "ItemNoteCategory", "id": "c1", "attributes": {"name": "General"}})]));
        }
        Resp::json(
            200,
            json!({"data": [
                {"type": "Item", "id": "i2", "attributes": {"title": "Second", "item_type": "item", "sequence": 2, "description": null}},
                {"type": "Item", "id": "i1", "attributes": {"title": " Song ", "item_type": "song", "sequence": 1,
                    "description": "Intro\n[StagePilot] Key G  ", "key_name": "G"},
                 "relationships": {
                    "song": {"data": {"type": "Song", "id": "s1"}},
                    "arrangement": {"data": {"type": "Arrangement", "id": "a1"}},
                    "key": {"data": {"type": "Key", "id": "k1"}},
                    "item_notes": {"data": [{"type": "ItemNote", "id": "n1"}]}}}
            ], "included": [
                {"type": "ItemNote", "id": "n1", "attributes": {"content": "Watch the bridge", "category_name": "General"},
                 "relationships": {"item_note_category": {"data": {"type": "ItemNoteCategory", "id": "c1"}}}}
            ], "meta": {"total_count": 2}}),
        )
    })
    .await;
    let c = client(&mock);
    let items = c.read_item_fields("t", "p").await.unwrap();
    assert_eq!(
        items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        ["i1", "i2"],
        "in plan order"
    );
    let one = &items[0];
    assert_eq!(
        one.description.as_deref(),
        Some("Intro\n[StagePilot] Key G  "),
        "the text is kept exactly"
    );
    assert_eq!(one.title, "Song");
    assert_eq!(
        (
            one.key_id.as_deref(),
            one.key_name.as_deref(),
            one.song_id.as_deref(),
            one.arrangement_id.as_deref()
        ),
        (Some("k1"), Some("G"), Some("s1"), Some("a1"))
    );
    assert_eq!(
        (
            one.notes[0].id.as_str(),
            one.notes[0].category_id.as_deref(),
            one.notes[0].content.as_str()
        ),
        ("n1", Some("c1"), "Watch the bridge")
    );
    assert_eq!(items[1].description, None);
    let categories = c.list_item_note_categories("t").await.unwrap();
    assert_eq!(
        (categories[0].id.as_str(), categories[0].name.as_str()),
        ("c1", "General")
    );
    assert!(
        mock.requests().iter().all(|r| r.method == "GET"),
        "reads write nothing"
    );
    assert!(mock.requests()[0]
        .query
        .get("include")
        .is_some_and(|i| i == "item_notes"));
}
