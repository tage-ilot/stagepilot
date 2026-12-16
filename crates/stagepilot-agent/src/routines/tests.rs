//! The rules of routines and guarded auto-run, one test per rule. Each of these fails when the code
//! that enforces its rule is removed (see the mutation list in the pull request).

use super::*;
use crate::{
    journal::Context,
    proposals::{Created, NewProposal, NewStep, Preview, ProposalStatus, StepStatus},
    tokens::Scope,
};

const NOTE: &str = "Standing note.";
const POLICY: Policy = Policy {
    standing: &[(ADD_SONGS, NOTE)],
};
const T0: i64 = 1_000_000;
const WEEK: i64 = 7 * 86_400;
const HOUR: i64 = 3_600;

struct W {
    s: std::sync::Arc<Store>,
    token: i64,
}

/// Something that spoils a ready routine, and a change to a request's steps.
type Spoil = Box<dyn Fn(&W, &str, i64)>;
type Reshape = Box<dyn Fn(&mut Vec<NewStep>)>;

fn w() -> W {
    let s = Store::open(None).unwrap();
    // "Allow agentic routines" is off until a person turns it on; these tests are about what happens after.
    s.set_routines_global(true, T0).unwrap();
    let token = s
        .create("AI", Scope::Propose, None, T0)
        .ok()
        .unwrap()
        .token
        .id;
    W {
        s: std::sync::Arc::new(s),
        token,
    }
}

fn preview(tool: &str) -> Preview {
    Preview {
        summary: format!("Do {tool}"),
        changes: vec![],
        warnings: if tool == ADD_SONGS {
            vec![NOTE.into()]
        } else {
            vec![]
        },
        writes_external: tool == ADD_SONGS,
        content_digest: None,
    }
}

fn step(tool: &str, args: Value) -> NewStep {
    NewStep {
        tool: tool.into(),
        args: args.as_object().cloned().unwrap(),
        why: "Because".into(),
        preview: preview(tool),
    }
}

fn steps(plan: &str, titles: &[&str]) -> Vec<NewStep> {
    vec![
        step(
            SELECT_PLAN,
            json!({"plan_id": plan, "service_type_id": "ST"}),
        ),
        step(
            ADD_SONGS,
            json!({"playlist_id": "pl1", "after_header": "Worship", "titles": titles}),
        ),
        step(AUTO_PRESENTER, json!({"enabled": true})),
    ]
}

fn context() -> Context {
    Context::new(Some("ST"), 20_000, Some("9:00 AM"), "Sunday service")
}

fn make(w: &W, steps: Vec<NewStep>, routine: Option<RoutineRef>, now: i64) -> Created {
    let title = routine
        .as_ref()
        .map_or("Sunday".to_string(), |r| r.name.clone());
    let made =
        w.s.create_proposal(
            NewProposal {
                token_id: w.token,
                agent_name: "AI".into(),
                title,
                reason: "Usual".into(),
                sources: vec![],
                steps,
                routine,
            },
            now,
        )
        .unwrap();
    w.s.set_proposal_context(&made.id, &context());
    made
}

/// Run whatever a person approved, to the end.
fn execute(s: &Store, now: i64, ok: bool) -> String {
    let run = s.claim_next(now).unwrap().expect("something is approved");
    for step in run.steps.iter().filter(|x| x.status != "removed") {
        s.step_begin(&run.id, step.idx, now).unwrap();
        let (status, text) = if ok {
            (StepStatus::Done, "ok")
        } else {
            (StepStatus::Failed, "no")
        };
        s.step_end(&run.id, step.idx, status, &json!({"message": text}), now)
            .unwrap();
        if !ok {
            break;
        }
    }
    s.skip_rest(&run.id).unwrap();
    let end = if ok {
        ProposalStatus::Done
    } else {
        ProposalStatus::Failed
    };
    s.finish(&run.id, end, "x", now).unwrap();
    run.id
}

fn done_plain(w: &W, st: Vec<NewStep>, now: i64) -> String {
    let made = make(w, st, None, now);
    w.s.approve(&made.id, Some(&made.digest), &[], now).unwrap();
    execute(&w.s, now, true)
}

fn routine_named(w: &W, name: &str, now: i64) -> String {
    let id = done_plain(w, steps("P1", &["A", "B"]), now);
    w.s.create_routine(&id, name, &["plan".into(), "songs".into()], now)
        .unwrap()
}

fn values(plan: &str, titles: &[&str]) -> Map<String, Value> {
    json!({"plan_id": plan, "titles": titles})
        .as_object()
        .cloned()
        .unwrap()
}

fn ask(w: &W, rid: &str, plan: &str, titles: &[&str], now: i64) -> Created {
    let run =
        w.s.plan_run(rid, None, &values(plan, titles), now)
            .unwrap()
            .unwrap();
    let st = run
        .steps
        .iter()
        .map(|(tool, args, _)| NewStep {
            tool: tool.clone(),
            args: args.clone(),
            why: "Because".into(),
            preview: preview(tool),
        })
        .collect();
    make(w, st, Some(run.routine), now)
}

/// Any steps at all, linked to the routine as it is now (what a hostile or buggy caller could make).
fn raw(w: &W, rid: &str, st: Vec<NewStep>, now: i64) -> Created {
    let view = w.s.routines(now).unwrap();
    let r = view.routines.iter().find(|r| r.id == rid).unwrap();
    make(
        w,
        st,
        Some(RoutineRef {
            id: rid.into(),
            version: r.version,
            name: r.name.clone(),
        }),
        now,
    )
}

fn human_run(w: &W, rid: &str, plan: &str, now: i64) {
    let made = ask(w, rid, plan, &["A", "B"], now);
    w.s.approve(&made.id, Some(&made.digest), &[], now).unwrap();
    execute(&w.s, now, true);
}

fn turn_on(w: &W, rid: &str, now: i64) {
    let digest =
        w.s.routines(now)
            .unwrap()
            .routines
            .iter()
            .find(|r| r.id == rid)
            .unwrap()
            .confirm
            .digest
            .clone();
    w.s.set_auto_run(rid, true, Some(&digest), "dashboard", now)
        .unwrap();
}

fn on(w: &W, rid: &str) -> bool {
    w.s.routines(T0)
        .unwrap()
        .routines
        .iter()
        .find(|r| r.id == rid)
        .unwrap()
        .auto_run
}

/// A routine with three runs a person approved as shown, and auto-run on. Returns the time of the
/// next run.
fn ready() -> (W, String, i64) {
    let w = w();
    let rid = routine_named(&w, "Sunday service", T0);
    for n in 1..=3 {
        human_run(&w, &rid, &format!("P{}", n + 1), T0 + WEEK * n);
    }
    turn_on(&w, &rid, T0 + WEEK * 3);
    (w, rid, T0 + WEEK * 4)
}

fn auto(w: &W, id: &str, now: i64) -> Auto {
    w.s.auto_approve(id, &POLICY, now).unwrap()
}

fn status(w: &W, id: &str, now: i64) -> String {
    w.s.proposal(id, None, now).unwrap().unwrap().status
}

fn waits(answer: Auto, reason: &str) {
    match answer {
        Auto::Waiting(text) => assert!(text.contains(reason), "waiting for another reason: {text}"),
        other => panic!("expected to wait because \"{reason}\", got {other:?}"),
    }
}

// ---- rule 1: a routine comes only from a request a person approved and that finished -------------

#[test]
fn rule1_only_a_finished_request_a_person_approved_becomes_a_routine() {
    let w = w();
    let vars: Vec<String> = vec![];
    // Waiting, rejected, withdrawn and failed requests are never a routine.
    let waiting = make(&w, steps("P1", &["A"]), None, T0);
    assert!(matches!(
        w.s.create_routine(&waiting.id, "x", &vars, T0),
        Err(RoutineError::Conflict(_))
    ));
    w.s.reject(&waiting.id, None, T0).unwrap();
    assert!(matches!(
        w.s.create_routine(&waiting.id, "x", &vars, T0),
        Err(RoutineError::Conflict(_))
    ));
    let withdrawn = make(&w, steps("P2", &["A"]), None, T0);
    w.s.cancel(&withdrawn.id, w.token, T0).unwrap();
    assert!(matches!(
        w.s.create_routine(&withdrawn.id, "x", &vars, T0),
        Err(RoutineError::Conflict(_))
    ));
    let failing = make(&w, steps("P3", &["A"]), None, T0);
    w.s.approve(&failing.id, Some(&failing.digest), &[], T0)
        .unwrap();
    execute(&w.s, T0, false);
    assert!(matches!(
        w.s.create_routine(&failing.id, "x", &vars, T0),
        Err(RoutineError::Conflict(_))
    ));
    // One that ran only part of the way (first step done, second failed) is not finished either.
    let half = make(&w, steps("P3b", &["A"]), None, T0);
    w.s.approve(&half.id, Some(&half.digest), &[], T0).unwrap();
    let run = w.s.claim_next(T0).unwrap().unwrap();
    w.s.step_begin(&run.id, 0, T0).unwrap();
    w.s.step_end(&run.id, 0, StepStatus::Done, &json!({"message": "ok"}), T0)
        .unwrap();
    w.s.step_begin(&run.id, 1, T0).unwrap();
    w.s.step_end(
        &run.id,
        1,
        StepStatus::Failed,
        &json!({"message": "no"}),
        T0,
    )
    .unwrap();
    w.s.skip_rest(&run.id).unwrap();
    w.s.finish(&run.id, ProposalStatus::Partial, "x", T0)
        .unwrap();
    assert_eq!(status(&w, &half.id, T0), "partial");
    assert!(matches!(
        w.s.create_routine(&half.id, "x", &vars, T0),
        Err(RoutineError::Conflict(_))
    ));
    // A finished one copies exactly what ran: a step the person removed is not copied.
    let made = make(&w, steps("P4", &["A", "B"]), None, T0);
    w.s.approve(&made.id, Some(&made.digest), &[2], T0).unwrap();
    execute(&w.s, T0, true);
    let rid = w.s.create_routine(&made.id, "Sunday", &vars, T0).unwrap();
    let run = w.s.plan_run(&rid, None, &Map::new(), T0).unwrap().unwrap();
    let want = steps("P4", &["A", "B"]);
    assert_eq!(run.steps.len(), 2);
    for ((tool, args, _), step) in run.steps.iter().zip(&want) {
        assert_eq!((tool, args), (&step.tool, &step.args));
    }
    // Names are plain, unique, and at most 20 routines.
    assert!(matches!(
        w.s.create_routine(&made.id, "  ", &vars, T0),
        Err(RoutineError::Invalid(_))
    ));
    assert!(matches!(
        w.s.create_routine(&made.id, "SUNDAY", &vars, T0),
        Err(RoutineError::Conflict(_))
    ));
    for n in 1..MAX_ROUTINES {
        w.s.create_routine(&made.id, &format!("Routine {n}"), &vars, T0)
            .unwrap();
    }
    assert!(matches!(
        w.s.create_routine(&made.id, "One too many", &vars, T0),
        Err(RoutineError::Conflict(_))
    ));
}

#[test]
fn rule1_a_run_a_routine_started_is_not_saved_as_a_routine() {
    let (w, rid, t) = ready();
    let made = ask(&w, &rid, "P9", &["A", "B"], t);
    assert_eq!(auto(&w, &made.id, t), Auto::Approved);
    execute(&w.s, t, true);
    assert!(matches!(
        w.s.create_routine(&made.id, "Copy", &[], t),
        Err(RoutineError::Conflict(_))
    ));
}

// ---- rule 2: only the fixed allow-list may vary --------------------------------------------------

#[test]
fn rule2_a_person_may_only_let_the_ai_fill_in_allow_listed_parts() {
    let w = w();
    let id = done_plain(&w, steps("P1", &["A"]), T0);
    for bad in [
        vec!["playlist"],
        vec!["after_header"],
        vec!["setlist"],
        vec!["Plan"],
        vec![""],
    ] {
        let bad: Vec<String> = bad.into_iter().map(String::from).collect();
        assert!(
            matches!(
                w.s.create_routine(&id, "x", &bad, T0),
                Err(RoutineError::Invalid(_))
            ),
            "{bad:?}"
        );
    }
    // "setlist" is a real part, but this routine has no step where it could change.
    assert!(matches!(
        w.s.create_routine(&id, "x", &["setlist".to_string()], T0),
        Err(RoutineError::Invalid(_))
    ));
    let rid =
        w.s.create_routine(
            &id,
            "x",
            &["songs".into(), "plan".into(), "plan".into()],
            T0,
        )
        .unwrap();
    assert_eq!(w.s.routines(T0).unwrap().routines[0].variable.len(), 2);
    assert!(matches!(
        w.s.set_routine_variable(&rid, &["playlist".to_string()], T0),
        Err(RoutineError::Invalid(_))
    ));
}

#[test]
fn rule2_values_fill_only_the_variable_parts_and_every_fixed_value_stays() {
    let w = w();
    let rid = routine_named(&w, "Sunday", T0);
    let run = |values: Value| {
        w.s.plan_run(&rid, None, values.as_object().unwrap(), T0)
            .unwrap()
    };
    // Fixed fields, unknown fields, and a part left out or doubled are refused with a plain message.
    for bad in [
        json!({"plan_id": "P2", "titles": ["A"], "playlist_id": "other"}),
        json!({"plan_id": "P2", "titles": ["A"], "after_header": "Intro"}),
        json!({"plan_id": "P2", "titles": ["A"], "service_type_id": "X"}),
        json!({"plan_id": "P2", "titles": ["A"], "enabled": false}),
        json!({"plan_id": "P2", "titles": ["A"], "fallbacks": {}}),
        json!({"plan_id": "P2", "titles": ["A"], "bogus": 1}),
        json!({"titles": ["A"]}),
        json!({"plan_id": "P2"}),
        json!({"plan_id": "P2", "date": "2026-12-20", "titles": ["A"]}),
        json!({"plan_id": "P2", "titles": ["A"], "content_ids": [1]}),
        json!({}),
    ] {
        assert!(
            matches!(run(bad.clone()), Err(RunRefusal::Invalid(_))),
            "{bad}"
        );
    }
    // Sizes and shapes are capped before anything is built.
    let many: Vec<String> = (0..51).map(|n| format!("Song {n}")).collect();
    let long = "x".repeat(121);
    for bad in [
        json!({"plan_id": "P2", "titles": many}),
        json!({"plan_id": "P2", "titles": [long]}),
        json!({"plan_id": "P2", "titles": []}),
        json!({"plan_id": 7, "titles": ["A"]}),
        json!({"plan_id": "P2", "titles": "A"}),
        json!({"plan_id": "", "titles": ["A"]}),
        json!({"plan_id": "x".repeat(129), "titles": ["A"]}),
    ] {
        assert!(
            matches!(run(bad.clone()), Err(RunRefusal::Invalid(_))),
            "{bad}"
        );
    }
    let ok = run(json!({"date": "2026-12-20", "titles": ["New", "Songs"]})).unwrap();
    assert_eq!(
        ok.steps[0].1,
        json!({"date": "2026-12-20", "service_type_id": "ST"})
            .as_object()
            .cloned()
            .unwrap()
    );
    assert_eq!(
        ok.steps[1].1,
        json!({"playlist_id": "pl1", "after_header": "Worship", "titles": ["New", "Songs"]})
            .as_object()
            .cloned()
            .unwrap()
    );
    assert_eq!(
        ok.steps[2].1,
        json!({"enabled": true}).as_object().cloned().unwrap()
    );
    // A part a person did not release stays fixed: the AI cannot change it.
    w.s.set_routine_variable(&rid, &["plan".to_string()], T0)
        .unwrap();
    assert!(matches!(
        w.s.plan_run(
            &rid,
            None,
            values_of(json!({"plan_id": "P2", "titles": ["A"]})),
            T0
        )
        .unwrap(),
        Err(RunRefusal::Invalid(_))
    ));
    assert!(w
        .s
        .plan_run(&rid, None, values_of(json!({"plan_id": "P2"})), T0)
        .unwrap()
        .is_ok());
}

fn values_of(value: Value) -> &'static Map<String, Value> {
    Box::leak(Box::new(value.as_object().cloned().unwrap()))
}

// ---- rule 3: what the AI sees and what a run is built from ----------------------------------------

#[test]
fn rule3_a_missing_turned_off_or_changed_routine_is_a_plain_answer() {
    let w = w();
    let rid = routine_named(&w, "Sunday", T0);
    let ok = values("P2", &["A"]);
    assert!(matches!(
        w.s.plan_run(&"0".repeat(32), None, &ok, T0).unwrap(),
        Err(RunRefusal::Unavailable(_))
    ));
    assert!(w.s.plan_run(&rid, Some(1), &ok, T0).unwrap().is_ok());
    assert!(matches!(
        w.s.plan_run(&rid, Some(2), &ok, T0).unwrap(),
        Err(RunRefusal::Unavailable(_))
    ));
    w.s.set_routine_enabled(&rid, false, T0).unwrap();
    assert!(matches!(
        w.s.plan_run(&rid, None, &ok, T0).unwrap(),
        Err(RunRefusal::Unavailable(_))
    ));
    assert!(
        w.s.agent_routines(T0).unwrap().is_empty(),
        "a turned-off routine is not offered"
    );
}

#[test]
fn rule3_the_ai_sees_words_and_what_to_supply_but_not_fixed_values() {
    let w = w();
    let _ = routine_named(&w, "Sunday", T0);
    let list = w.s.agent_routines(T0).unwrap();
    let text = serde_json::to_string(&list).unwrap();
    assert!(
        text.contains("Add the songs after \\\"Worship\\\" (your AI picks them each time)"),
        "{text}"
    );
    for fixed in ["pl1", "ST", "service_type_id", "playlist_id"] {
        assert!(!text.contains(fixed), "{fixed} leaked: {text}");
    }
    let needs = &list[0].needs;
    assert_eq!(
        needs.iter().map(|n| n.name).collect::<Vec<_>>(),
        ["plan", "songs"]
    );
    assert_eq!(needs[0].example, json!({"plan_id": "P1"}));
    assert!(!list[0].auto_run && list[0].last_run.is_none());
}

// ---- rule 4: the conditions of an automatic approval -----------------------------------------------

#[test]
fn rule4_the_baseline_is_approved_automatically_by_a_routine_not_a_person() {
    let (w, rid, t) = ready();
    let made = ask(&w, &rid, "P9", &["A", "B"], t);
    assert_eq!(auto(&w, &made.id, t), Auto::Approved);
    let view = w.s.proposal(&made.id, None, t).unwrap().unwrap();
    assert_eq!(view.status, "approved");
    let events: Vec<_> = view.events.iter().map(|e| e.detail.clone()).collect();
    assert!(
        events
            .iter()
            .any(|e| e.contains("Approved automatically by your routine (Sunday service)")),
        "{events:?}"
    );
    assert!(
        !events.iter().any(|e| e == "Approved as proposed."),
        "{events:?}"
    );
    assert!(view
        .routine
        .as_ref()
        .is_some_and(|r| r.auto && r.name == "Sunday service"));
    // Evaluating it again changes nothing: it is no longer waiting.
    assert_eq!(auto(&w, &made.id, t), Auto::Skipped);
}

#[test]
fn rule4_a_request_that_did_not_come_from_a_routine_is_never_approved_by_one() {
    let (w, _, t) = ready();
    // The same steps through the ordinary path (what propose_setup makes): no link, so no auto-run.
    let plain = make(&w, steps("P9", &["A", "B"]), None, t);
    assert_eq!(auto(&w, &plain.id, t), Auto::Skipped);
    assert_eq!(status(&w, &plain.id, t), "pending");
}

#[test]
fn rule4a_it_waits_unless_auto_run_is_on_and_nothing_stops_it() {
    // Control: ready() approves.
    let scenarios: Vec<(&str, Spoil, &str)> = vec![
        (
            "auto-run is off",
            Box::new(|w, rid, t| w.s.set_auto_run(rid, false, None, "x", t).unwrap()),
            "not switched on",
        ),
        (
            "global switch is off",
            Box::new(|w, _, t| w.s.set_routines_global(false, t).unwrap()),
            "switched off",
        ),
        (
            "paused",
            Box::new(|w, _, t| w.s.set_paused(true, t).unwrap()),
            "paused",
        ),
        (
            "token revoked",
            Box::new(|w, _, t| {
                w.s.revoke(w.token, t).unwrap();
            }),
            "access was removed",
        ),
        (
            "routine turned off",
            Box::new(|w, rid, t| w.s.set_routine_enabled(rid, false, t).unwrap()),
            "turned off",
        ),
        (
            "routine edited between propose and evaluate",
            Box::new(|w, rid, t| {
                w.s.set_routine_variable(rid, &["plan".to_string()], t)
                    .unwrap()
            }),
            "was changed",
        ),
        (
            "routine deleted",
            Box::new(|w, rid, t| w.s.delete_routine(rid, t).unwrap()),
            "removed",
        ),
    ];
    for (name, change, because) in scenarios {
        let (w, rid, t) = ready();
        let made = ask(&w, &rid, "P9", &["A", "B"], t);
        change(&w, &rid, t);
        let answer = auto(&w, &made.id, t);
        assert!(
            matches!(&answer, Auto::Waiting(r) if r.contains(because)),
            "{name}: {answer:?}"
        );
        assert_eq!(status(&w, &made.id, t), "pending", "{name}");
    }
}

#[test]
fn rule4a_a_token_that_expired_or_may_only_read_cannot_have_a_run_approved() {
    let (w, rid, t) = ready();
    let short =
        w.s.create("Short", Scope::Propose, Some(t + 10), t)
            .ok()
            .unwrap()
            .token
            .id;
    let reader =
        w.s.create("Reader", Scope::Read, None, t)
            .ok()
            .unwrap()
            .token
            .id;
    for (token, because) in [(short, "expired"), (reader, "only read")] {
        let run =
            w.s.plan_run(&rid, None, &values("P9", &["A", "B"]), t)
                .unwrap()
                .unwrap();
        let st = run
            .steps
            .iter()
            .map(|(tool, args, _)| NewStep {
                tool: tool.clone(),
                args: args.clone(),
                why: "Because".into(),
                preview: preview(tool),
            })
            .collect();
        let made =
            w.s.create_proposal(
                NewProposal {
                    token_id: token,
                    agent_name: "AI".into(),
                    title: "Sunday service".into(),
                    reason: "r".into(),
                    sources: vec![],
                    steps: st,
                    routine: Some(run.routine),
                },
                t,
            )
            .unwrap();
        // A while later, for the one that expires.
        waits(auto(&w, &made.id, t + 20), because);
        w.s.cancel(&made.id, token, t + 20).unwrap();
    }
}

#[test]
fn rule4b_every_step_and_every_fixed_value_must_be_as_approved() {
    let (w, rid, t) = ready();
    let good = || steps("P9", &["A", "B"]);
    let mut cases: Vec<(&str, Vec<NewStep>)> = Vec::new();
    // A fixed value changed.
    let mut s = good();
    s[1].args.insert("playlist_id".into(), json!("other"));
    cases.push(("fixed playlist", s));
    let mut s = good();
    s[1].args.insert("after_header".into(), json!("Intro"));
    cases.push(("fixed header", s));
    let mut s = good();
    s[0].args.insert("service_type_id".into(), json!("OTHER"));
    cases.push(("fixed service type", s));
    let mut s = good();
    s[2].args.insert("enabled".into(), json!(false));
    cases.push(("fixed switch", s));
    // A fixed value added or taken away.
    let mut s = good();
    s[1].args.insert("fallbacks".into(), json!({}));
    cases.push(("extra fixed key", s));
    let mut s = good();
    s[0].args.remove("service_type_id");
    cases.push(("missing fixed key", s));
    // The steps themselves: one added, one removed, two swapped, one replaced.
    let mut s = good();
    s.push(step(RELOAD_PLAN, json!({})));
    cases.push(("added step", s));
    let mut s = good();
    s.pop();
    cases.push(("removed step", s));
    let mut s = good();
    s.swap(1, 2);
    cases.push(("reordered steps", s));
    let mut s = good();
    s[2] = step(RELOAD_PLAN, json!({}));
    cases.push(("different tool", s));
    // The part the AI fills in must be present exactly once.
    let mut s = good();
    s[0].args.insert("date".into(), json!("2026-12-20"));
    cases.push(("plan twice", s));
    let mut s = good();
    s[0].args.remove("plan_id");
    cases.push(("no plan", s));
    for (name, st) in cases {
        let made = raw(&w, &rid, st, t);
        let answer = auto(&w, &made.id, t);
        let Auto::Waiting(reason) = &answer else {
            panic!("{name}: {answer:?}");
        };
        if [
            "added step",
            "removed step",
            "reordered steps",
            "different tool",
        ]
        .contains(&name)
        {
            assert!(
                reason.contains("not the same as the ones you approved"),
                "{name}: {reason}"
            );
        }
        assert_eq!(status(&w, &made.id, t), "pending", "{name}");
        w.s.cancel(&made.id, w.token, t).unwrap();
    }
    // Control: the same steps with only the variable parts changed go ahead.
    let made = raw(&w, &rid, good(), t);
    assert_eq!(auto(&w, &made.id, t), Auto::Approved);
}

#[test]
fn rule4b_a_part_a_person_did_not_release_is_fixed_too() {
    let (w, rid, t) = ready();
    // Release only the plan: new songs are then not a variable part, so they differ from the saved ones.
    w.s.set_routine_variable(&rid, &["plan".to_string()], t)
        .unwrap();
    for n in 1..=3 {
        let made = raw(&w, &rid, steps(&format!("Q{n}"), &["A", "B"]), t + n);
        w.s.approve(&made.id, Some(&made.digest), &[], t + n)
            .unwrap();
        execute(&w.s, t + n, true);
    }
    turn_on(&w, &rid, t + 10);
    let other_songs = raw(&w, &rid, steps("Q9", &["Different"]), t + 20);
    waits(auto(&w, &other_songs.id, t + 20), "fixed in the routine");
    let same_songs = raw(&w, &rid, steps("Q9", &["A", "B"]), t + 21);
    assert_eq!(auto(&w, &same_songs.id, t + 21), Auto::Approved);
}

#[test]
fn rule4c_the_planning_center_lengths_step_never_runs_without_asking() {
    let w = w();
    let mut st = steps("P1", &["A", "B"]);
    st.push(step(UPDATE_LENGTHS, json!({})));
    let id = done_plain(&w, st, T0);
    let rid =
        w.s.create_routine(&id, "With lengths", &["plan".into(), "songs".into()], T0)
            .unwrap();
    // The list a person confirms says so, and nothing runs without asking.
    let view = w.s.routines(T0).unwrap();
    assert!(view.routines[0].confirm.runs_without_asking.is_empty());
    assert!(view.routines[0].confirm.still_waits[0].contains("Every run"));
    for n in 1..=3 {
        let made = ask_with_lengths(&w, &rid, &format!("P{}", n + 1), T0 + WEEK * n);
        w.s.approve(&made.id, Some(&made.digest), &[], T0 + WEEK * n)
            .unwrap();
        execute(&w.s, T0 + WEEK * n, true);
    }
    turn_on(&w, &rid, T0 + WEEK * 3);
    let made = ask_with_lengths(&w, &rid, "P9", T0 + WEEK * 4);
    waits(auto(&w, &made.id, T0 + WEEK * 4), "always waits");
    assert_eq!(status(&w, &made.id, T0 + WEEK * 4), "pending");
}

fn ask_with_lengths(w: &W, rid: &str, plan: &str, now: i64) -> Created {
    let run =
        w.s.plan_run(rid, None, &values(plan, &["A", "B"]), now)
            .unwrap()
            .unwrap();
    let st = run
        .steps
        .iter()
        .map(|(tool, args, _)| NewStep {
            tool: tool.clone(),
            args: args.clone(),
            why: "Because".into(),
            preview: preview(tool),
        })
        .collect();
    make(w, st, Some(run.routine), now)
}

#[test]
fn rule4d_a_new_warning_or_a_different_kind_of_change_keeps_it_waiting() {
    let (w, rid, t) = ready();
    // Standing notices alone are fine (the baseline). Anything else is news.
    let cases: Vec<(&str, Reshape)> = vec![
        (
            "a new warning",
            Box::new(|s| {
                s[0].preview
                    .warnings
                    .push("That service date is in the past.".into())
            }),
        ),
        (
            "a new warning next to the standing one",
            Box::new(|s| s[1].preview.warnings.push("Something new.".into())),
        ),
        (
            "the standing text under another tool",
            Box::new(|s| s[0].preview.warnings.push(NOTE.into())),
        ),
        (
            "now writes outside",
            Box::new(|s| s[0].preview.writes_external = true),
        ),
        (
            "no longer writes outside",
            Box::new(|s| s[1].preview.writes_external = false),
        ),
    ];
    for (name, change) in cases {
        let mut st = steps("P9", &["A", "B"]);
        change(&mut st);
        let made = raw(&w, &rid, st, t);
        let answer = auto(&w, &made.id, t);
        assert!(matches!(answer, Auto::Waiting(_)), "{name}: {answer:?}");
        w.s.cancel(&made.id, w.token, t).unwrap();
    }
    let made = raw(&w, &rid, steps("P9", &["A", "B"]), t);
    assert_eq!(auto(&w, &made.id, t), Auto::Approved);
}

#[test]
fn rule4e_three_runs_approved_as_shown_in_a_row_are_needed() {
    let w = w();
    let rid = routine_named(&w, "Sunday service", T0);
    turn_on(&w, &rid, T0);
    // None, one, two earlier runs: waits. Three: goes ahead.
    for n in 0..3 {
        let made = ask(
            &w,
            &rid,
            &format!("P{}", n + 2),
            &["A"],
            T0 + WEEK * (n + 1),
        );
        waits(auto(&w, &made.id, T0 + WEEK * (n + 1)), "last 3 runs");
        w.s.approve(&made.id, Some(&made.digest), &[], T0 + WEEK * (n + 1))
            .unwrap();
        execute(&w.s, T0 + WEEK * (n + 1), true);
    }
    assert!(on(&w, &rid), "waiting alone does not switch it off");
    let made = ask(&w, &rid, "P9", &["A"], T0 + WEEK * 4);
    assert_eq!(auto(&w, &made.id, T0 + WEEK * 4), Auto::Approved);
}

/// Everything that is not "approved as shown".
fn breakers() -> Vec<(&'static str, Spoil)> {
    vec![
        (
            "edited",
            Box::new(|w, rid, t| {
                let made = ask(w, rid, "E1", &["A"], t);
                w.s.approve(&made.id, Some(&made.digest), &[2], t).unwrap();
                execute(&w.s, t, true);
            }),
        ),
        (
            "rejected",
            Box::new(|w, rid, t| {
                let made = ask(w, rid, "E1", &["A"], t);
                w.s.reject(&made.id, None, t).unwrap();
            }),
        ),
        (
            "expired",
            Box::new(|w, rid, t| {
                ask(w, rid, "E1", &["A"], t);
                w.s.maintain(t + PROPOSAL_TTL + 1).unwrap();
            }),
        ),
        (
            "failed",
            Box::new(|w, rid, t| {
                let made = ask(w, rid, "E1", &["A"], t);
                w.s.approve(&made.id, Some(&made.digest), &[], t).unwrap();
                execute(&w.s, t, false);
            }),
        ),
        (
            "interrupted",
            Box::new(|w, rid, t| {
                let made = ask(w, rid, "E1", &["A"], t);
                w.s.approve(&made.id, Some(&made.digest), &[], t).unwrap();
                w.s.claim_next(t).unwrap();
                w.s.interrupt_running(t).unwrap();
            }),
        ),
    ]
}

/// What breaks a streak, and switches running without asking off with a notice.
#[test]
fn rule4e_a_run_that_was_edited_rejected_expired_undone_or_failed_breaks_the_streak() {
    let breakers = breakers();
    for (name, breaker) in breakers {
        let (w, rid, t) = ready();
        assert!(on(&w, &rid));
        breaker(&w, &rid, t);
        let view = w.s.routines(t + 1).unwrap();
        let shown = &view.routines[0];
        assert!(!shown.auto_run, "{name}: still on");
        assert!(
            shown
                .notice
                .as_deref()
                .is_some_and(|n| n.starts_with("Stopped running without asking because")),
            "{name}: {:?}",
            shown.notice
        );
        let next = ask(&w, &rid, "E2", &["A"], t + 2);
        assert!(
            matches!(auto(&w, &next.id, t + 2), Auto::Waiting(_)),
            "{name}"
        );
    }
}

/// Switching it back on does not wipe the slate: the run that broke it is still one of the last three.
#[test]
fn rule4e_switching_it_back_on_does_not_forgive_the_run_that_broke_it() {
    for (name, breaker) in breakers() {
        let (w, rid, t) = ready();
        breaker(&w, &rid, t);
        assert!(!on(&w, &rid), "{name}: still on");
        turn_on(&w, &rid, t + 1);
        assert!(on(&w, &rid), "{name}");
        let next = ask(&w, &rid, "E2", &["A"], t + 2);
        waits(auto(&w, &next.id, t + 2), "last 3 runs");
        // Three runs a person approved as shown after it, and it goes again.
        w.s.cancel(&next.id, w.token, t + 2).unwrap();
        for n in 1..=3 {
            human_run(&w, &rid, &format!("H{n}"), t + 3 + n);
        }
        let again = ask(&w, &rid, "E3", &["A"], t + WEEK * 2);
        assert_eq!(auto(&w, &again.id, t + WEEK * 2), Auto::Approved, "{name}");
    }
}

#[test]
fn rule4e_undoing_a_run_breaks_the_streak() {
    let w = w();
    let mut st = steps("P1", &["A", "B"]);
    st.push(step(UPDATE_LENGTHS, json!({})));
    let id = done_plain(&w, st, T0);
    let rid =
        w.s.create_routine(&id, "With lengths", &["plan".into(), "songs".into()], T0)
            .unwrap();
    turn_on(&w, &rid, T0);
    assert!(on(&w, &rid));
    let made = ask_with_lengths(&w, &rid, "P2", T0 + WEEK);
    w.s.approve(&made.id, Some(&made.digest), &[], T0 + WEEK)
        .unwrap();
    let run = w.s.claim_next(T0 + WEEK).unwrap().unwrap();
    for step in &run.steps {
        w.s.step_begin(&run.id, step.idx, T0 + WEEK).unwrap();
        let receipt = (step.tool == UPDATE_LENGTHS).then(|| json!({"undo": true}));
        w.s.end_step(
            &run.id,
            step.idx,
            StepStatus::Done,
            &json!({"message": "ok"}),
            T0 + WEEK,
            receipt.as_ref(),
        )
        .unwrap();
    }
    w.s.finish(&run.id, ProposalStatus::Done, "x", T0 + WEEK)
        .unwrap();
    assert!(on(&w, &rid), "a finished run does not switch it off");
    assert!(w
        .s
        .claim_undo(&made.id, UPDATE_LENGTHS, T0 + WEEK + 5)
        .unwrap()
        .is_some());
    assert!(!on(&w, &rid));
    let shown = &w.s.routines(T0 + WEEK + 6).unwrap().routines[0];
    assert!(shown.notice.as_deref().is_some_and(|n| n.contains("undid")));
    assert_eq!(shown.runs[0].result, "changed");
}

#[test]
fn rule4e_an_earlier_version_does_not_count_after_the_routine_changed() {
    let (w, rid, t) = ready();
    w.s.set_routine_variable(&rid, &["plan".to_string(), "songs".to_string()], t)
        .unwrap();
    turn_on(&w, &rid, t);
    let made = ask(&w, &rid, "P9", &["A", "B"], t + 1);
    waits(auto(&w, &made.id, t + 1), "last 3 runs");
}

#[test]
fn rule4f_it_runs_by_itself_at_most_once_in_six_hours() {
    let (w, rid, t) = ready();
    let first = ask(&w, &rid, "P9", &["A", "B"], t);
    assert_eq!(auto(&w, &first.id, t), Auto::Approved);
    execute(&w.s, t, true);
    let second = ask(&w, &rid, "P10", &["C"], t + HOUR);
    waits(auto(&w, &second.id, t + HOUR), "last 6 hours");
    let after = ask(&w, &rid, "P11", &["D"], t + 6 * HOUR + 1);
    assert_eq!(auto(&w, &after.id, t + 6 * HOUR + 1), Auto::Approved);
}

#[test]
fn rule4f_no_more_than_three_automatic_runs_a_day_across_routines() {
    let w = w();
    let names = ["One", "Two", "Three", "Four"];
    let ids: Vec<String> = names.iter().map(|n| routine_named(&w, n, T0)).collect();
    for (k, rid) in ids.iter().enumerate() {
        for n in 1..=3 {
            human_run(&w, rid, &format!("R{k}{n}"), T0 + WEEK * n + k as i64);
        }
        turn_on(&w, rid, T0 + WEEK * 3 + 100);
    }
    let t = T0 + WEEK * 4;
    for (k, rid) in ids.iter().take(3).enumerate() {
        let made = ask(&w, rid, "S1", &["A"], t + k as i64);
        assert_eq!(auto(&w, &made.id, t + k as i64), Auto::Approved, "{k}");
        execute(&w.s, t + k as i64, true);
    }
    let fourth = ask(&w, &ids[3], "S1", &["A"], t + 10);
    waits(auto(&w, &fourth.id, t + 10), "three times");
    // Withdrawn by the AI (this is neutral); left to expire it would count against the routine.
    w.s.cancel(&fourth.id, w.token, t + 11).unwrap();
    let later = ask(&w, &ids[3], "S2", &["A"], t + 25 * HOUR);
    assert_eq!(auto(&w, &later.id, t + 25 * HOUR), Auto::Approved);
}

#[test]
fn rule4f_the_same_request_is_not_run_by_itself_twice_in_a_day() {
    let (w, rid, t) = ready();
    let first = ask(&w, &rid, "P9", &["A", "B"], t);
    assert_eq!(auto(&w, &first.id, t), Auto::Approved);
    execute(&w.s, t, true);
    // Seven hours later the six-hour limit is over, but this is the same request.
    let again = ask(&w, &rid, "P9", &["A", "B"], t + 7 * HOUR);
    waits(auto(&w, &again.id, t + 7 * HOUR), "same request");
    let other = ask(&w, &rid, "P9", &["A", "C"], t + 7 * HOUR);
    assert_eq!(auto(&w, &other.id, t + 7 * HOUR), Auto::Approved);
    execute(&w.s, t + 7 * HOUR, true);
    let next_day = ask(&w, &rid, "P9", &["A", "B"], t + 25 * HOUR);
    assert_eq!(auto(&w, &next_day.id, t + 25 * HOUR), Auto::Approved);
}

#[test]
fn rule4f_two_requests_at_once_produce_one_automatic_run() {
    let (w, rid, t) = ready();
    let a = ask(&w, &rid, "P9", &["A", "B"], t);
    let b = ask(&w, &rid, "P9", &["A", "C"], t);
    let answers: Vec<Auto> = std::thread::scope(|scope| {
        let first = scope.spawn(|| auto(&w, &a.id, t));
        let second = scope.spawn(|| auto(&w, &b.id, t));
        vec![first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(
        answers.iter().filter(|a| **a == Auto::Approved).count(),
        1,
        "{answers:?}"
    );
    assert_eq!(
        answers
            .iter()
            .filter(|a| matches!(a, Auto::Waiting(_)))
            .count(),
        1
    );
}

// ---- rule 5: editing resets, and turning it on needs the list the person saw --------------------------

#[test]
fn rule5_turning_it_on_needs_the_exact_list_that_was_shown() {
    let w = w();
    let rid = routine_named(&w, "Sunday service", T0);
    assert!(!on(&w, &rid), "off by default");
    let shown = w.s.routines(T0).unwrap().routines[0].confirm.digest.clone();
    for bad in [None, Some(""), Some("0000"), Some(&"0".repeat(64)[..])] {
        assert!(
            matches!(
                w.s.set_auto_run(&rid, true, bad, "dashboard", T0),
                Err(RoutineError::Conflict(_))
            ),
            "{bad:?}"
        );
    }
    assert!(!on(&w, &rid));
    w.s.set_auto_run(&rid, true, Some(&shown), "dashboard", T0 + 5)
        .unwrap();
    let view = &w.s.routines(T0 + 6).unwrap().routines[0];
    assert!(
        view.auto_run
            && view.auto_by.as_deref() == Some("dashboard")
            && view.auto_at == Some(T0 + 5)
    );
    // The list changes when the routine changes: an old confirmation does not work again.
    w.s.set_routine_variable(&rid, &["plan".to_string()], T0 + 7)
        .unwrap();
    assert!(matches!(
        w.s.set_auto_run(&rid, true, Some(&shown), "dashboard", T0 + 8),
        Err(RoutineError::Conflict(_))
    ));
    // A routine that is turned off cannot be set to run without asking.
    w.s.set_routine_enabled(&rid, false, T0 + 9).unwrap();
    let fresh = w.s.routines(T0 + 9).unwrap().routines[0]
        .confirm
        .digest
        .clone();
    assert!(matches!(
        w.s.set_auto_run(&rid, true, Some(&fresh), "dashboard", T0 + 9),
        Err(RoutineError::Conflict(_))
    ));
}

#[test]
fn rule5_editing_turning_off_or_deleting_switches_it_off_and_returns_a_queued_run() {
    for change in 0..3 {
        let (w, rid, t) = ready();
        let queued = ask(&w, &rid, "P9", &["A", "B"], t);
        assert_eq!(auto(&w, &queued.id, t), Auto::Approved);
        assert_eq!(status(&w, &queued.id, t), "approved");
        match change {
            0 => {
                w.s.set_routine_variable(&rid, &["plan".to_string()], t + 1)
                    .unwrap()
            }
            1 => w.s.set_routine_enabled(&rid, false, t + 1).unwrap(),
            _ => w.s.delete_routine(&rid, t + 1).unwrap(),
        }
        assert_eq!(status(&w, &queued.id, t + 1), "pending", "change {change}");
        assert!(w.s.claim_next(t + 2).unwrap().is_none(), "change {change}");
        if change < 2 {
            assert!(!on(&w, &rid), "change {change}");
        }
    }
}

// ---- rule 6: everything is visible --------------------------------------------------------------------

#[test]
fn rule6_an_automatic_run_leaves_an_audit_row_a_journal_row_and_a_visible_mark() {
    let (w, rid, t) = ready();
    let before = w.s.journal_auto_count_for_test();
    let audit_before =
        w.s.audit(t, 100)
            .unwrap()
            .iter()
            .filter(|a| a.tool == "routine_auto_run")
            .count();
    assert_eq!(w.s.queue_summary(t).unwrap().auto_unseen, 0);
    let made = ask(&w, &rid, "P9", &["A", "B"], t);
    assert_eq!(auto(&w, &made.id, t), Auto::Approved);
    assert_eq!(
        w.s.journal_auto_count_for_test() - before,
        3,
        "one journal row per step, decision auto"
    );
    let audit = w.s.audit(t, 100).unwrap();
    assert_eq!(
        audit
            .iter()
            .filter(|a| a.tool == "routine_auto_run")
            .count()
            - audit_before,
        1
    );
    assert_eq!(
        audit
            .iter()
            .find(|a| a.tool == "routine_auto_run")
            .unwrap()
            .token_id,
        Some(w.token)
    );
    let rows = w.s.proposals(None, None, 10, t).unwrap();
    let row = rows.iter().find(|r| r.id == made.id).unwrap();
    assert!(row.auto && row.routine.as_deref() == Some("Sunday service"));
    // It does not count as waiting, and a neutral note says it ran until a person looks.
    assert_eq!(w.s.queue_summary(t).unwrap().pending, 0);
    assert_eq!(w.s.queue_summary(t).unwrap().auto_unseen, 1);
    w.s.mark_auto_seen(t + 1).unwrap();
    assert_eq!(w.s.queue_summary(t + 1).unwrap().auto_unseen, 0);
    // The journal counts it as approved as shown.
    let rows = w.s.journal_rows(t).unwrap();
    assert!(
        rows.iter()
            .filter(|r| r.outcome == crate::journal::Outcome::Approved && !r.edited)
            .count()
            >= 3
    );
}

#[test]
fn rule6_stop_running_these_without_asking_works_at_once_and_a_failed_automatic_run_is_reported() {
    let (w, rid, t) = ready();
    let made = ask(&w, &rid, "P9", &["A", "B"], t);
    assert_eq!(auto(&w, &made.id, t), Auto::Approved);
    w.s.set_auto_run(&rid, false, None, "dashboard", t + 1)
        .unwrap();
    assert!(!on(&w, &rid));
    assert_eq!(
        status(&w, &made.id, t + 1),
        "pending",
        "the queued run waits for a person now"
    );
    let view = w.s.proposal(&made.id, None, t + 1).unwrap().unwrap();
    assert!(view
        .routine
        .unwrap()
        .waiting
        .unwrap()
        .contains("not switched on"));
    assert_eq!(
        w.s.journal_auto_count_for_test(),
        0,
        "an approval that was taken back is not a decision"
    );

    let (w, rid, t) = ready();
    let made = ask(&w, &rid, "P9", &["A", "B"], t);
    assert_eq!(auto(&w, &made.id, t), Auto::Approved);
    execute(&w.s, t, false);
    assert!(!on(&w, &rid), "a failed automatic run switches it off");
    let view = &w.s.routines(t + 1).unwrap().routines[0];
    assert!(view
        .notice
        .as_deref()
        .is_some_and(|n| n.contains("did not finish cleanly")));
    assert_eq!(view.runs[0].result, "failed");
}

// ---- rule 7: the switches stop an automatic run, including a queued one ----------------------------------

#[test]
fn rule7_the_global_switch_and_the_pause_stop_a_queued_automatic_run() {
    for pause in [false, true] {
        let (w, rid, t) = ready();
        let made = ask(&w, &rid, "P9", &["A", "B"], t);
        assert_eq!(auto(&w, &made.id, t), Auto::Approved);
        if pause {
            w.s.set_paused(true, t + 1).unwrap();
        } else {
            w.s.set_routines_global(false, t + 1).unwrap();
        }
        assert_eq!(status(&w, &made.id, t + 1), "pending", "pause={pause}");
        assert!(w.s.claim_next(t + 2).unwrap().is_none());
        assert_eq!(w.s.journal_auto_count_for_test(), 0);
        // Allowing it again does not run it behind anyone's back: it still waits for a person.
        if pause {
            w.s.set_paused(false, t + 3).unwrap();
        } else {
            w.s.set_routines_global(true, t + 3).unwrap();
        }
        assert!(w.s.claim_next(t + 4).unwrap().is_none());
    }
}

#[test]
fn rule7_a_queued_run_is_checked_again_at_the_moment_it_would_start() {
    // The switch is changed behind the store's back (a bug, a crash, another writer): claiming still refuses.
    let changes = [
        "UPDATE agent_state SET value='0' WHERE key='routines_global'",
        "INSERT INTO agent_state(key,value) VALUES ('routines_global','0') ON CONFLICT(key) DO UPDATE SET value='0'",
    ];
    let (w, rid, t) = ready();
    let made = ask(&w, &rid, "P9", &["A", "B"], t);
    assert_eq!(auto(&w, &made.id, t), Auto::Approved);
    w.s.routines_sql_for_test(changes[1]);
    assert!(w.s.claim_next(t + 1).unwrap().is_none());
    assert_eq!(status(&w, &made.id, t + 1), "pending");

    let (w, rid, t) = ready();
    let made = ask(&w, &rid, "P9", &["A", "B"], t);
    assert_eq!(auto(&w, &made.id, t), Auto::Approved);
    w.s.routines_sql_for_test(&format!("UPDATE routines SET auto_run=0 WHERE id='{rid}'"));
    assert!(w.s.claim_next(t + 1).unwrap().is_none());
    assert_eq!(status(&w, &made.id, t + 1), "pending");
    w.s.routines_sql_for_test("INSERT INTO agent_state(key,value) VALUES ('paused','1') ON CONFLICT(key) DO UPDATE SET value='1'");
}

#[test]
fn rule7_a_request_a_person_approved_is_not_affected_by_the_routine_switches() {
    let (w, rid, t) = ready();
    let made = ask(&w, &rid, "P9", &["A", "B"], t);
    w.s.approve(&made.id, Some(&made.digest), &[], t).unwrap();
    w.s.set_routines_global(false, t + 1).unwrap();
    assert!(
        w.s.claim_next(t + 2).unwrap().is_some(),
        "a person approved it"
    );
}

// ---- storage: additive, no data lost -------------------------------------------------------------------------

#[test]
fn the_migration_is_additive_and_keeps_every_earlier_row() {
    let t0 = crate::store::now() - 100;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.sqlite");
    let id = {
        let w = {
            let s = Store::open(Some(&path)).unwrap();
            let token = s
                .create("AI", Scope::Propose, None, t0)
                .ok()
                .unwrap()
                .token
                .id;
            W { s: s.into(), token }
        };
        let id = done_plain(&w, steps("P1", &["A"]), t0);
        w.s.record(t0, Some(w.token), "get_overview", 200, 5)
            .unwrap();
        id
    };
    // Back to how a database looked before this stage: no routine tables, no journal column.
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("DROP TABLE routines; DROP TABLE routine_runs; ALTER TABLE habit_journal DROP COLUMN auto; DELETE FROM schema_version WHERE version>=5;").unwrap();
        db.execute_batch(crate::oauth::OLDER_THAN_OAUTH).unwrap();
    }
    let s = Store::open(Some(&path)).unwrap();
    assert_eq!(s.proposals(None, None, 10, t0).unwrap().len(), 1);
    assert_eq!(s.proposal(&id, None, t0).unwrap().unwrap().status, "done");
    assert_eq!(s.audit(t0, 10).unwrap().len(), 1);
    assert_eq!(s.list(t0).unwrap().len(), 1);
    assert!(s.journal_count().unwrap() > 0);
    assert_eq!(s.journal_auto_count_for_test(), 0);
    assert!(s.routines(t0).unwrap().routines.is_empty());
    drop(s);
    // Opening again changes nothing.
    assert!(Store::open(Some(&path)).is_ok());
}

use crate::proposals::PROPOSAL_TTL_SECONDS as PROPOSAL_TTL;

#[test]
fn allow_agentic_routines_is_off_until_a_person_turns_it_on() {
    let s = Store::open(None).unwrap();
    assert!(!s.routines_global());
    s.set_routines_global(true, T0).unwrap();
    assert!(s.routines_global());
    s.set_routines_global(false, T0 + 1).unwrap();
    assert!(!s.routines_global());
}

// ---- the routines switch is read again when a routine's run executes (review finding 2) ----------------------

/// Runs the steps a routine saved without touching anything: every dry run answers exactly what was approved.
#[derive(Default)]
struct Noop {
    ran: std::sync::Mutex<Vec<String>>,
    after_step: std::sync::Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl crate::engine::SetupSteps for Noop {
    fn tools(&self) -> &'static [&'static str] {
        &[SELECT_PLAN, ADD_SONGS, AUTO_PRESENTER]
    }
    fn prepare(
        &self,
        _: &str,
        args: Map<String, Value>,
    ) -> Result<Map<String, Value>, crate::engine::StepError> {
        Ok(args)
    }
    fn dry_run<'a>(
        &'a self,
        tool: &'a str,
        _: &'a Map<String, Value>,
        _: &'a [crate::engine::Planned],
    ) -> crate::engine::BoxFuture<'a, Result<Preview, crate::engine::StepError>> {
        Box::pin(async move { Ok(preview(tool)) })
    }
    fn execute<'a>(
        &'a self,
        tool: &'a str,
        _: &'a Map<String, Value>,
        _: &'a Preview,
        _: &'a str,
    ) -> crate::engine::BoxFuture<'a, Result<crate::engine::StepOutcome, crate::engine::StepError>>
    {
        Box::pin(async move {
            self.ran.lock().unwrap().push(tool.to_string());
            if let Some(hook) = &*self.after_step.lock().unwrap() {
                hook();
            }
            Ok(crate::engine::StepOutcome::Done(json!({"message": "ok"})))
        })
    }
    fn poll<'a>(
        &'a self,
        _: &'a str,
        _: &'a crate::engine::Job,
    ) -> crate::engine::BoxFuture<'a, crate::engine::JobPoll> {
        Box::pin(async { crate::engine::JobPoll::Failed(json!({"message": "no job"})) })
    }
}

/// A routine run the way `run_routine` makes one: approved at once by "Allow MCP actions", linked to the routine.
fn routine_run_by_the_setting(w: &W, rid: &str, now: i64) -> Created {
    let run =
        w.s.plan_run(rid, None, &values("P9", &["A", "B"]), now)
            .unwrap()
            .unwrap();
    let st = run
        .steps
        .iter()
        .map(|(tool, args, _)| NewStep {
            tool: tool.clone(),
            args: args.clone(),
            why: "Because".into(),
            preview: preview(tool),
        })
        .collect();
    w.s.create_proposal_with(
        NewProposal {
            token_id: w.token,
            agent_name: "AI".into(),
            title: run.routine.name.clone(),
            reason: "Usual".into(),
            sources: vec![],
            steps: st,
            routine: Some(run.routine),
        },
        crate::proposals::Approval::Setting,
        None,
        now,
    )
    .ok()
    .unwrap()
}

#[tokio::test]
async fn switching_off_agentic_routines_after_a_routine_run_was_approved_stops_it_before_any_step()
{
    let t = crate::store::now();
    let w = w();
    let rid = routine_named(&w, "Sunday service", t);
    w.s.set_mcp_actions(true, "dashboard", t).unwrap();
    let made = routine_run_by_the_setting(&w, &rid, t);
    assert_eq!(status(&w, &made.id, t), "approved");
    w.s.set_routines_global(false, t).unwrap();
    let noop = Noop::default();
    assert!(crate::engine::run_next(&w.s, &noop).await.unwrap());
    assert!(
        noop.ran.lock().unwrap().is_empty(),
        "a routine run must not execute once Allow agentic routines is off: {:?}",
        noop.ran.lock().unwrap()
    );
    let view = w.s.proposal(&made.id, None, t).unwrap().unwrap();
    assert_eq!(view.status, "failed", "{:?}", view.summary);
    assert!(view
        .summary
        .as_deref()
        .unwrap()
        .contains(crate::proposals::ROUTINES_STOPPED));
}

#[tokio::test]
async fn switching_off_agentic_routines_mid_run_stops_before_the_next_step() {
    let t = crate::store::now();
    let w = w();
    let rid = routine_named(&w, "Sunday service", t);
    w.s.set_mcp_actions(true, "dashboard", t).unwrap();
    let made = routine_run_by_the_setting(&w, &rid, t);
    let noop = Noop::default();
    let store = w.s.clone();
    *noop.after_step.lock().unwrap() = Some(Box::new(move || {
        store
            .set_routines_global(false, crate::store::now())
            .unwrap();
    }));
    assert!(crate::engine::run_next(&w.s, &noop).await.unwrap());
    assert_eq!(
        *noop.ran.lock().unwrap(),
        [SELECT_PLAN],
        "only the step that had begun"
    );
    let view = w.s.proposal(&made.id, None, t).unwrap().unwrap();
    assert_eq!(view.status, "partial", "{:?}", view.summary);
}
