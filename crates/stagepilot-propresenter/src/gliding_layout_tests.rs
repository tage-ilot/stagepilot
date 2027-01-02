use super::*;

fn id(n: u32) -> String {
    format!("00000000-0000-4000-A000-{n:012X}")
}
fn uid_field(field: u32, n: u32) -> Vec<u8> {
    len_record(field, &uuid_message(&id(n)))
}
fn el(n: u32, link: Option<&[u8]>, extras: &[u8]) -> Vec<u8> {
    let bounds = [
        len_record(1, &[df(1, 10.), df(2, 20.)].concat()),
        len_record(2, &[df(1, 200.), df(2, 150.)].concat()),
    ]
    .concat();
    let g = [uid_field(1, n), len_record(3, &bounds), extras.to_vec()].concat();
    let mut e = len_record(1, &g);
    if let Some(l) = link {
        e.extend(len_record(6, l));
    }
    len_record(1, &e)
}
fn layout(n: u32, w: f64, h: f64, elements: &[Vec<u8>]) -> Vec<u8> {
    let mut slide = elements.concat();
    slide.extend(len_record(6, &[df(1, w), df(2, h)].concat()));
    // As in ProPresenter's own files: a layout and its slide can have the same id.
    slide.extend(uid_field(7, if n == 20 { n } else { n + 1 }));
    slide.extend(uid_field(97, n + 2)); // a reference to the foreground element
    len_record(
        2,
        &[
            uid_field(1, n),
            len_record(2, b"Synthetic layout"),
            len_record(3, &slide),
            varint_record(99, 42),
        ]
        .concat(),
    )
}
pub(crate) fn fixture() -> (Vec<u8>, Vec<u8>) {
    let current = len_record(10, b"");
    let next = len_record(10, &varint_record(1, 1));
    let rtf = br"{\rtf1{\fonttbl\f0 Helvetica;}{\*\expandedcolortbl;;\cssrgb\c123\c456\c789\c0;}\f0\fs60\cf2 Placeholder}";
    let chords = len_record(
        13,
        &[len_record(5, rtf), len_record(12, &varint_record(1, 1))].concat(),
    );
    let picture = len_record(11, b"");
    let elements = |n| {
        vec![
            el(n, None, b""),
            el(n + 1, Some(&current), b""),
            el(n + 2, Some(&picture), b""),
            el(n + 3, Some(&current), b""),
            el(n + 4, Some(&next), b""),
            el(n + 5, Some(&current), &chords),
        ]
    };
    let stage = [
        varint_record(91, 9),
        layout(10, 3840., 2160., &elements(12)),
        layout(20, 1800., 1200., &elements(22)),
    ]
    .concat();
    let workspace = [
        len_record(5, &uid_field(1, 100)),
        len_record(99, b"Unknown"),
    ]
    .concat();
    (stage, workspace)
}

#[test]
fn install_remove_preserves_both_files_and_relative_depth() {
    let (stage, workspace) = fixture();
    assert_eq!(choices(&stage).unwrap().len(), 2);
    for (n, expected) in [
        (10, [0., 0., 3840., 2160.]),
        (
            20,
            [
                -(1200. * (16. / 9.) - 1800.) / 2.,
                0.,
                1200. * (16. / 9.),
                1200.,
            ],
        ),
    ] {
        let installed = install(&stage, &workspace, &id(n), 0).unwrap();
        assert!(input_is_registered(&installed.workspace, &installed.installed).unwrap());
        assert!(!input_is_registered(&workspace, &installed.installed).unwrap());
        assert_eq!(installed.scene.frame, expected);
        assert_eq!(installed.scene.boxes.len(), 3);
        let json = serde_json::to_value(&installed.scene).unwrap();
        let b = &json["boxes"];
        assert_eq!(b[0]["role"], "current");
        assert_eq!(b[0]["x"], 10.);
        assert_eq!(b[0]["style"]["size"], 42.);
        assert_eq!(b[1]["role"], "next");
        assert!(b[2]["rtf"].is_string());
        assert!(b[2]["chords"].is_object());
        assert!(installed.stage.starts_with(&stage));
        assert!(installed.workspace.starts_with(&workspace));
        let copy = find_layout(&installed.stage, &installed.installed.copy_id)
            .expect("the saved copy id is the one in the file");
        assert_eq!(uint(copy, 99), 42);
        let slide = sub(copy, &[3]).unwrap();
        let els = fields(slide, 1).unwrap();
        assert_eq!(els.len(), 4);
        assert_eq!(uid(els[0], &[1, 1]), uid(slide, &[97]));
        assert_ne!(uid(els[0], &[1, 1]), Some(id(n + 2)));
        let live = sub(els[1], &[1, 9, 3, 7]).unwrap();
        assert_eq!(uint(sub(live, &[1]).unwrap(), 15), 2);
        assert_eq!(uint(sub(live, &[3]).unwrap(), 3), 1);
        assert!(sub(els[2], &[6, 11]).is_some());
        assert!(sub(els[3], &[6, 10]).is_some());
        let removed = remove(&installed.stage, &installed.workspace, &installed.installed).unwrap();
        assert_eq!(removed.stage, stage);
        assert_eq!(removed.workspace, workspace);
        let new_ws = [installed.workspace, len_record(5, &uid_field(1, 101))].concat();
        let removed = remove(&installed.stage, &new_ws, &installed.installed).unwrap();
        assert_eq!(removed.stage, stage);
        assert_eq!(removed.workspace, new_ws);
        assert!(removed.input_left);
        let updated = install(&removed.stage, &removed.workspace, &id(n), 0).unwrap();
        assert_eq!(
            updated.workspace, new_ws,
            "update reuses our input without moving another input"
        );
        assert_ne!(updated.installed.copy_id, installed.installed.copy_id);
    }
}

#[test]
fn two_layouts_have_an_input_each_and_leave_nothing_whatever_is_removed_first() {
    let (stage, workspace) = fixture();
    let a = install(&stage, &workspace, &id(10), 0).unwrap();
    let b = install(&a.stage, &a.workspace, &id(20), 1).unwrap();
    let both = [a.installed.clone(), b.installed.clone()];
    assert_ne!(both[0].source_name(), both[1].source_name());
    let before = fields(&workspace, 5).unwrap().len() as u64;
    for (n, i) in both.iter().enumerate() {
        assert!(input_is_registered(&b.workspace, i).unwrap());
        let copy = find_layout(&b.stage, &i.copy_id).unwrap();
        let used: Vec<_> = fields(sub(copy, &[3]).unwrap(), 1)
            .unwrap()
            .into_iter()
            .filter_map(|e| sub(e, &[1, 9, 3, 7, 3]))
            .map(|d| uint(d, 3))
            .collect();
        assert_eq!(used, [before + n as u64], "each layout shows its own input");
    }
    for order in [[0, 1], [1, 0]] {
        let r = remove_all(&b.stage, &b.workspace, &order.map(|n| both[n].clone())).unwrap();
        assert!(!r.input_left);
        assert_eq!((r.stage, r.workspace), (stage.clone(), workspace.clone()));
    }
    // An input someone added after ours keeps both; the next setup finds them again.
    let later = [b.workspace, len_record(5, &uid_field(1, 101))].concat();
    let r = remove_all(&b.stage, &later, &both).unwrap();
    assert!(r.input_left);
    assert_eq!((&r.stage, &r.workspace), (&stage, &later));
    let again = install(&r.stage, &r.workspace, &id(20), 1).unwrap();
    assert_eq!(again.workspace, later);
    assert_eq!(again.installed.input_id, both[1].input_id);
}

#[test]
fn refuses_notes_picture_next_only_and_transformed_layouts() {
    for l in [
        len_record(10, &varint_record(2, 1)),
        len_record(11, b""),
        len_record(10, &varint_record(1, 1)),
        vec![],
    ] {
        let f = layout(10, 1920., 1080., &[el(12, Some(&l), b"")]);
        assert_eq!(choices(&f).unwrap()[0].unavailable, Some(MISSING));
        assert!(matches!(install(&f, b"", &id(10), 0), Err(MISSING)));
    }
    for transform in [df(4, 10.), varint_record(15, 1)] {
        let f = layout(
            10,
            1920.,
            1080.,
            &[el(12, Some(&len_record(10, b"")), &transform)],
        );
        assert_eq!(choices(&f).unwrap()[0].unavailable, Some(ROTATED));
    }
}

#[test]
fn changes_in_lyric_style_update_scene_but_other_changes_require_update() {
    let c = len_record(10, b"");
    let make = |size, decoration| {
        layout(
            10,
            1920.,
            1080.,
            &[
                el(12, None, &varint_record(91, decoration)),
                el(
                    13,
                    Some(&c),
                    &len_record(13, &len_record(3, &len_record(1, &df(2, size)))),
                ),
            ],
        )
    };
    let old = install(&make(42., 1), b"", &id(10), 0).unwrap();
    let (new, changed) = refresh(&make(99., 1), &old.installed).unwrap();
    assert_ne!(new.id, old.scene.id);
    assert_eq!(new.boxes[0].style.size, 99.);
    assert!(!changed);
    assert!(refresh(&make(99., 2), &old.installed).unwrap().1);

    // The changed design goes into the generated layout, in its place and with its ids.
    let after = len_record(2, &uid_field(1, 77));
    let file = |n| {
        [
            &make(42., n)[..],
            &old.stage[make(42., 1).len()..],
            &after[..],
        ]
        .concat()
    };
    let all = [old.installed.clone()];
    assert!(rebuild(&file(1), &old.workspace, &all).unwrap().is_none());
    let (stage, now) = rebuild(&file(2), &old.workspace, &all).unwrap().unwrap();
    assert!(stage.starts_with(&make(42., 2)) && stage.ends_with(&after));
    assert_eq!(
        fields(&stage, 2).unwrap().len(),
        fields(&file(2), 2).unwrap().len()
    );
    assert_eq!(
        (&now[0].copy_id, &now[0].input_id),
        (&all[0].copy_id, &all[0].input_id)
    );
    assert!(!refresh(&stage, &now[0]).unwrap().1);
    assert!(rebuild(&stage, &old.workspace, &now).unwrap().is_none());
    let fresh = install(&make(42., 2), &old.workspace, &id(10), 0).unwrap();
    let length = |s: &[u8], i: &Installed| find_layout(s, &i.copy_id).unwrap().len();
    assert_eq!(
        length(&stage, &now[0]),
        length(&fresh.stage, &fresh.installed)
    );
    // The person has edited the generated layout: only a confirmed Update replaces it.
    let name = b"Synthetic layout (animated)";
    let mut own = file(2);
    let at = own.windows(name.len()).position(|w| w == name).unwrap();
    own[at] = b'X';
    assert!(rebuild(&own, &old.workspace, &all).unwrap().is_none());
    // Without its input or without the generated layout there is nothing to put it into.
    assert!(rebuild(&file(2), b"", &all).unwrap().is_none());
    assert!(rebuild(&make(42., 2), &old.workspace, &all)
        .unwrap()
        .is_none());
}

#[test]
fn numbers_that_propresenter_only_writes_differently_are_no_change() {
    let plain = |b: &[u8]| {
        let mut out = Vec::new();
        settle(b, &mut out);
        out
    };
    let at =
        |x: f64, rest: &[u8]| len_record(3, &[len_record(2, &df(4, x)), rest.to_vec()].concat());
    let x = 0.175_299_9_f64;
    let next = f64::from_bits(x.to_bits() - 1);
    assert_ne!(at(x, b""), at(next, b""));
    assert_eq!(plain(&at(x, b"")), plain(&at(next, b"")));
    assert_ne!(plain(&at(x, b"")), plain(&at(x + 0.001, b"")));
    assert_ne!(plain(&at(x, b"")), plain(&at(x, &varint_record(3, 1))));
    // Left out, an opacity is the usual one; zero is transparent.
    assert_ne!(plain(&at(x, b"")), plain(&at(x, &df(5, 0.))));
    // Names that could also be read as numbers.
    assert_ne!(
        plain(&len_record(2, "!Café!!! (animated)".as_bytes())),
        plain(&len_record(2, "!Thé!!!! (animated)".as_bytes()))
    );
    assert_ne!(
        plain(&len_record(2, b"I12345678")),
        plain(&len_record(2, b"I22345678"))
    );
}

/// What ProPresenter 19.1 does with every layout when one of them is edited.
fn saved_by_propresenter(b: &[u8]) -> Vec<u8> {
    let plain = std::str::from_utf8(b).is_ok_and(|s| !s.chars().any(char::is_control));
    let Some(records) = (!plain).then(|| rs(b).ok()).flatten() else {
        return b.to_vec();
    };
    let mut out = Vec::new();
    for r in records {
        let whole = &b[r.start..r.end];
        match r.wire {
            2 => out.extend(len_record(r.number, &saved_by_propresenter(payload(b, &r)))),
            1 if whole.ends_with(&[0; 8]) => {}
            5 if whole.ends_with(&[0; 4]) => {}
            0 if whole.ends_with(&[0]) => {}
            _ => out.extend(whole),
        }
    }
    out
}

#[test]
fn a_save_by_propresenter_does_not_look_like_an_edit_of_the_generated_layout() {
    for (index, frame) in [(0, [0., 0., 1920., 1080.]), (3, [-0., -60., 1920., 1080.])] {
        let b = video(&id(1), index, frame).unwrap();
        for path in [&[1, 3][..], &[1, 9, 3, 7, 3]] {
            let part = sub(&b, path).unwrap();
            assert_eq!(saved_by_propresenter(part), part, "{path:?}");
        }
    }
    let (stage, workspace) = fixture();
    let made = install(&saved_by_propresenter(&stage), &workspace, &id(10), 0).unwrap();
    let copy = find_layout(&made.stage, &made.installed.copy_id).unwrap();
    assert_eq!(
        design(&saved_by_propresenter(copy)),
        made.installed.copy_design
    );
}

#[test]
fn the_video_box_is_complete_because_propresenter_drops_the_whole_file_for_a_partial_one() {
    let id = "11111111-2222-4333-8444-555555555555";
    let b = video(id, 3, [0., -60., 1920., 1080.]).unwrap();
    let graphics = sub(&b, &[1]).unwrap();
    for n in [1, 2, 3, 5, 8, 9, 10, 11, 12, 13, 14] {
        assert!(rs(graphics).unwrap().iter().any(|r| r.number == n), "{n}");
    }
    assert!(sub(&b, &[9]).is_some());
    assert_eq!(uid(&b, &[1, 1]).as_deref(), Some(id));
    assert_ne!(
        uid(&b, &[1, 9, 3, 1]).unwrap(),
        "00000000-0000-0000-0000-000000000000"
    );
    assert_eq!(sub(&b, &[1, 9, 3, 7, 3]).unwrap(), varint_record(3, 3));
}
