const ROW: &str = include_str!("../assets/gui/playlist_row.applescript");

#[test]
fn checks_scoped_titles_before_selecting_the_target_by_ordinal() {
    let (_, run) = ROW.split_once("on run argv").unwrap();
    let (read, run) = run
        .split_once("my placesToLook(els, \"lists\", {})")
        .expect("the row reader must use scroll-area membership and title indices");
    assert!(read.contains("set stepName to \"check the rows on screen\""));
    let (match_order, run) = run.split_once("if (count of goodRows) is not 1").unwrap();
    assert!(match_order.contains("my rowsInList(els, places, uniqueNames)"));
    assert!(match_order.contains("my sameRows(sortedRows, uniqueNames, expected)"));
    assert!(run.contains("item (rowPlace + 1) of rowsOnScreen"));
}

#[test]
#[cfg(target_os = "macos")]
fn measured_screen_uses_leftmost_titles_and_refuses_a_different_order() {
    use std::{fs, process::Command};

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("fixture.swift");
    let (rules, _) = include_str!("../assets/gui/find_rows.swift")
        .split_once("\nimport AppKit")
        .unwrap();
    fs::write(
        &source,
        format!(
            "{rules}\n{}",
            include_str!("fixtures/playlist_row_titles.swift")
        ),
    )
    .unwrap();
    let out = Command::new("/usr/bin/xcrun")
        .arg("swift")
        .arg(source)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Exercise the actual comparison handler, without running the window/click code.
    let handler = |signature, end| {
        let (_, tail) = ROW.split_once(signature).unwrap();
        let (body, _) = tail.split_once(end).unwrap();
        format!("{signature}{body}{end}\n")
    };
    let code = handler("on sameText(a, b)", "end sameText")
        + &handler(
            "on sameRows(sortedRows, uniqueNames, expected)",
            "end sameRows",
        )
        + r#"
set names to {"Slides", "Verses"}
set keptRows to {{19, 27, 834, 0, 0, 1}, {20, 3, 858, 0, 0, 1}, {21, 27, 1170, 0, 0, 2}}
if not (my sameRows(keptRows, names, {"Slides", "Slides", "Verses"})) then error "rejected correct order"
if (my sameRows(keptRows, names, {"Slides", "Verses", "Slides"})) then error "accepted wrong order"
if (my sameRows(keptRows, names, {"slides", "Slides", "Verses"})) then error "accepted wrong case"
if (my sameRows(keptRows, names, {"Slides", "Verses"})) then error "accepted wrong count"
"#;
    let out = Command::new("/usr/bin/osascript")
        .args(["-e", &code])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
