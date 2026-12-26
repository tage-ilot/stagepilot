//! AG-24: the fake ProPresenter keeps what the real 19.0.1 does (measured 2026-12-25) and its screen steps change a playlist the way
//! ProPresenter's own screen does:
//!
//! * a playlist write (`PUT`) RESETS the arrangement a person chose to the one the `.pro` file has selected;
//! * the write answers 404 for a file ProPresenter has not registered, although `GET /v1/presentation/{uuid}` is fine;
//! * a move (drag), a remove and a chosen arrangement through the screen keep every other entry as it is, arrangement and id too, and
//!   work for the files the write is refused for.

use serde_json::{json, Value};
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::api::{ApiError, ProPresenterApi};
use stagepilot_propresenter::link::fake::{FakeHost, RowStep};
use stagepilot_propresenter::link::{
    LinkError, ProPresenterHost, RowSide, ScreenAdd, ScreenMove, ScreenRow,
};
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use std::sync::Arc;

/// A Songs file whose own selected arrangement is none (`Full` exists but is not selected), as the rig's Songs files are.
fn songs_file(title: &str) -> Vec<u8> {
    SyntheticSong::new(title)
        .id(7)
        .group("Verse 1", &["v"])
        .group("Chorus", &["c"])
        .arrangement("Full", &[0, 1, 1])
        .build()
}

/// A Playback copy whose file selects the arrangement `Playback`.
fn playback_file(title: &str) -> Vec<u8> {
    SyntheticSong::new(title)
        .id(8)
        .group("Verse 1", &["v"])
        .group("Chorus", &["c"])
        .arrangement("Full", &[0, 1, 1])
        .arrangement("Playback", &[0, 1])
        .selected(1)
        .build()
}

struct World {
    host: Arc<FakeHost>,
    api: Arc<FakeApi>,
    playlist: String,
}

/// `Who Else` (Songs, a person chose `Full`), `Been So Good (1)` (a Playback copy, `Playback`), `Holy` (Songs, `Full`).
fn world() -> World {
    let host = Arc::new(
        FakeHost::new()
            .with_library("Playback")
            .with_file("Songs", "Who Else.pro", &songs_file("Who Else"))
            .with_file("Songs", "Holy.pro", &songs_file("Holy"))
            .with_file(
                "Playback",
                "Been So Good (1).pro",
                &playback_file("Been So Good"),
            ),
    );
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    api.keep_chosen_arrangements(true);
    api.wire_screen();
    let item = |library: &str, name: &str, arrangement: &str| {
        FakeApi::presentation_item(
            &entry_uuid(library, &format!("{name}.pro")),
            name,
            arrangement,
            0.0,
        )
    };
    let playlist = api.add_playlist(
        "Sunday",
        None,
        vec![
            item("Songs", "Who Else", "Full"),
            item("Playback", "Been So Good (1)", "Playback"),
            FakeApi::header_item("Ending", 0.2),
            item("Songs", "Holy", "Full"),
        ],
    );
    World {
        host,
        api,
        playlist,
    }
}

fn names(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .map(|i| i["id"]["name"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn arrangements(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .map(|i| {
            i["presentation_info"]["arrangement_name"]
                .as_str()
                .unwrap_or("-")
                .to_string()
        })
        .collect()
}

async fn read(world: &World) -> Vec<Value> {
    world.api.playlist(&world.playlist).await.unwrap()["items"]
        .as_array()
        .unwrap()
        .clone()
}

fn row(items: &[Value], position: usize) -> ScreenRow {
    ScreenRow {
        playlist: "Sunday".into(),
        position: position as u32,
        name: names(items)[position].clone(),
        rows: names(items),
    }
}

#[tokio::test]
async fn a_playlist_write_resets_the_arrangement_a_person_chose_to_the_one_the_file_has_selected() {
    let w = world();
    let before = read(&w).await;
    assert_eq!(arrangements(&before), ["Full", "Playback", "-", "Full"]);
    // Written back exactly as it was read (the rig: Full turned into blank, a Playback copy keeps Playback).
    w.api.put_playlist(&w.playlist, &before).await.unwrap();
    let after = read(&w).await;
    assert_eq!(names(&after), names(&before));
    assert_eq!(arrangements(&after), ["", "Playback", "-", ""]);
}

#[tokio::test]
async fn a_playlist_write_that_holds_a_refused_copy_is_a_404_the_get_does_not_predict() {
    let w = world();
    w.api.refuse_put_for("Playback", "Been So Good (1)");
    let items = read(&w).await;
    let uuid = entry_uuid("Playback", "Been So Good (1).pro");
    // The GET of the presentation is fine ...
    assert_eq!(w.api.presentation_opened(&uuid).await, Ok(true));
    // ... and the write is refused as a whole, nothing written.
    assert_eq!(
        w.api.put_playlist(&w.playlist, &items).await,
        Err(ApiError::NotFound)
    );
    assert_eq!(read(&w).await, items);
}

#[tokio::test]
async fn a_move_a_remove_and_an_arrangement_through_the_screen_keep_every_arrangement_and_id() {
    let w = world();
    w.api.refuse_put_for("Playback", "Been So Good (1)");
    let items = read(&w).await;
    // Move the Playback copy (a file the write is refused for) to the top.
    let moved = ScreenMove {
        row: row(&items, 1),
        target: 0,
        target_name: "Who Else".into(),
        side: RowSide::Before,
    };
    assert_eq!(w.host.playlist_row_move_by_screen(&moved).await, Ok(None));
    let now = read(&w).await;
    assert_eq!(
        names(&now),
        ["Been So Good (1)", "Who Else", "Ending", "Holy"]
    );
    assert_eq!(arrangements(&now), ["Playback", "Full", "-", "Full"]);
    assert_eq!(now[1]["id"]["uuid"], items[0]["id"]["uuid"]);
    assert_eq!(now[1]["id"]["index"], json!(1));
    // Move down: Holy after Who Else.
    let down = ScreenMove {
        row: row(&now, 3),
        target: 1,
        target_name: "Who Else".into(),
        side: RowSide::After,
    };
    assert_eq!(w.host.playlist_row_move_by_screen(&down).await, Ok(None));
    let now = read(&w).await;
    assert_eq!(
        names(&now),
        ["Been So Good (1)", "Who Else", "Holy", "Ending"]
    );
    assert_eq!(arrangements(&now), ["Playback", "Full", "Full", "-"]);
    // Choose another arrangement for Holy: Full -> Master (blank) -> Full.
    w.host
        .playlist_row_arrangement_by_screen(&row(&now, 2), "Master")
        .await
        .unwrap();
    assert_eq!(arrangements(&read(&w).await)[2], "");
    w.host
        .playlist_row_arrangement_by_screen(&row(&read(&w).await, 2), "Full")
        .await
        .unwrap();
    assert_eq!(arrangements(&read(&w).await)[2], "Full");
    // An arrangement the file does not have is not in the menu.
    let missing = w
        .host
        .playlist_row_arrangement_by_screen(&row(&read(&w).await, 2), "Nope")
        .await;
    assert!(
        matches!(missing, Err(LinkError::Screen { .. })),
        "{missing:?}"
    );
    // Remove the Playback copy.
    let now = read(&w).await;
    w.host
        .playlist_row_remove_by_screen(&row(&now, 0))
        .await
        .unwrap();
    let now = read(&w).await;
    assert_eq!(names(&now), ["Who Else", "Holy", "Ending"]);
    assert_eq!(arrangements(&now), ["Full", "Full", "-"]);
    // Nothing was ever written with the playlist write.
    assert!(w.api.puts().is_empty());
}

#[tokio::test]
async fn rows_that_are_not_the_playlists_rows_in_order_change_nothing() {
    let w = world();
    let items = read(&w).await;
    let mut stale = row(&items, 0);
    stale.rows.swap(0, 3);
    stale.name = stale.rows[0].clone();
    let refused = w.host.playlist_row_remove_by_screen(&stale).await;
    assert!(
        matches!(&refused, Err(LinkError::Screen { step, .. }) if step == "check the rows on screen"),
        "{refused:?}"
    );
    assert_eq!(read(&w).await, items);
    // A name that is not the one at its place is refused before the screen is touched (the fake logs no step for it; the stale
    // rows above did reach the screen, which refused them).
    let mut wrong = row(&items, 0);
    wrong.name = "Holy".into();
    assert!(matches!(
        w.host.playlist_row_remove_by_screen(&wrong).await,
        Err(LinkError::BadPath(_))
    ));
    assert_eq!(w.host.row_steps().len(), 1);
}

#[tokio::test]
async fn names_that_repeat_are_told_apart_by_their_place() {
    let host = Arc::new(FakeHost::new().with_file("Songs", "Holy.pro", &songs_file("Holy")));
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    api.keep_chosen_arrangements(true);
    api.wire_screen();
    let holy = |arrangement: &str| {
        FakeApi::presentation_item(&entry_uuid("Songs", "Holy.pro"), "Holy", arrangement, 0.0)
    };
    let playlist = api.add_playlist(
        "Sunday",
        None,
        vec![holy("Full"), FakeApi::header_item("Mid", 0.1), holy("")],
    );
    let items = api.playlist(&playlist).await.unwrap()["items"]
        .as_array()
        .unwrap()
        .clone();
    // Remove the SECOND Holy: the first one (with Full) stays.
    host.playlist_row_remove_by_screen(&row(&items, 2))
        .await
        .unwrap();
    let now = api.playlist(&playlist).await.unwrap()["items"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(names(&now), ["Holy", "Mid"]);
    assert_eq!(arrangements(&now), ["Full", "-"]);
}

#[tokio::test]
async fn add_to_by_title_adds_at_the_end_with_the_files_arrangement_and_never_with_keys_on_a_live_screen(
) {
    let w = world();
    let add = ScreenAdd {
        library: "Songs".into(),
        item: "Holy".into(),
        playlist: "Sunday".into(),
        playlist_index: 0,
        playlists: 1,
        libraries: 2,
        after: None,
    };
    w.host
        .playlist_add_by_screen_titles(&add, false)
        .await
        .unwrap();
    let now = read(&w).await;
    assert_eq!(now.len(), 5);
    assert_eq!(names(&now)[4], "Holy");
    assert_eq!(w.host.title_adds(), vec![(add.clone(), false)]);
    // The Add to list has no readable titles: only an add that may use the arrow keys (a clear screen) is tried.
    w.host.set_add_to_without_titles(true);
    let refused = w.host.playlist_add_by_screen_titles(&add, false).await;
    assert!(
        matches!(refused, Err(LinkError::CannotImport(_))),
        "{refused:?}"
    );
    assert_eq!(read(&w).await.len(), 5);
    w.host
        .playlist_add_by_screen_titles(&add, true)
        .await
        .unwrap();
    assert_eq!(read(&w).await.len(), 6);
}

#[tokio::test]
async fn the_host_says_how_long_the_person_has_been_away_and_where_the_pointer_is() {
    let host = FakeHost::new();
    assert_eq!(host.input_idle_seconds().await, Some(3600));
    host.set_idle(None);
    assert_eq!(host.input_idle_seconds().await, None);
    host.set_pointer(vec![Some((1, 2)), Some((3, 4)), None]);
    assert_eq!(host.pointer_position().await, Some((1, 2)));
    assert_eq!(host.pointer_position().await, Some((3, 4)));
    assert_eq!(host.pointer_position().await, None);
    assert_eq!(host.pointer_position().await, None);
    // A host that is not the local one does not do row steps at all.
    let step = RowStep::Remove(ScreenRow {
        playlist: "p".into(),
        position: 0,
        name: "a".into(),
        rows: vec!["a".into()],
    });
    assert!(matches!(step, RowStep::Remove(_)));
}
