//! Real agent routes and VerseVision swap; the ProPresenter library is scratch
//! files and both ProPresenter's API and screen are fakes. No rig or network.

#[path = "support/agent.rs"]
mod agent;
#[path = "support/versevision.rs"]
mod vv;

use axum::body::Body;
use serde_json::{json, Value};
use stagepilot_propresenter::{
    link::api::{
        fake::{entry_uuid, FakeApi},
        ProPresenterApi,
    },
    pro_file::synthetic::SyntheticSong,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc,
    },
};
use tokio::runtime::Handle;
use uuid::Uuid;
use versevision_pp::{
    clock::VirtualClock,
    errors::{VvError, VvResult},
    graphics::{build_cue, Anchor, Graphic, GraphicKind, StagedGraphic},
    model::{base_slide_mut, read_presentation, set_uuid, uuid_of},
    pb::Message,
    pipeline::SharedUuids,
    transport::LocalTransport,
};
use vv::{Recording, SwapSimulation, World};

const NAME: &str = "Announcement fixture ";
const EDIT: &str = "edit_presentation_pictures";
const LIST: &str = "list_presentation_slides";
const BODY_CANARY: &str = "AG41_PRIVATE_TEXT_ELEMENT_GM9";
const PATH_CANARY: &str = "AG41_ABSOLUTE_DIRECTORY_NK8";
const NEW_ID: &str = "5d9efacb-c157-4358-842c-a41026a0eb2c";

fn png() -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    b.extend(32u32.to_be_bytes());
    b.extend(32u32.to_be_bytes());
    b.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    b.extend(b"\0\0\0\0IEND\xaeB`\x82");
    b
}

fn fixture() -> Message {
    let picture = |name: &str| StagedGraphic {
        graphic: Graphic::read(0, name, GraphicKind::Image, png()).unwrap(),
        anchor: Anchor::End,
        relative_path: format!("Media/Assets/{name}"),
        absolute_path: format!("/{PATH_CANARY}/{name}"),
        stored_name: name.into(),
        created: true,
    };
    let mut ids = SharedUuids::random();
    let mut doc = Message::new_named("rv.data.Presentation").unwrap();
    doc.set_str("name", NAME);
    set_uuid(&mut doc, &entry_uuid("Verses", &format!("{NAME}.pro")));
    for (n, label) in ["Remove.png", "Replace.png", "Name title"]
        .iter()
        .enumerate()
    {
        let mut cue = build_cue(&picture(label), "PLATFORM_MACOS", &mut ids);
        cue.set_i32("completion_target_type", 4);
        cue.set_i32("completion_action_type", 3);
        cue.set_f64("completion_time", 8.0);
        if n == 1 {
            let clear = cue.add("actions");
            clear.set_enum("type", "ACTION_TYPE_CLEAR");
            clear.msg_mut("clear");
            let loop_action = cue.add("actions");
            loop_action.set_i32("type", 20);
            loop_action
                .msg_mut("playlist_item")
                .set_str("playlist_name", "Synthetic loop");
        }
        if n == 2 {
            let actions = cue.msgs_mut("actions");
            base_slide_mut(actions.into_iter().next().unwrap())
                .add("elements")
                .msg_mut("element")
                .msg_mut("text")
                .set_bytes("rtf_data", BODY_CANARY.as_bytes().to_vec());
        }
        let group = doc.add("cue_groups");
        set_uuid(group.msg_mut("group"), &Uuid::new_v4().to_string());
        group
            .add("cue_identifiers")
            .set_str("string", uuid_of(&cue));
        doc.push("cues", cue);
    }
    doc
}

struct SwapApi {
    lib: PathBuf,
    file: PathBuf,
    original: Vec<u8>,
    old_id: String,
    playlist: String,
    api: Arc<FakeApi>,
    handle: Handle,
    mode: AtomicU8,
    repointed: AtomicBool,
}

impl SwapSimulation for SwapApi {
    fn get(&self, route: &str) -> VvResult<Value> {
        match route {
            "/v1/libraries" => Ok(json!([{"uuid":"verses","name":"Verses"}])),
            "/v1/library/verses" => {
                let rows: Vec<_> = fs::read_dir(&self.lib)
                    .unwrap()
                    .flatten()
                    .filter_map(|file| {
                        let name = file
                            .file_name()
                            .to_string_lossy()
                            .strip_suffix(".pro")?
                            .to_owned();
                        let id = if name == NAME
                            && fs::read(file.path()).ok().as_ref() != Some(&self.original)
                        {
                            NEW_ID
                        } else {
                            &self.old_id
                        };
                        Some(json!({"uuid":id,"name":name}))
                    })
                    .collect();
                Ok(json!({"items":rows}))
            }
            "/v1/playlists" => Ok(
                json!([{"id":{"uuid": self.playlist, "name": "Picture edit fixture"},"field_type":"playlist"}]),
            ),
            path if path.starts_with("/v1/playlist/") => {
                let mut response = self
                    .handle
                    .block_on(self.api.playlist(&self.playlist))
                    .unwrap();
                if self.repointed.load(Ordering::SeqCst) {
                    for row in response["items"].as_array_mut().unwrap() {
                        if row["id"]["name"] == NAME {
                            row["presentation_info"]["presentation_uuid"] = json!(NEW_ID);
                        }
                    }
                }
                Ok(response)
            }
            path if path.starts_with("/v1/presentation/") => {
                let bytes = fs::read(&self.file).unwrap();
                let doc = read_presentation(&bytes).unwrap();
                let groups: Vec<_> = doc
                    .msgs("cue_groups")
                    .into_iter()
                    .map(|g| json!({"slides":vec![json!({}); g.len("cue_identifiers")]}))
                    .collect();
                Ok(json!({"presentation":{"groups":groups}}))
            }
            _ => panic!("Unexpected fake GET: {route}"),
        }
    }

    fn put(&self, route: &str, body: &Value) -> VvResult<()> {
        assert_eq!(route, format!("/v1/playlist/{}", self.playlist));
        let mut items = body.as_array().unwrap().clone();
        for row in &mut items {
            if row["id"]["name"] == NAME {
                // StagePilot's in-memory UI fake identifies the static host row by
                // the old UUID. The separate disk-based library above reissues it.
                self.repointed.store(
                    row["presentation_info"]["presentation_uuid"] == NEW_ID,
                    Ordering::SeqCst,
                );
                row["presentation_info"]["presentation_uuid"] = row["id"]["uuid"].clone();
            }
        }
        self.handle
            .block_on(self.api.put_playlist(&self.playlist, &items))
            .unwrap();
        Ok(())
    }

    fn before_delete(&self, path: &Path) -> VvResult<()> {
        if self.mode.load(Ordering::SeqCst) == 1
            && path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains(" (old ")
        {
            assert_ne!(fs::read(&self.file).unwrap(), self.original);
            return Err(VvError::write(
                "Injected failure after replacing the file and repointing the playlist",
            ));
        }
        Ok(())
    }

    fn before_backup(&self) {
        match self.mode.load(Ordering::SeqCst) {
            2 => assert!(self.api.set_active_file("Verses", NAME)),
            3 => {
                let mut doc = read_presentation(&self.original).unwrap();
                doc.set_str("notes", "A concurrent note, not a cue change");
                fs::write(&self.file, doc.encode()).unwrap();
            }
            _ => {}
        }
    }
}

async fn setup() -> (World, Arc<SwapApi>) {
    let w = vv::world().await;
    let filename = format!("{NAME}.pro");
    let doc = fixture();
    let bytes = doc.encode();
    let file = w.library().join(&filename);
    fs::write(&file, &bytes).unwrap();
    w.host.change_file("Verses", &filename, Some(bytes.clone()));
    let song = SyntheticSong::new("Arranged song")
        .group("Intro", &["intro"])
        .group("Chorus", &["chorus"])
        .arrangement("Full", &[0, 1])
        .arrangement("Two choruses", &[0, 1, 1])
        .selected(0)
        .build();
    w.host
        .change_file("Verses", "Arranged song.pro", Some(song));
    w.api.keep_chosen_arrangements(true);
    let playlist = w.api.add_playlist(
        "Picture edit fixture",
        None,
        vec![
            FakeApi::header_item("Announcements", 0.3),
            FakeApi::presentation_item(&entry_uuid("Verses", &filename), NAME, "", 30.0),
            FakeApi::presentation_item(
                &entry_uuid("Verses", "Arranged song.pro"),
                "Arranged song",
                "Two choruses",
                75.0,
            ),
        ],
    );
    let fake = Arc::new(SwapApi {
        lib: w.library(),
        file,
        original: bytes,
        old_id: uuid_of(&doc).into(),
        playlist,
        api: w.api.clone(),
        handle: Handle::current(),
        mode: AtomicU8::new(0),
        repointed: AtomicBool::new(false),
    });
    w.probe.0.store(true, Ordering::SeqCst);
    let clock = Arc::new(VirtualClock::new(1_800_000_000, "picture edits"));
    w.rt.versevision_agent.set_clock_for_test(clock.clone());
    w.rt.versevision_agent
        .set_transport_for_test(Some(Arc::new({
            let (calls, gate, probe, fake) = (
                w.calls.clone(),
                w.gate.clone(),
                w.probe.clone(),
                fake.clone(),
            );
            move |config| {
                Box::new(Recording {
                    inner: LocalTransport::new(
                        &config.propresenter,
                        &config.node,
                        clock.clone(),
                        probe.clone(),
                        fake.lib.clone(),
                    ),
                    calls: calls.clone(),
                    gate: gate.clone(),
                    simulation: Some(fake.clone()),
                })
            }
        })));
    (w, fake)
}

async fn listed(w: &World) -> Value {
    let (code, body) = w.tool(LIST, json!({"presentation":NAME})).await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["presentation"], NAME, "{body}");
    body
}

fn expected(read: &Value) -> Vec<Value> {
    read["slides"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| json!({"label":r["label"], "cue_id":r["cue_id"]}))
        .collect()
}

async fn upload(w: &World) -> Value {
    let (status, response) = agent::request_raw(
        &w.app,
        "PUT",
        "/api/v1/agent/uploads?name=New.png",
        Some(&w.bearer),
        &[("content-type", "application/octet-stream")],
        Body::from(png()),
    )
    .await;
    assert_eq!(status.as_u16(), 201, "{response}");
    response["upload_id"].clone()
}

fn assert_no_secrets(value: &Value) {
    let text = value.to_string();
    for canary in [BODY_CANARY, PATH_CANARY, vv::CANARY] {
        assert!(!text.contains(canary));
    }
}

#[tokio::test]
async fn lists_exact_names_and_rejects_text_stale_and_on_screen_edits() {
    let (w, fake) = setup().await;
    let (_, no_match) = w.tool(LIST, json!({"presentation":NAME.trim_end()})).await;
    assert_eq!(no_match["available"], false);
    let rows = listed(&w).await;
    assert_no_secrets(&rows);
    assert_eq!(rows["slides"][0]["kind"], "picture");
    assert_eq!(rows["slides"][0]["auto_advance_seconds"], 8.0);
    assert_eq!(rows["slides"][0]["media_file_name"], "Remove.png");
    assert_eq!(rows["slides"][2]["kind"], "text");
    let expect = expected(&rows);
    let (code, rejected) = w
        .step(
            EDIT,
            json!({"presentation":NAME,"expected":expect,"remove":[expect[2]["cue_id"]]}),
        )
        .await;
    assert!(
        code >= 400 && rejected.to_string().contains("Name title"),
        "{rejected}"
    );
    assert_no_secrets(&rejected);
    let mut stale = expect.clone();
    stale.swap(0, 1);
    let (code, rejected) = w
        .step(
            EDIT,
            json!({"presentation":NAME,"expected":stale,"remove":[expect[0]["cue_id"]]}),
        )
        .await;
    assert!(
        code >= 400 && rejected.to_string().contains("does not match expected"),
        "{rejected}"
    );
    assert!(w.api.set_active_file("Verses", NAME));
    let (code, rejected) = w
        .step(
            EDIT,
            json!({"presentation":NAME,"expected":expect,"remove":[expect[0]["cue_id"]]}),
        )
        .await;
    assert!(
        code >= 400
            && rejected
                .to_string()
                .contains("is on ProPresenter's screen now"),
        "{rejected}"
    );
    assert_eq!(fs::read(&fake.file).unwrap(), fake.original);
    assert!(!w.engine_calls().iter().any(|c| c == "rename_file"));
}

#[tokio::test]
async fn preserves_song_arrangements_on_success_and_restores_bytes_on_failed_swap() {
    for mode in [0, 1] {
        let (w, fake) = setup().await;
        fake.mode.store(mode, Ordering::SeqCst);
        let list = w.api.playlist(&fake.playlist).await.unwrap();
        assert_eq!(
            list["items"][2]["presentation_info"]["arrangement_name"],
            "Two choruses"
        );
        let expect = expected(&listed(&w).await);
        let upload = upload(&w).await;
        let (made, done) = w.run(EDIT, json!({"presentation":NAME,"expected":expect,"remove":[expect[0]["cue_id"]],
            "add":[{"instead_of":expect[1]["cue_id"],"upload_id":upload,"label":"New announcement"}]})).await;
        assert_no_secrets(&made);
        assert_no_secrets(&done);
        assert!(
            w.engine_calls()
                .iter()
                .any(|c| c.starts_with("api_put /v1/playlist/")),
            "swap did not write the playlist: {done}"
        );
        let now = w.api.playlist(&fake.playlist).await.unwrap();
        assert_eq!(now["items"][2], list["items"][2]);
        assert!(done
            .to_string()
            .contains("arrangements_set_again_on_screen"));
        let current = fs::read(&fake.file).unwrap();
        let assets = w.dir.path().join("Media/Assets");
        if mode == 0 {
            assert_eq!(done["status"], "done", "{done}");
            assert_eq!(w.history()[0]["mode"], "swap");
            let routine_path = format!("{}/routines", agent::ADMIN);
            let (code, routine) = agent::request(
                &w.app,
                "POST",
                &routine_path,
                Some(&w.cookie),
                None,
                json!({"proposal_id":made["proposal_id"],"name":"Old picture edit","variable":[]}),
            )
            .await;
            assert_eq!(code.as_u16(), 201, "{routine}");
            let (code, switch) = agent::request(
                &w.app,
                "PUT",
                &format!("{routine_path}/global"),
                Some(&w.cookie),
                None,
                json!({"enabled":true}),
            )
            .await;
            assert_eq!(code.as_u16(), 200, "{switch}");
            let (_, another) = agent::token(&w.app, &w.rt, "propose").await;
            let (code, note) = agent::tool(
                &w.app,
                &another,
                "run_routine",
                json!({"routine_id":routine["id"],"values":{}}),
            )
            .await;
            assert!(
                code.is_client_error() && note.to_string().contains("no uploaded file"),
                "{note}"
            );
            assert_eq!(
                fs::read(w.history()[0]["backup_path"].as_str().unwrap()).unwrap(),
                fake.original
            );
            assert!(assets.join("New.png").is_file());
            let slides = listed(&w).await;
            assert_eq!(slides["slides"][0]["label"], "New announcement");
            assert_eq!(slides["slides"][0]["auto_advance_seconds"], 8.0);
            assert_eq!(slides["slides"][1]["cue_id"], expect[2]["cue_id"]);
            assert_ne!(current, fake.original);
            let new = read_presentation(&current).unwrap();
            let cue = new
                .msgs("cues")
                .into_iter()
                .find(|c| c.str("name") == "New announcement")
                .unwrap();
            assert!(cue.msgs("actions").iter().any(|a| a.has("clear")));
            assert_eq!(
                cue.msgs("actions")
                    .iter()
                    .find_map(|a| a.msg("playlist_item"))
                    .unwrap()
                    .str("playlist_name"),
                "Synthetic loop"
            );
        } else {
            assert_eq!(done["status"], "failed", "{done}");
            assert!(done.to_string().contains("Injected failure"), "{done}");
            assert_eq!(current, fake.original);
            assert!(w.history().is_empty());
            assert!(!assets.join("New.png").exists());
        }
        assert!(!w.files().iter().any(|f| f.contains(" (old ")));
        assert!(w.api.triggers().is_empty());
        assert!(w.host.imports().is_empty());
    }
}

#[tokio::test]
async fn a_different_access_cannot_use_a_staged_picture() {
    let (w, fake) = setup().await;
    let expect = expected(&listed(&w).await);
    let upload_id = upload(&w).await;
    let (_, another) = agent::token(&w.app, &w.rt, "propose").await;
    let (code, body) = agent::propose(
        &w.app,
        &another,
        EDIT,
        json!({
            "presentation": NAME, "expected":expect,
            "add":[{"upload_id":upload_id,"label":"Not mine","after":expect[0]["cue_id"]}]
        }),
    )
    .await;
    assert!(
        code.is_client_error() && body.to_string().contains("no uploaded file"),
        "{body}"
    );
    assert_eq!(fs::read(&fake.file).unwrap(), fake.original);
    let (_, uploads) = w.tool("list_uploads", json!({})).await;
    assert!(
        uploads.to_string().contains(upload_id.as_str().unwrap()),
        "{uploads}"
    );
}

#[tokio::test]
async fn refuses_same_named_playlist_entries_with_another_file_id() {
    let (w, fake) = setup().await;
    w.api.add_playlist(
        "Another library",
        None,
        vec![FakeApi::presentation_item(
            &Uuid::new_v4().to_string(),
            NAME,
            "Full",
            30.0,
        )],
    );
    let expect = expected(&listed(&w).await);
    let (_, done) = w
        .run(
            EDIT,
            json!({"presentation":NAME,"expected":expect,"remove":[expect[0]["cue_id"]]}),
        )
        .await;
    assert_eq!(done["status"], "failed", "{done}");
    assert!(done.to_string().contains("same-named entry"), "{done}");
    assert_eq!(fs::read(&fake.file).unwrap(), fake.original);
    assert!(!w.engine_calls().iter().any(|c| c == "rename_file"));
}

#[tokio::test]
async fn rechecks_screen_and_file_inside_the_swap_before_renaming() {
    for (mode, why) in [
        (2, "is on ProPresenter's screen now"),
        (3, "reviewed presentation changed"),
    ] {
        let (w, fake) = setup().await;
        fake.mode.store(mode, Ordering::SeqCst);
        let expect = expected(&listed(&w).await);
        let (_, done) = w
            .run(
                EDIT,
                json!({"presentation":NAME,"expected":expect,"remove":[expect[0]["cue_id"]]}),
            )
            .await;
        assert_eq!(done["status"], "failed", "{done}");
        assert!(done.to_string().contains(why), "{done}");
        let bytes = fs::read(&fake.file).unwrap();
        if mode == 2 {
            assert_eq!(bytes, fake.original);
        } else {
            assert_eq!(
                read_presentation(&bytes).unwrap().str("notes"),
                "A concurrent note, not a cue change"
            );
        }
        assert!(w.engine_calls().iter().any(|c| c == "backup_file"));
        assert!(!w.engine_calls().iter().any(|c| c == "rename_file"));
    }
}
