use super::*;
use stagepilot_propresenter::pro_file::map_delimited;
use versevision_pp::graphics::StagedGraphic;
use versevision_pp::model::{base_slide, set_uuid};

fn sample_picture() -> StagedGraphic {
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend(640u32.to_be_bytes());
    png.extend(360u32.to_be_bytes());
    png.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    png.extend(b"\0\0\0\0IEND\xaeB`\x82");
    StagedGraphic {
        graphic: Graphic::read(0, "New picture.png", GraphicKind::Image, png).unwrap(),
        anchor: Anchor::End,
        relative_path: "Media/Assets/New picture.png".into(),
        absolute_path: "/tmp/synthetic/Media/Assets/New picture.png".into(),
        stored_name: "New picture.png".into(),
        created: true,
    }
}

fn fields(bytes: &[u8], n: u32) -> Vec<Vec<u8>> {
    let mut selected = Vec::new();
    map_delimited(bytes, |field, body| {
        if field == n {
            selected.push(body.to_vec());
        }
        Ok(None)
    })
    .unwrap();
    selected
}

fn slide_bits(cue: &Message) -> (Vec<u8>, Vec<u8>, f64, i32, i32, i32) {
    let slide = cue
        .msgs("actions")
        .into_iter()
        .find(|a| a.has("slide"))
        .unwrap();
    let transition = slide
        .msg("slide")
        .unwrap()
        .msg("presentation")
        .unwrap()
        .msg("transition")
        .map(Message::encode)
        .unwrap_or_default();
    let image = cue
        .msgs("actions")
        .into_iter()
        .find_map(|a| a.msg("media"))
        .unwrap()
        .msg("element")
        .unwrap();
    let fit = image
        .msg("image")
        .unwrap()
        .msg("drawing")
        .unwrap()
        .i32("scale_behavior");
    let mut action = slide.clone();
    action.clear("uuid");
    action.clear("label");
    let mut base = base_slide(slide).unwrap().clone();
    base.clear("uuid");
    versevision_pp::model::base_slide_mut(&mut action).clone_from(&base);
    (
        transition,
        action.encode(),
        cue.float("completion_time"),
        cue.i32("completion_target_type"),
        cue.i32("completion_action_type"),
        fit,
    )
}

fn verify(bytes: &[u8], remove_name: Option<&str>, replace_name: &str) {
    let doc = read_presentation(bytes).unwrap();
    let slides = Slides::read(&doc).unwrap();
    let id_for = |name: &str| {
        slides
            .rows
            .iter()
            .find(|r| r.identity.label == name || json!(r)["media_file_name"] == name)
            .unwrap_or_else(|| panic!("expected an exact matching picture in the fixture"))
            .identity
            .cue_id
    };
    let replaced = id_for(replace_name);
    let request = Request {
        presentation: doc.str("name").into(),
        library: None,
        expected: slides.rows.iter().map(|r| r.identity.clone()).collect(),
        remove: remove_name.map(id_for).into_iter().collect(),
        add: vec![Add {
            upload_id: Uuid::new_v4().simple().to_string(),
            label: "New picture".into(),
            after: None,
            instead_of: Some(replaced),
        }],
    };
    slides.review(&doc, &request).unwrap();
    let new = slides
        .rewrite(bytes, &request, &[sample_picture()])
        .unwrap();
    let updated = read_presentation(&new).unwrap();
    let updated_rows = Slides::read(&updated).unwrap();
    let next = updated_rows
        .rows
        .iter()
        .find(|s| s.identity.label == "New picture")
        .unwrap()
        .identity
        .cue_id;
    let remove: HashSet<_> = request.remove.iter().copied().collect();
    let expected: Vec<_> = request
        .expected
        .iter()
        .filter(|e| !remove.contains(&e.cue_id))
        .map(|e| if e.cue_id == replaced { next } else { e.cue_id })
        .collect();
    assert!(updated_rows
        .rows
        .iter()
        .map(|r| r.identity.cue_id)
        .eq(expected));
    let decode_id = |m: &Message| Uuid::parse_str(uuid_of(m)).unwrap();
    let old_template = doc
        .msgs("cues")
        .into_iter()
        .find(|c| decode_id(c) == replaced)
        .unwrap();
    let replacement = updated
        .msgs("cues")
        .into_iter()
        .find(|c| decode_id(c) == next)
        .unwrap();
    assert_eq!(slide_bits(old_template), slide_bits(replacement));
    for (old, new) in old_template
        .msgs("actions")
        .iter()
        .zip(replacement.msgs("actions"))
    {
        assert_ne!(uuid_of(old), uuid_of(new));
    }
    assert_eq!(
        json!(updated_rows
            .rows
            .iter()
            .find(|r| r.identity.cue_id == next)
            .unwrap())["media_file_name"],
        "New picture.png"
    );
    let survive_cues = |bytes: &[u8], excluded: &HashSet<Uuid>| {
        fields(bytes, 13)
            .into_iter()
            .filter(|b| {
                !excluded.contains(&decode_id(
                    &Message::decode_named("rv.data.Cue", b).unwrap(),
                ))
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        survive_cues(bytes, &request.removed()),
        survive_cues(&new, &HashSet::from([next]))
    );
    let indexed_groups = |bytes: &[u8]| {
        fields(bytes, 12)
            .into_iter()
            .map(|b| {
                let group = Message::decode_named("rv.data.Presentation.CueGroup", &b).unwrap();
                (decode_id(group.msg("group").unwrap()), (b, group))
            })
            .collect::<std::collections::HashMap<_, _>>()
    };
    let before_groups = indexed_groups(bytes);
    let after_groups = indexed_groups(&new);
    let (mut identical, mut updated_members, mut dropped) = (0, 0, 0);
    for (id, (original, group)) in before_groups {
        let members = group
            .msgs("cue_identifiers")
            .iter()
            .map(|e| Uuid::parse_str(e.str("string")).unwrap())
            .collect::<Vec<_>>();
        let expected: Vec<_> = members
            .iter()
            .filter(|m| !remove.contains(m))
            .map(|m| if *m == replaced { next } else { *m })
            .collect();
        if expected.is_empty() && !members.is_empty() {
            assert!(!after_groups.contains_key(&id));
            dropped += 1;
            continue;
        }
        let (updated, group) = &after_groups[&id];
        assert!(group
            .msgs("cue_identifiers")
            .iter()
            .map(|e| Uuid::parse_str(e.str("string")).unwrap())
            .eq(expected.iter().copied()));
        if members == expected {
            assert_eq!(&original, updated);
            identical += 1;
        } else {
            let without_refs =
                |b: &[u8]| map_delimited(b, |n, _| Ok((n == 2).then(Vec::new))).unwrap();
            assert_eq!(without_refs(&original), without_refs(updated));
            updated_members += 1;
        }
    }
    let other =
        |b: &[u8]| map_delimited(b, |n, _| Ok([11, 12, 13].contains(&n).then(Vec::new))).unwrap();
    assert_eq!(other(bytes), other(&new));
    println!("{} unchanged raw cues; {identical} unchanged raw groups; {updated_members} groups changed only membership; {dropped} emptied groups removed. Position, timing, fit and transition match.", request.expected.len() - request.removed().len());
}

#[test]
#[ignore = "requires a private copied .pro file and the names of the pictures in it"]
fn private_picture_proof() {
    let path = std::env::var("AG41_PICTURE_FILE").unwrap();
    let old = std::env::var("AG41_REPLACE").unwrap();
    let remove = std::env::var("AG41_REMOVE").ok();
    verify(&fs::read(path).unwrap(), remove.as_deref(), &old);
}

#[test]
fn adds_after_the_existing_picture_and_drops_only_newly_empty_groups() {
    let staged = sample_picture();
    let mut doc = Message::new_named("rv.data.Presentation").unwrap();
    doc.set_str("name", "Synthetic");
    let mut ids = versevision_pp::pipeline::SharedUuids::random();
    let mut keep = versevision_pp::graphics::build_cue(&staged, "PLATFORM_MACOS", &mut ids);
    keep.set_str("name", "Keep");
    let mut remove = versevision_pp::graphics::build_cue(&staged, "PLATFORM_MACOS", &mut ids);
    remove.set_str("name", "Remove");
    let a = Uuid::parse_str(uuid_of(&keep)).unwrap();
    let b = Uuid::parse_str(uuid_of(&remove)).unwrap();
    // The storage list is deliberately the opposite of the display order.
    doc.push("cues", remove);
    doc.push("cues", keep);
    for id in [a, b] {
        let g = doc.add("cue_groups");
        set_uuid(g.msg_mut("group"), &Uuid::new_v4().to_string());
        g.add("cue_identifiers").set_str("string", &id.to_string());
    }
    let g = doc.add("cue_groups");
    set_uuid(g.msg_mut("group"), &Uuid::new_v4().to_string());
    let bytes = doc.encode();
    verify(&bytes, Some("Remove"), "Keep");
    let slides = Slides::read(&doc).unwrap();
    let request = Request {
        presentation: "Synthetic".into(),
        library: None,
        expected: slides.rows.iter().map(|r| r.identity.clone()).collect(),
        remove: vec![b],
        add: vec![Add {
            after: Some(a),
            instead_of: None,
            upload_id: Uuid::new_v4().simple().to_string(),
            label: "After".into(),
        }],
    };
    slides.review(&doc, &request).unwrap();
    let new = slides.rewrite(&bytes, &request, &[staged]).unwrap();
    let new_doc = read_presentation(&new).unwrap();
    let rows = Slides::read(&new_doc).unwrap().rows;
    assert_eq!(
        rows.iter()
            .map(|r| r.identity.label.as_str())
            .collect::<Vec<_>>(),
        ["Keep", "After"]
    );
    let groups = fields(&new, 12);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[1], fields(&bytes, 12)[2]);
    let cues = fields(&new, 13);
    assert_eq!(cues[0], fields(&bytes, 13)[1]);
}
