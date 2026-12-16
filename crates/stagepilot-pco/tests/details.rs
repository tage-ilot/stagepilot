//! The read-only detail reads behind the AI tools, against a fake Planning Center: the requests
//! made, what is kept, what is never kept, paging, caps, and failures without a body in them.

mod support;

use serde_json::{json, Value};
use stagepilot_pco::client::{PcoApi, PcoClient};
use stagepilot_pco::details::{MAX_ITEMS, MAX_TEAM};
use stagepilot_pco::errors::PcoError;
use support::*;

const CANARY: &str = "CANARY_PCO_DETAILS_VENDOR_PRIVATE";

fn client(mock: &Mock) -> PcoClient {
    PcoClient::new(&pat_settings(), Some(mock.url.clone())).expect("client builds")
}

fn plan_resource() -> Value {
    json!({"data": {"type":"Plan","id":"p1","vendor_private": CANARY,
        "attributes":{"title":"Sunday","series_title":"Hope","dates":"December 21, 2026","sort_date":"2026-12-21T17:00:00Z",
            "total_length":3600,"items_count":3,"plan_notes_count":1,"planning_center_url":"https://example.invalid/private"}}})
}

fn person(id: usize, name: &str) -> Value {
    json!({"type":"PlanPerson","id":id.to_string(),"attributes":{"name":name,"status":"U","team_position_name":"Keys",
        "email_address": CANARY, "phone_number": CANARY, "address": CANARY, "birthdate": CANARY, "notes": CANARY,
        "decline_reason": CANARY, "photo_thumbnail": CANARY},
        "relationships":{"team":{"data":{"type":"Team","id":"t"}}}})
}

#[tokio::test]
async fn plan_details_reads_the_plan_times_items_with_their_song_and_notes() {
    let mock = Mock::start(|r| {
        let p = r.path.as_str();
        if p.ends_with("/plans/p1") {
            Resp::json(200, plan_resource())
        } else if p.ends_with("/plan_times") {
            Resp::json(200, page(vec![json!({"type":"PlanTime","id":"t1","attributes":{
                "name":"9am","time_type":"service","starts_at":"2026-12-21T17:00:00Z","ends_at":"2026-12-21T18:00:00Z"}})]))
        } else if p.ends_with("/items") {
            Resp::json(200, json!({"data":[
                {"type":"Item","id":"i2","attributes":{"title":"Welcome","item_type":"header","sequence":2,"html_details":"<p>Say <b>hi</b></p>"}},
                {"type":"Item","id":"i1","attributes":{"title":"Song","item_type":"song","sequence":1,"length":281,"key_name":"G","vendor": CANARY},
                 "relationships":{"song":{"data":{"type":"Song","id":"s1"}},"arrangement":{"data":{"type":"Arrangement","id":"a1"}},
                  "item_notes":{"data":[{"type":"ItemNote","id":"n1"}]}}}],
                "included":[
                  {"type":"Song","id":"s1","attributes":{"title":"Battle Belongs","author":"Phil Wickham"}},
                  {"type":"Arrangement","id":"a1","attributes":{"name":"Default","bpm":72,"meter":"4/4","length":281,"chord_chart_key":"G","lyrics": CANARY}},
                  {"type":"ItemNote","id":"n1","attributes":{"category_name":"Band","content":"Start soft"}}],
                "meta":{"total_count":2}}))
        } else if p.ends_with("/notes") {
            Resp::json(200, page(vec![json!({"type":"PlanNote","id":"x","attributes":{"category_name":"Leader","content":"Bring capos"}})]))
        } else {
            Resp::json(404, json!({}))
        }
    })
    .await;
    let details = client(&mock).read_plan_details("42", "p1").await.unwrap();
    let value = serde_json::to_value(&details).unwrap();
    assert_eq!(details.plan.title, "Sunday");
    assert_eq!(details.plan.total_length_seconds, Some(3600));
    assert_eq!(details.times[0].time_type, "service");
    assert_eq!(
        details
            .items
            .iter()
            .map(|i| i.id.as_str())
            .collect::<Vec<_>>(),
        ["i1", "i2"]
    );
    let song = &details.items[0];
    assert_eq!(song.length_seconds, Some(281));
    assert_eq!(song.key_name.as_deref(), Some("G"));
    assert_eq!(
        song.song.as_ref().unwrap().title.as_deref(),
        Some("Battle Belongs")
    );
    assert_eq!(song.arrangement.as_ref().unwrap().bpm, Some(72.0));
    assert_eq!(song.notes[0].content, "Start soft");
    assert_eq!(details.items[1].details.as_deref(), Some("Say hi"));
    assert_eq!(details.notes[0].content, "Bring capos");
    assert!(!details.truncated && details.unavailable.is_empty());
    // Only what was chosen leaves the crate: no vendor extras, no lyrics, no link.
    let text = value.to_string();
    assert!(
        !text.contains(CANARY) && !text.contains("example.invalid"),
        "{text}"
    );
    // Every call was a GET: a read never writes.
    assert!(mock.requests().iter().all(|r| r.method == "GET"));
    let items = mock
        .requests()
        .into_iter()
        .find(|r| r.path.ends_with("/items"))
        .unwrap();
    assert_eq!(items.query["include"], "song,arrangement,item_notes");
}

#[tokio::test]
async fn plan_details_marks_hidden_parts_and_does_not_fail_for_them() {
    let mock = Mock::start(|r| {
        let p = r.path.as_str();
        if p.ends_with("/plans/p1") {
            Resp::json(200, plan_resource())
        } else if p.ends_with("/items") {
            Resp::json(200, page(vec![]))
        } else if p.ends_with("/plan_times") {
            Resp::json(200, page(vec![]))
        } else {
            Resp::json(403, json!({"errors":[{"detail": CANARY}]}))
        }
    })
    .await;
    let details = client(&mock).read_plan_details("42", "p1").await.unwrap();
    assert_eq!(details.unavailable, ["notes"]);
    assert!(details.notes.is_empty());
}

#[tokio::test]
async fn items_follow_the_next_link_cap_and_say_so() {
    let mock = Mock::start(|r| {
        let p = r.path.as_str();
        if p.ends_with("/plans/p1") {
            return Resp::json(200, plan_resource());
        }
        if !p.ends_with("/items") {
            return Resp::json(200, page(vec![]));
        }
        let offset: usize = r.query.get("offset").map_or(0, |o| o.parse().unwrap());
        let rows: Vec<Value> = (offset..offset + 100)
            .map(|n| json!({"type":"Item","id":format!("i{n}"),"attributes":{"title":format!("T{n}"),"item_type":"item","sequence":n}}))
            .collect();
        Resp::json(200, json!({"data": rows, "links": {"next": format!("/services/v2/service_types/42/plans/p1/items?offset={}&per_page=100", offset + 100)}}))
    })
    .await;
    let details = client(&mock).read_plan_details("42", "p1").await.unwrap();
    assert_eq!(details.items.len(), MAX_ITEMS);
    assert!(details.truncated);
    let item_calls = mock
        .requests()
        .iter()
        .filter(|r| r.path.ends_with("/items"))
        .count();
    assert_eq!(item_calls, 2, "stops reading once the cap is passed");
}

#[tokio::test]
async fn a_next_link_to_another_origin_is_refused_and_never_followed() {
    let mock = Mock::start(|r| {
        if r.path.ends_with("/plans/p1") {
            return Resp::json(200, plan_resource());
        }
        Resp::json(
            200,
            json!({"data": [], "links": {"next": "http://127.0.0.1:9/elsewhere"}}),
        )
    })
    .await;
    let error = client(&mock)
        .read_plan_details("42", "p1")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unsafe pagination"), "{error}");
}

#[tokio::test]
async fn team_keeps_name_status_position_and_team_and_nothing_personal() {
    let mock = Mock::start(|r| {
        assert!(r.path.ends_with("/plans/p1/team_members"), "{}", r.path);
        Resp::json(
            200,
            json!({"data": [person(1, "Ada"), person(2, "Ben")],
                "included":[{"type":"Team","id":"t","attributes":{"name":"Band","email_address":CANARY}}]}),
        )
    })
    .await;
    let team = client(&mock).read_plan_team("42", "p1").await.unwrap();
    let value = serde_json::to_value(&team).unwrap();
    assert_eq!(
        value["members"][0],
        json!({"name":"Ada","status":"unconfirmed","position":"Keys","team":"Band"})
    );
    for member in value["members"].as_array().unwrap() {
        let mut keys: Vec<_> = member.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["name", "position", "status", "team"]);
    }
    assert!(!value.to_string().contains(CANARY));
}

#[tokio::test]
async fn team_is_capped_and_says_so() {
    let mock = Mock::start(|r| {
        let offset: usize = r.query.get("offset").map_or(0, |o| o.parse().unwrap());
        let rows: Vec<Value> = (offset..offset + 100).map(|n| person(n, &format!("P{n}"))).collect();
        Resp::json(200, json!({"data": rows, "links": {"next": format!("/services/v2/service_types/42/plans/p1/team_members?offset={}", offset + 100)}}))
    })
    .await;
    let team = client(&mock).read_plan_team("42", "p1").await.unwrap();
    assert_eq!(team.members.len(), MAX_TEAM);
    assert!(team.truncated);
}

#[tokio::test]
async fn a_song_comes_with_arrangement_sections_and_attachment_names_but_no_lyrics_or_links() {
    let mock = Mock::start(|r| {
        let p = r.path.as_str();
        if p.ends_with("/songs/s1") {
            Resp::json(200, json!({"data":{"type":"Song","id":"s1","attributes":{"title":"Battle Belongs","author":"Phil Wickham",
                "copyright":"© Someone","ccli_number":7115744,"themes":"Victory","admin":CANARY,"notes":CANARY}}}))
        } else if p.ends_with("/arrangements") {
            Resp::json(200, page(vec![json!({"type":"Arrangement","id":"a1","attributes":{"name":"Default","bpm":72.5,"meter":"4/4",
                "length":281,"chord_chart_key":"G","sequence":["Verse 1","Chorus"],"lyrics":CANARY,"chord_chart":CANARY}})]))
        } else if p.ends_with("/attachments") {
            Resp::json(200, page(vec![json!({"type":"Attachment","id":"f1","attributes":{"filename":"chart.pdf","content_type":"application/pdf",
                "filesize":1234,"url":CANARY,"remote_link":CANARY}})]))
        } else {
            Resp::json(404, json!({}))
        }
    })
    .await;
    let song = client(&mock).read_song("s1").await.unwrap();
    assert_eq!(song.song.ccli_number.as_deref(), Some("7115744"));
    assert_eq!(song.arrangements[0].sequence, ["Verse 1", "Chorus"]);
    assert_eq!(song.attachments[0].name, "chart.pdf");
    assert!(!serde_json::to_value(&song)
        .unwrap()
        .to_string()
        .contains(CANARY));
    assert!(mock.requests().iter().all(|r| r.method == "GET"));
}

#[tokio::test]
async fn identifiers_are_checked_before_any_request_and_errors_carry_no_body() {
    let mock = Mock::start(|_| {
        Resp::json(429, json!({"errors":[{"detail": CANARY}]})).header("retry-after", "7")
    })
    .await;
    let c = client(&mock);
    for bad in ["../x", "a/b", "", "p?q=1"] {
        assert!(c.read_plan_details("42", bad).await.is_err());
        assert!(c.read_plan_team(bad, "p1").await.is_err());
        assert!(c.read_song(bad).await.is_err());
    }
    assert!(
        mock.requests().is_empty(),
        "no request for a bad identifier"
    );
    let error = c.read_song("s1").await.unwrap_err();
    assert_eq!(
        error,
        PcoError::RateLimit {
            retry_after_seconds: Some(7)
        }
    );
    assert!(!error.to_string().contains(CANARY));
}

#[tokio::test]
async fn an_oversized_answer_is_refused() {
    // A song that would read fine, padded past the cap: only the size limit can refuse it.
    let song = |pad: usize| {
        format!(
            "{{\"data\":{{\"type\":\"Song\",\"id\":\"s1\",\"attributes\":{{\"title\":\"Fine\"}}}},\"pad\":\"{}\"}}",
            "x".repeat(pad)
        )
    };
    let small = Mock::start(move |r| {
        if r.path.ends_with("/songs/s1") {
            Resp::raw(200, &song(10))
        } else {
            Resp::json(200, page(vec![]))
        }
    })
    .await;
    assert_eq!(
        client(&small).read_song("s1").await.unwrap().song.title,
        "Fine"
    );
    let big = Mock::start(|r| {
        if r.path.ends_with("/songs/s1") {
            Resp::raw(
                200,
                &format!(
                    "{{\"data\":{{\"type\":\"Song\",\"id\":\"s1\",\"attributes\":{{\"title\":\"Fine\"}}}},\"pad\":\"{}\"}}",
                    "x".repeat(2_200_000)
                ),
            )
        } else {
            Resp::json(200, page(vec![]))
        }
    })
    .await;
    assert!(client(&big).read_song("s1").await.is_err());
}
