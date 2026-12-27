//! AG-24 items 1 and 2: screen steps on a playlist, each proven by reading the playlist back, and the rules for using the screen while
//! something is live (a background video): no song playing is the caller's, the rest is [`Guard`]: the screen is not locked, nobody has
//! used the computer for 60 seconds, the pointer stays where the last step left it, and the layers and the slide do not change.

use serde_json::Value;
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::api::{Layers, ProPresenterApi};
use stagepilot_propresenter::link::fake::{FakeHost, RowStep};
use stagepilot_propresenter::link::playlist_steps::{
    describe, entries, lost_arrangements, moved, place_of, plan_moves, put_loses_nothing, Entry,
    Guard, Settle, Steps,
};
use stagepilot_propresenter::link::{LinkError, OwnInput, ProPresenterHost as _, RowSide};
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use std::sync::Arc;
use std::time::Duration;

fn song(title: &str, selected: Option<usize>) -> Vec<u8> {
    let builder = SyntheticSong::new(title)
        .id(5)
        .group("Verse 1", &["v"])
        .group("Chorus", &["c"])
        .arrangement("Full", &[0, 1, 1])
        .arrangement("Playback", &[0, 1]);
    match selected {
        Some(n) => builder.selected(n).build(),
        None => builder.build(),
    }
}

struct World {
    host: Arc<FakeHost>,
    api: Arc<FakeApi>,
    playlist: String,
}

/// Five entries: `A`, `B`, `C` (Songs files that select nothing; a person chose `Full`, `Playback`, Master), the header `Mid` and `D`
/// (a Playback copy whose file selects `Playback`). A background video is live.
fn world() -> World {
    let host = Arc::new(
        FakeHost::new()
            .with_library("Playback")
            .with_file("Songs", "A.pro", &song("A", None))
            .with_file("Songs", "B.pro", &song("B", None))
            .with_file("Songs", "C.pro", &song("C", None))
            .with_file("Playback", "D (1).pro", &song("D", Some(1))),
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
            item("Songs", "A", "Full"),
            item("Songs", "B", "Playback"),
            item("Songs", "C", ""),
            FakeApi::header_item("Mid", 0.3),
            item("Playback", "D (1)", "Playback"),
        ],
    );
    api.set_layers(Layers {
        media: true,
        video_input: true,
        ..Layers::default()
    });
    World {
        host,
        api,
        playlist,
    }
}

fn settle() -> Settle {
    Settle {
        tries: 2,
        wait: Duration::ZERO,
    }
}

async fn steps<'a>(w: &'a World) -> Result<Steps<'a>, String> {
    let guard = Guard::begin(&*w.host, &*w.api).await?;
    let mut steps = Steps::new(&*w.host, &*w.api, guard, &w.playlist, "Sunday");
    steps.settle = settle();
    Ok(steps)
}

async fn now(w: &World) -> Vec<Entry> {
    let value = w.api.playlist(&w.playlist).await.unwrap();
    entries(value["items"].as_array().unwrap())
}

fn words(list: &[Entry]) -> Vec<String> {
    list.iter()
        .map(|e| format!("{}:{}", e.name, e.arrangement))
        .collect()
}

#[tokio::test]
async fn steps_run_with_a_background_video_live_and_keep_every_arrangement() {
    let w = world();
    let mut steps = steps(&w)
        .await
        .expect("a live screen may be used when nobody is at the computer");
    assert!(steps.guard.live() && !steps.guard.keys_allowed());
    let cur = now(&w).await;
    // Reorder with the fewest drags: D (1) to the front, then A after C.
    let cur = steps.move_entry(&cur, 4, 0).await.unwrap();
    assert_eq!(
        words(&cur),
        ["D (1):Playback", "A:Full", "B:Playback", "C:", "Mid:"]
    );
    let cur = steps.move_entry(&cur, 1, 3).await.unwrap();
    assert_eq!(
        words(&cur),
        ["D (1):Playback", "B:Playback", "C:", "A:Full", "Mid:"]
    );
    // Remove, set the arrangement; every other arrangement stays.
    let cur = steps.remove_entry(&cur, 1).await.unwrap();
    let cur = steps.set_arrangement(&cur, 1, "Full").await.unwrap();
    assert_eq!(words(&cur), ["D (1):Playback", "C:Full", "A:Full", "Mid:"]);
    assert_eq!(words(&now(&w).await), words(&cur));
    assert_eq!(steps.steps, 4);
    // Not one playlist write, and the video was never cleared.
    assert!(w.api.puts().is_empty());
    assert!(w.api.layers().await.unwrap().media);
}

#[tokio::test]
async fn a_live_screen_is_refused_while_the_computer_is_in_use_and_a_clear_one_is_not() {
    let w = world();
    // 10 seconds ago somebody used it.
    w.host.set_idle(Some(10));
    let refused = steps(&w).await.err().expect("refused");
    assert!(
        refused.contains("10 seconds ago") && refused.contains("60 seconds"),
        "{refused}"
    );
    // An idle time that cannot be told counts as in use.
    w.host.set_idle(None);
    let refused = steps(&w).await.err().expect("refused");
    assert!(
        refused.contains("cannot tell whether someone is using this computer"),
        "{refused}"
    );
    // 60 seconds is enough, but the pointer must be readable.
    w.host.set_idle(Some(60));
    w.host.set_pointer(vec![None]);
    let refused = steps(&w).await.err().expect("refused");
    assert!(
        refused.contains("cannot read where the mouse pointer is"),
        "{refused}"
    );
    w.host.set_pointer(vec![Some((10, 10))]);
    assert!(steps(&w).await.is_ok());
    // A locked screen is refused whatever else is so.
    w.host.set_locked(Some(true));
    assert!(steps(&w)
        .await
        .err()
        .expect("locked")
        .to_lowercase()
        .contains("locked"));
    w.host.set_locked(Some(false));
    // With nothing on screen the idle time does not matter (the same rule as before for a clear screen), and keys are allowed.
    w.api.set_layers(Layers {
        video_input: true,
        ..Layers::default()
    });
    w.host.set_idle(Some(0));
    let clear = steps(&w).await.expect("a clear screen");
    assert!(!clear.guard.live() && clear.guard.keys_allowed());
}

#[tokio::test]
async fn a_layer_that_changes_during_a_step_stops_the_job_and_clears_nothing() {
    let w = world();
    let mut steps = steps(&w).await.unwrap();
    // A slide goes live while the step runs.
    w.api.change_after_screen_steps(
        Some(Layers {
            media: true,
            slide: true,
            video_input: true,
            ..Layers::default()
        }),
        None,
    );
    let cur = now(&w).await;
    let stopped = steps.move_entry(&cur, 4, 0).await.unwrap_err();
    assert!(
        stopped.0.contains("showed media")
            && stopped.0.contains("slides")
            && stopped.0.contains("cleared nothing"),
        "{stopped}"
    );
    // The step itself was made (and proven); the job did not go on and nothing was cleared.
    assert_eq!(steps.steps, 1);
    assert!(w.api.layers().await.unwrap().slide && w.api.layers().await.unwrap().media);
    let again = steps.move_entry(&now(&w).await, 0, 3).await.unwrap_err();
    assert!(again.0.contains("cleared nothing"));
    assert_eq!(steps.steps, 1, "the next step was not made");
}

#[tokio::test]
async fn a_slide_number_that_changes_during_a_step_stops_the_job() {
    let w = world();
    assert!(w.api.open_presentation("A"));
    let mut steps = steps(&w).await.unwrap();
    w.api.change_after_screen_steps(None, Some(3));
    let stopped = steps.move_entry(&now(&w).await, 4, 0).await.unwrap_err();
    assert!(stopped.0.contains("the slide changed"), "{stopped}");
}

#[tokio::test]
async fn a_pointer_that_was_moved_between_two_steps_stops_before_the_next_step() {
    let w = world();
    w.host.set_pointer(vec![
        Some((100, 100)), // when the job starts
        Some((100, 100)), // before step 1
        Some((130, 841)), // after step 1: where the step left it
        Some((400, 20)),  // before step 2: a person moved it
    ]);
    let mut steps = steps(&w).await.unwrap();
    let cur = steps.move_entry(&now(&w).await, 4, 0).await.unwrap();
    let stopped = steps.remove_entry(&cur, 1).await.unwrap_err();
    assert!(
        stopped.0.contains("someone is using the computer"),
        "{stopped}"
    );
    assert_eq!(
        w.host.row_steps().len(),
        1,
        "the second step was never pressed"
    );
}

#[tokio::test]
async fn a_delete_with_an_unknown_result_is_read_back_and_never_repeated() {
    let w = world();
    let mut steps = steps(&w).await.unwrap();
    let cur = now(&w).await;
    // The press timed out and nothing was deleted: stop; the host was asked ONCE.
    w.host.on_row_step(|_| {
        Err(LinkError::Timeout(
            "ProPresenter's screen was too slow".into(),
        ))
    });
    let stopped = steps.remove_entry(&cur, 1).await.unwrap_err();
    assert!(
        stopped.0.contains("never tried twice") && stopped.0.contains("A:Full")
            || stopped.0.contains("1. A [Full]"),
        "{stopped}"
    );
    assert_eq!(w.host.row_steps().len(), 1);
    assert_eq!(now(&w).await, cur);
    // That job is over, and a step that went wrong explains nothing: the next one waits until the computer was left alone.
    assert!(steps.remove_entry(&cur, 1).await.is_err());
    assert_eq!(w.host.row_steps().len(), 1);
    w.host.set_idle(Some(3600));
    // The press timed out but the row IS gone: the read-back says so and the job goes on.
    let api = w.api.clone();
    w.host.on_row_step(move |step| {
        let _ = api.screen_step(step);
        Err(LinkError::Timeout(
            "ProPresenter's screen was too slow".into(),
        ))
    });
    let after = steps.remove_entry(&cur, 1).await.unwrap();
    assert_eq!(after.len(), cur.len() - 1);
    // The wrong row was deleted: stop and say what is there.
    let api = w.api.clone();
    w.host.on_row_step(move |step| {
        if let RowStep::Remove(row) = step {
            let mut other = row.clone();
            other.position = 0;
            other.name = row.rows[0].clone();
            let _ = api.screen_step(&RowStep::Remove(other));
        }
        Ok(None)
    });
    let cur = now(&w).await;
    let stopped = steps.remove_entry(&cur, 2).await.unwrap_err();
    assert!(
        stopped.0.contains("reads") && stopped.0.contains("stopped"),
        "{stopped}"
    );
}

#[tokio::test]
async fn a_menu_entry_that_is_missing_is_an_error_that_says_so_and_nothing_changes() {
    let w = world();
    let mut steps = steps(&w).await.unwrap();
    let cur = now(&w).await;
    w.host.on_row_step(|_| {
        Err(LinkError::Screen {
            step: "choose Delete in the row's menu".into(),
            message: "The menu has no entry deleteMenuAction: (it has: Duplicate / Copy), so nothing was pressed.".into(),
        })
    });
    let stopped = steps.remove_entry(&cur, 1).await.unwrap_err();
    assert!(
        stopped
            .0
            .contains("The menu has no entry deleteMenuAction:"),
        "{stopped}"
    );
    assert_eq!(now(&w).await, cur);
}

#[tokio::test]
async fn names_that_repeat_are_moved_and_removed_by_their_place() {
    let host = Arc::new(FakeHost::new().with_file("Songs", "H.pro", &song("H", None)));
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    api.keep_chosen_arrangements(true);
    api.wire_screen();
    let h = |arrangement: &str| {
        FakeApi::presentation_item(&entry_uuid("Songs", "H.pro"), "H", arrangement, 0.0)
    };
    let playlist = api.add_playlist(
        "Sunday",
        None,
        vec![
            h("Full"),
            FakeApi::header_item("M", 0.1),
            h("Playback"),
            h(""),
        ],
    );
    let guard = Guard::begin(&*host, &*api).await.unwrap();
    let mut steps = Steps::new(&*host, &*api, guard, &playlist, "Sunday");
    steps.settle = settle();
    let cur = entries(
        api.playlist(&playlist).await.unwrap()["items"]
            .as_array()
            .unwrap(),
    );
    // The LAST H goes to the front: its own arrangement (Master) goes with it.
    let cur = steps.move_entry(&cur, 3, 0).await.unwrap();
    assert_eq!(words(&cur), ["H:", "H:Full", "M:", "H:Playback"]);
    let cur = steps.remove_entry(&cur, 1).await.unwrap();
    assert_eq!(words(&cur), ["H:", "M:", "H:Playback"]);
}

#[tokio::test]
async fn a_long_move_that_does_not_fit_the_panel_is_made_in_shorter_drags() {
    let w = world();
    let api = w.api.clone();
    // The panel shows three rows: a drag over more than two places is answered with the script's FIT.
    w.host.on_row_step(move |step| {
        if let RowStep::Move(m) = step {
            if m.target.abs_diff(m.row.position) > 2 {
                return Err(LinkError::Screen {
                    step: "work out the drag".into(),
                    message: "FIT: the row and the row it goes next to do not fit on the playlist panel's screen together, so it was not moved.".into(),
                });
            }
        }
        api.screen_step(step)
    });
    let mut steps = steps(&w).await.unwrap();
    let cur = steps.move_entry(&now(&w).await, 4, 0).await.unwrap();
    assert_eq!(
        words(&cur),
        ["D (1):Playback", "A:Full", "B:Playback", "C:", "Mid:"]
    );
    let drags: Vec<_> = w
        .host
        .row_steps()
        .into_iter()
        .filter_map(|s| match s {
            RowStep::Move(m) => Some((m.row.position, m.target, m.side)),
            _ => None,
        })
        .collect();
    // 4 -> 0 does not fit; 4 -> 2 does; then 2 -> 0 does.
    assert_eq!(
        drags,
        [
            (4, 0, RowSide::Before),
            (4, 2, RowSide::Before),
            (2, 0, RowSide::Before)
        ]
    );
}

#[tokio::test]
async fn the_playlist_write_is_proven_safe_only_when_every_file_selects_the_arrangement_shown() {
    let w = world();
    let items = w.api.playlist(&w.playlist).await.unwrap()["items"]
        .as_array()
        .unwrap()
        .clone();
    // A has Full chosen but its file selects none: the write would reset it.
    let unproven = put_loses_nothing(&*w.host, &*w.api, &items)
        .await
        .unwrap_err();
    assert!(
        unproven.contains("\"A\"") && unproven.contains("\"B\""),
        "{unproven}"
    );
    // Only the Playback copy (its file selects Playback) and a header: proven.
    let safe: Vec<Value> = vec![items[3].clone(), items[4].clone()];
    assert_eq!(put_loses_nothing(&*w.host, &*w.api, &safe).await, Ok(()));
    // C (a person chose Master, blank, and the file selects nothing) is proven too.
    let blank: Vec<Value> = vec![items[2].clone()];
    assert_eq!(put_loses_nothing(&*w.host, &*w.api, &blank).await, Ok(()));
    // A file that cannot be found is not proven.
    let mut ghost = items[2].clone();
    ghost["id"]["uuid"] = Value::String("DEADBEEF-0000-4000-8000-000000000000".into());
    ghost["presentation_info"]["presentation_uuid"] = ghost["id"]["uuid"].clone();
    assert!(put_loses_nothing(&*w.host, &*w.api, &[ghost])
        .await
        .is_err());
    // Writing it does lose them: the fake does what the rig did.
    w.api.put_playlist(&w.playlist, &items).await.unwrap();
    let after = now(&w).await;
    assert_eq!(
        lost_arrangements(&entries(&items), &after)
            .iter()
            .map(|(at, was, is)| (*at, was.clone(), is.clone()))
            .collect::<Vec<_>>(),
        [
            (0, "Full".to_string(), String::new()),
            (1, "Playback".to_string(), String::new())
        ]
    );
}

#[test]
fn the_plan_and_the_words_for_a_list() {
    let entry = |name: &str, arrangement: &str| Entry {
        kind: "presentation".into(),
        name: name.into(),
        uuid: String::new(),
        arrangement: arrangement.into(),
    };
    assert_eq!(
        describe(&[entry("A", "Full"), entry("B", "")]),
        "1. A [Full]; 2. B"
    );
    let plan = plan_moves(&[1, 2, 0]);
    let mut cur = vec![0, 1, 2];
    for mv in plan {
        let (from, to) = place_of(&cur, mv);
        cur = moved(&cur, from, to);
    }
    assert_eq!(cur, [1, 2, 0]);
}

/// Add to first clicks the song's library. That click moves the pointer, and with something live it was taken for a person's: every
/// add on a live screen stopped itself.
#[tokio::test]
async fn an_add_with_a_video_live_does_not_take_its_own_library_click_for_a_person() {
    let w = world();
    let mut steps = steps(&w).await.unwrap();
    let cur = now(&w).await;
    let cur = steps.remove_entry(&cur, 4).await.unwrap();
    let cur = steps.add_entry(&cur, "Playback", "D (1)", 2).await.unwrap();
    assert_eq!(cur.last().unwrap().name, "D (1)");
}

/// A person who moved the pointer before the add is still seen, and then nothing is clicked, the library included.
#[tokio::test]
async fn an_add_sees_a_moved_pointer_before_it_clicks_the_library() {
    let w = world();
    let mut steps = steps(&w).await.unwrap();
    let cur = now(&w).await;
    w.host.set_pointer(vec![Some((700, 700))]);
    let stopped = steps
        .add_entry(&cur, "Songs", "A", 2)
        .await
        .expect_err("someone is using the computer");
    assert!(
        stopped.0.contains("someone is using the computer"),
        "{stopped}"
    );
    assert_eq!(words(&now(&w).await), words(&cur));
    assert!(!w
        .host
        .calls()
        .iter()
        .any(|c| c.starts_with("select_library")));
}

/// The rig, 2026-12-25: the undo right after an arrange was refused because "someone used this computer 12 seconds ago". It was
/// StagePilot's own last click.
#[tokio::test]
async fn a_second_job_right_after_the_first_does_not_take_stagepilots_own_click_for_a_person() {
    let w = world();
    let mut first = steps(&w).await.unwrap();
    let cur = now(&w).await;
    first.move_entry(&cur, 4, 0).await.unwrap();
    // The system counts StagePilot's own click.
    w.host.set_idle(Some(0));
    let mut second = steps(&w).await.expect("nobody was here");
    let cur = now(&w).await;
    second.move_entry(&cur, 0, 4).await.unwrap();
    // The pointer is somewhere else: somebody moved it.
    w.host.set_pointer(vec![Some((700, 700))]);
    let refused = steps(&w).await.err().expect("refused");
    assert!(refused.contains("someone used this computer"), "{refused}");
}

/// A key pressed after StagePilot's last step is a person's, although the pointer did not move: seen before the next step and by the
/// next job.
#[tokio::test]
async fn a_key_pressed_after_the_last_step_is_a_persons() {
    let w = world();
    let mut job = steps(&w).await.unwrap();
    let cur = now(&w).await;
    let cur = job.move_entry(&cur, 4, 0).await.unwrap();
    let pointer = w.host.pointer_position().await.unwrap();
    let long_ago = std::time::Instant::now() - std::time::Duration::from_secs(20);
    w.host.note_own_input(OwnInput {
        at: long_ago,
        pointer,
    });
    w.host.set_idle(Some(5));
    let stopped = job.move_entry(&cur, 0, 4).await.expect_err("stopped");
    assert!(stopped.0.contains("5 seconds ago"), "{stopped}");
    assert_eq!(words(&now(&w).await), words(&cur));
    let refused = steps(&w).await.err().expect("refused");
    assert!(refused.contains("5 seconds ago"), "{refused}");
    // Nothing since that step: it was StagePilot's.
    w.host.set_idle(Some(20));
    assert!(steps(&w).await.is_ok());
}
