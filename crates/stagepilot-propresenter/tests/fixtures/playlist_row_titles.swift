// Sunday fixture: coordinates and counts from the AX measurement; unrelated titles are synthetic.
let playlist = 18 // frame {0, 759, 206, 571}
let sidebar = 3   // frame {0, 99, 206, 632}
let expected = ["Welcome", "Opening", "Reading", "Slides", "Song 1", "Song 2", "Repeat", "Song 3", "Song 4",
                "Prayer", "Repeat", "Offering", "Notices", "Song 5", "Message", "Closing", "Song 6", "Verses", "End"]
let labels: [(Int, Double, Double, String)] = [
    (101, 165, 786, "Slides"), (102, 165, 810, "Slides"), (103, 165, 834, "Slides"),
    (104, 165, 858, "Slides"), (105, 165, 1122, "Slides"), (106, 161, 1170, "Verses")
]
// Present labels first to ensure the winner isn't whichever accessibility node was visited first.
let extra = labels.map { RowTitle(index: $0.0, area: playlist, x: $0.1, y: $0.2, text: $0.3) } + [
    RowTitle(index: 4, area: sidebar, x: 46, y: 189, text: "Slides"),
    RowTitle(index: 5, area: sidebar, x: 46, y: 211, text: "Verses")
]
let titles = expected.enumerated().map { (i, name) in
    RowTitle(index: i + 19, area: playlist, x: i == 4 ? 3 : 27, y: Double(762 + 24 * i), text: name)
}
// The Slides song and Verses song each share their row with their own library label.
var entries = extra + titles
let legacyMatches = entries.filter { $0.x >= -2 && $0.x <= 206 && expected.contains($0.text) }
precondition(legacyMatches.count == 27)
let grouped = rowTitles(entries)
let matched = grouped.filter { $0.value.map(\.text) == expected }
precondition(matched.keys.sorted() == [playlist])
let rows = matched[playlist]!
precondition(rows.map(\.index) == Array(19...37))
precondition(rows[3].text == "Slides" && rows[3].x == 27)
precondition(rows[17].text == "Verses" && rows[17].x == 27)

// A label a little above or below its title is still on the title's row.
for offset in [-1.5, -0.5, 0.5, 1.5] {
    let uneven = entries.map { row in
        RowTitle(index: row.index, area: row.area, x: row.x, y: row.y + (row.index > 100 ? offset : 0), text: row.text)
    }
    precondition(rowTitles(uneven)[playlist]?.map(\.index) == Array(19...37))
}

// Rows above AND below the visible frame are still members. A header named like a library is also a title.
let scrolled = entries.map { row in
    RowTitle(index: row.index, area: row.area, x: row.x, y: row.y - (row.area == playlist ? 144 : 0),
             text: row.index == 23 ? "Slides" : row.text)
}
var withHeader = expected
withHeader[4] = "Slides"
precondition(rowTitles(scrolled)[playlist]?.map(\.text) == withHeader)
precondition(rowTitles(scrolled)[playlist]?[4].x == 3)
let shortViewport = 759.0...979.0
precondition(!shortViewport.contains(scrolled[8].y) && !shortViewport.contains(scrolled.last!.y))

// A library label must not stand in for an unexpected leftmost title, or fix a different row order.
let at = 8 + 3
entries[at] = RowTitle(index: 22, area: playlist, x: 27, y: 834, text: "Unexpected")
precondition(rowTitles(entries)[playlist]?[3].text == "Unexpected")
var wrongOrder = expected
wrongOrder.swapAt(0, 1)
precondition(!grouped.values.contains { $0.map(\.text) == wrongOrder })
print("27 legacy matches; 19 titles; duplicates, header, uneven labels, scrolling and wrong order checked")
