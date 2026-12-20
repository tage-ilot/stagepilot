//! Read-only Planning Center details for the AI tools: the whole plan, its team and a song.
//!
//! Every type here is an allow-list: a field exists only because it was chosen. Nothing is
//! "serialize whatever Planning Center sent". People are names, positions and status only;
//! there is no email, phone number, address or birthday field, so none can be passed on even
//! when a response carries them. Text from Planning Center is data, never an instruction.

use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;

/// Plan items kept (a Sunday plan has tens; this is the ceiling).
pub const MAX_ITEMS: usize = 150;
pub const MAX_TIMES: usize = 20;
pub const MAX_PLAN_NOTES: usize = 30;
pub const MAX_ITEM_NOTES: usize = 5;
pub const MAX_TEAM: usize = 200;
pub const MAX_ARRANGEMENTS: usize = 20;
pub const MAX_ATTACHMENTS: usize = 30;
pub const MAX_ARRANGEMENT_KEYS: usize = 20;
pub const MAX_SEQUENCE: usize = 40;
/// One answer is read for at most this many pages of 100.
pub const MAX_READ_PAGES: usize = 5;
const TEXT: usize = 600;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanOverview {
    pub id: String,
    pub title: String,
    pub series_title: Option<String>,
    pub dates: Option<String>,
    pub sort_date: Option<String>,
    pub total_length_seconds: Option<u32>,
    pub item_count: Option<u32>,
    pub plan_note_count: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanTimeInfo {
    pub name: Option<String>,
    pub time_type: String,
    pub starts_at: String,
    pub ends_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SongRef {
    pub id: String,
    pub title: Option<String>,
    pub author: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArrangementRef {
    pub id: String,
    pub name: Option<String>,
    pub bpm: Option<f64>,
    pub meter: Option<String>,
    pub length_seconds: Option<u32>,
    pub chord_chart_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NoteInfo {
    pub category: Option<String>,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemInfo {
    pub id: String,
    pub sequence: u32,
    pub item_type: String,
    pub title: String,
    pub description: Option<String>,
    pub details: Option<String>,
    pub length_seconds: Option<u32>,
    pub key_name: Option<String>,
    pub service_position: Option<String>,
    pub song: Option<SongRef>,
    pub arrangement: Option<ArrangementRef>,
    pub notes: Vec<NoteInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanDetails {
    pub plan: PlanOverview,
    pub times: Vec<PlanTimeInfo>,
    pub items: Vec<ItemInfo>,
    pub notes: Vec<NoteInfo>,
    /// Some list was longer than the cap or than the pages read.
    pub truncated: bool,
    /// Parts Planning Center would not show to this connection (for example the plan notes).
    pub unavailable: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TeamMember {
    pub name: String,
    pub status: &'static str,
    pub position: Option<String>,
    pub team: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TeamRead {
    pub members: Vec<TeamMember>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SongInfo {
    pub id: String,
    pub title: String,
    pub author: Option<String>,
    pub copyright: Option<String>,
    pub ccli_number: Option<String>,
    pub themes: Option<String>,
    pub last_scheduled: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArrangementInfo {
    pub id: String,
    pub name: Option<String>,
    pub bpm: Option<f64>,
    pub meter: Option<String>,
    pub length_seconds: Option<u32>,
    pub chord_chart_key: Option<String>,
    /// The order of the sections (labels only; never the lyrics or the chord chart).
    pub sequence: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AttachmentInfo {
    pub name: String,
    pub content_type: Option<String>,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SongDetails {
    pub song: SongInfo,
    pub arrangements: Vec<ArrangementInfo>,
    pub attachments: Vec<AttachmentInfo>,
    pub truncated: bool,
    /// Parts Planning Center would not show to this connection (for example the attachments).
    pub unavailable: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SongArrangements {
    pub song_id: String,
    pub arrangements: Vec<ArrangementWithKeys>,
    pub arrangements_note: Option<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArrangementWithKeys {
    #[serde(flatten)]
    pub arrangement: ArrangementInfo,
    pub sequence_note: Option<String>,
    pub keys: Vec<ArrangementKey>,
    pub keys_available: bool,
    pub keys_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArrangementKey {
    pub id: String,
    pub name: Option<String>,
    pub starting_key: Option<String>,
    /// Set when the key changes part-way through (a modulation). Not shown to an AI.
    #[serde(skip)]
    pub ending_key: Option<String>,
}

impl ArrangementKey {
    /// What the key is called: its name, or, when Planning Center gives it no name (it often does not), the key it starts in.
    pub fn label(&self) -> Option<&str> {
        [self.name.as_deref(), self.starting_key.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|text| !text.is_empty())
    }

    /// True when the key stays in one key (no different ending key).
    pub fn is_plain(&self) -> bool {
        match (self.starting_key.as_deref(), self.ending_key.as_deref()) {
            (_, None) => true,
            (_, Some(end)) if end.trim().is_empty() => true,
            (Some(start), Some(end)) => start.trim() == end.trim(),
            (None, Some(_)) => false,
        }
    }
}

// ---- reading JSON:API values --------------------------------------------------------------------

fn cut(text: &str) -> String {
    let flat: String = text
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect();
    let flat = flat.trim();
    match flat.char_indices().nth(TEXT) {
        Some((end, _)) => flat[..end].to_string(),
        None => flat.to_string(),
    }
}

fn attr<'a>(resource: &'a Value, name: &str) -> Option<&'a Value> {
    resource
        .get("attributes")?
        .get(name)
        .filter(|v| !v.is_null())
}

fn text(resource: &Value, name: &str) -> Option<String> {
    let value = cut(attr(resource, name)?.as_str()?);
    (!value.is_empty()).then_some(value)
}

fn whole(resource: &Value, name: &str) -> Option<u32> {
    let value = attr(resource, name)?;
    let number = value
        .as_u64()
        .or_else(|| value.as_f64().filter(|n| *n >= 0.0).map(|n| n as u64))?;
    u32::try_from(number).ok()
}

fn decimal(resource: &Value, name: &str) -> Option<f64> {
    attr(resource, name)?.as_f64().filter(|n| n.is_finite())
}

/// The id of a resource, as text (Planning Center sends it as a string).
pub fn id_of(resource: &Value) -> Option<String> {
    match resource.get("id")? {
        Value::String(id) if !id.is_empty() => Some(id.clone()),
        Value::Number(id) => Some(id.to_string()),
        _ => None,
    }
}

/// Item details arrive as HTML; scripts and styles are dropped whole, the other tags are dropped
/// and only the words are kept.
fn plain(html: &str) -> String {
    let mut rest = html.to_string();
    for tag in ["script", "style"] {
        loop {
            let lower = rest.to_ascii_lowercase();
            let Some(start) = lower.find(&format!("<{tag}")) else {
                break;
            };
            let end = lower[start..]
                .find(&format!("</{tag}"))
                .and_then(|close| {
                    lower[start + close..]
                        .find('>')
                        .map(|gt| start + close + gt + 1)
                })
                .unwrap_or(rest.len());
            rest.replace_range(start..end, " ");
        }
    }
    let mut out = String::new();
    let mut in_tag = false;
    for c in rest.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    cut(&out.split_whitespace().collect::<Vec<_>>().join(" "))
}

pub(crate) fn related_id(resource: &Value, relation: &str) -> Option<(String, String)> {
    let data = resource
        .get("relationships")?
        .get(relation)?
        .get("data")
        .filter(|d| d.is_object())?;
    Some((data.get("type")?.as_str()?.to_string(), id_of(data)?))
}

pub(crate) fn related_ids(resource: &Value, relation: &str) -> Vec<(String, String)> {
    resource
        .get("relationships")
        .and_then(|r| r.get(relation))
        .and_then(|r| r.get("data"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|d| Some((d.get("type")?.as_str()?.to_string(), id_of(d)?)))
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) type Included<'a> = HashMap<(String, String), &'a Value>;

pub(crate) fn index(included: &[Value]) -> Included<'_> {
    included
        .iter()
        .filter_map(|r| Some(((r.get("type")?.as_str()?.to_string(), id_of(r)?), r)))
        .collect()
}

fn note(resource: &Value) -> Option<NoteInfo> {
    Some(NoteInfo {
        category: text(resource, "category_name"),
        content: text(resource, "content")?,
    })
}

pub fn parse_overview(resource: &Value) -> Option<PlanOverview> {
    Some(PlanOverview {
        id: id_of(resource)?,
        title: text(resource, "title")
            .or_else(|| text(resource, "dates"))
            .unwrap_or_else(|| "Plan".into()),
        series_title: text(resource, "series_title"),
        dates: text(resource, "dates"),
        sort_date: text(resource, "sort_date"),
        total_length_seconds: whole(resource, "total_length"),
        item_count: whole(resource, "items_count"),
        plan_note_count: whole(resource, "plan_notes_count"),
    })
}

pub fn parse_times(data: &[Value]) -> Vec<PlanTimeInfo> {
    data.iter()
        .filter_map(|time| {
            Some(PlanTimeInfo {
                name: text(time, "name"),
                time_type: text(time, "time_type").unwrap_or_else(|| "other".into()),
                starts_at: text(time, "starts_at")?,
                ends_at: text(time, "ends_at"),
            })
        })
        .take(MAX_TIMES)
        .collect()
}

pub fn parse_plan_notes(data: &[Value]) -> Vec<NoteInfo> {
    data.iter().filter_map(note).take(MAX_PLAN_NOTES).collect()
}

fn arrangement_ref(resource: &Value) -> Option<ArrangementRef> {
    Some(ArrangementRef {
        id: id_of(resource)?,
        name: text(resource, "name"),
        bpm: decimal(resource, "bpm"),
        meter: text(resource, "meter"),
        length_seconds: whole(resource, "length"),
        chord_chart_key: text(resource, "chord_chart_key"),
    })
}

/// Plan items in plan order, with the song, arrangement and item notes that came with them.
pub fn parse_items(data: &[Value], included: &[Value]) -> Vec<ItemInfo> {
    let included = index(included);
    let mut items: Vec<ItemInfo> = data
        .iter()
        .filter_map(|item| {
            let song = related_id(item, "song").map(|(kind, id)| {
                let found = included.get(&(kind, id.clone()));
                SongRef {
                    title: found.and_then(|s| text(s, "title")),
                    author: found.and_then(|s| text(s, "author")),
                    id,
                }
            });
            let arrangement = related_id(item, "arrangement").and_then(|key| {
                included
                    .get(&key)
                    .and_then(|r| arrangement_ref(r))
                    .or_else(|| {
                        Some(ArrangementRef {
                            id: key.1.clone(),
                            name: None,
                            bpm: None,
                            meter: None,
                            length_seconds: None,
                            chord_chart_key: None,
                        })
                    })
            });
            let notes = related_ids(item, "item_notes")
                .iter()
                .filter_map(|key| included.get(key).and_then(|n| note(n)))
                .take(MAX_ITEM_NOTES)
                .collect();
            Some(ItemInfo {
                id: id_of(item)?,
                sequence: whole(item, "sequence").unwrap_or(0),
                item_type: text(item, "item_type").unwrap_or_else(|| "item".into()),
                title: text(item, "title").unwrap_or_default(),
                description: text(item, "description"),
                details: attr(item, "html_details")
                    .and_then(Value::as_str)
                    .map(plain)
                    .filter(|d| !d.is_empty()),
                length_seconds: whole(item, "length"),
                key_name: text(item, "key_name"),
                service_position: text(item, "service_position"),
                song,
                arrangement,
                notes,
            })
        })
        .collect();
    items.sort_by_key(|item| item.sequence);
    items.truncate(MAX_ITEMS);
    items
}

fn status_word(raw: &str) -> &'static str {
    match raw.trim().to_ascii_uppercase().as_str() {
        "C" | "CONFIRMED" => "confirmed",
        "U" | "UNCONFIRMED" => "unconfirmed",
        "D" | "DECLINED" => "declined",
        _ => "other",
    }
}

/// Names, positions and status. Whatever else a team member record holds is never read.
pub fn parse_team(data: &[Value], included: &[Value]) -> Vec<TeamMember> {
    let included = index(included);
    data.iter()
        .filter_map(|person| {
            Some(TeamMember {
                name: text(person, "name")?,
                status: status_word(attr(person, "status").and_then(Value::as_str).unwrap_or("")),
                position: text(person, "team_position_name"),
                team: related_id(person, "team")
                    .and_then(|key| included.get(&key).and_then(|t| text(t, "name"))),
            })
        })
        .take(MAX_TEAM)
        .collect()
}

pub fn parse_song(resource: &Value) -> Option<SongInfo> {
    Some(SongInfo {
        id: id_of(resource)?,
        title: text(resource, "title").unwrap_or_default(),
        author: text(resource, "author"),
        copyright: text(resource, "copyright"),
        ccli_number: attr(resource, "ccli_number").and_then(|v| match v {
            Value::String(s) => Some(cut(s)),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }),
        themes: text(resource, "themes"),
        last_scheduled: text(resource, "last_scheduled_at"),
    })
}

fn labels(arrangement: &Value) -> impl Iterator<Item = &str> {
    attr(arrangement, "sequence")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| s.chars().any(|c| !c.is_control() && !c.is_whitespace()))
}

pub(crate) fn sequence_omitted(arrangement: &Value) -> usize {
    labels(arrangement).count().saturating_sub(MAX_SEQUENCE)
}

pub(crate) fn parse_key(resource: &Value) -> Option<ArrangementKey> {
    Some(ArrangementKey {
        id: id_of(resource)?,
        name: text(resource, "name"),
        starting_key: text(resource, "starting_key"),
        ending_key: text(resource, "ending_key"),
    })
}

pub fn parse_arrangements(data: &[Value]) -> Vec<ArrangementInfo> {
    data.iter()
        .filter_map(|a| {
            Some(ArrangementInfo {
                id: id_of(a)?,
                name: text(a, "name"),
                bpm: decimal(a, "bpm"),
                meter: text(a, "meter"),
                length_seconds: whole(a, "length"),
                chord_chart_key: text(a, "chord_chart_key"),
                sequence: labels(a)
                    .map(cut)
                    .filter(|l| !l.is_empty())
                    .take(MAX_SEQUENCE)
                    .collect(),
            })
        })
        .take(MAX_ARRANGEMENTS)
        .collect()
}

/// Attachments by name only: never a link, never the file.
pub fn parse_attachments(data: &[Value]) -> Vec<AttachmentInfo> {
    data.iter()
        .filter_map(|a| {
            Some(AttachmentInfo {
                name: text(a, "filename").or_else(|| text(a, "display_name"))?,
                content_type: text(a, "content_type"),
                size_bytes: attr(a, "filesize")
                    .or_else(|| attr(a, "file_size"))
                    .and_then(Value::as_u64),
            })
        })
        .take(MAX_ATTACHMENTS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_key_with_no_name_is_called_by_the_key_it_starts_in_and_a_modulation_is_not_plain() {
        // Real Planning Center keys often have no `name`: only `starting_key` (seen on the rig, 2026-12-19).
        let plain = parse_key(&json!({"type":"Key","id":"1","attributes":{"name":null,"starting_key":"A","ending_key":null}})).unwrap();
        assert_eq!(plain.label(), Some("A"));
        assert!(plain.is_plain());
        let same = parse_key(&json!({"type":"Key","id":"2","attributes":{"name":null,"starting_key":"A","ending_key":"A"}})).unwrap();
        assert!(same.is_plain());
        let up = parse_key(&json!({"type":"Key","id":"3","attributes":{"name":"","starting_key":"A","ending_key":"B"}})).unwrap();
        assert_eq!(up.label(), Some("A"));
        assert!(!up.is_plain());
        let named = parse_key(
            &json!({"type":"Key","id":"4","attributes":{"name":"Bb","starting_key":"B"}}),
        )
        .unwrap();
        assert_eq!(named.label(), Some("Bb"));
        // the serialised key an AI reads does not grow a field
        assert!(serde_json::to_value(&plain)
            .unwrap()
            .get("ending_key")
            .is_none());
    }

    #[test]
    fn team_members_carry_only_name_status_position_and_team() {
        let person = json!({"type":"PlanPerson","id":"1","attributes":{
            "name":"Ada L","status":"C","team_position_name":"Vocals","notes":"call 555-0100",
            "email_address":"ada@example.test","phone_number":"555-0100","address":"1 Main St","birthdate":"1990-01-01"},
            "relationships":{"team":{"data":{"type":"Team","id":"9"}}}});
        let team = json!({"type":"Team","id":"9","attributes":{"name":"Band"}});
        let members = parse_team(&[person], &[team]);
        let value = serde_json::to_value(&members).unwrap();
        assert_eq!(
            value,
            json!([{"name":"Ada L","status":"confirmed","position":"Vocals","team":"Band"}])
        );
    }

    #[test]
    fn html_details_become_plain_words() {
        assert_eq!(
            plain("<p>Walk <b>in</b></p><br>slowly</p>"),
            "Walk in slowly"
        );
        assert_eq!(
            plain("<SCRIPT type=x>alert(1)</script><style>p{}</style>Hi<script>never closed"),
            "Hi"
        );
    }

    #[test]
    fn items_are_ordered_and_collect_their_song_arrangement_and_notes() {
        let data = vec![
            json!({"type":"Item","id":"2","attributes":{"title":"Next","item_type":"header","sequence":2}}),
            json!({"type":"Item","id":"1","attributes":{"title":"Song","item_type":"song","sequence":1,"length":300,"key_name":"G"},
                "relationships":{"song":{"data":{"type":"Song","id":"s"}},"arrangement":{"data":{"type":"Arrangement","id":"a"}},
                "item_notes":{"data":[{"type":"ItemNote","id":"n"}]}}}),
        ];
        let included = vec![
            json!({"type":"Song","id":"s","attributes":{"title":"Great Song","author":"Someone"}}),
            json!({"type":"Arrangement","id":"a","attributes":{"name":"Default","bpm":72.0,"meter":"4/4"}}),
            json!({"type":"ItemNote","id":"n","attributes":{"category_name":"Band","content":"Slow start"}}),
        ];
        let items = parse_items(&data, &included);
        assert_eq!(items[0].id, "1");
        assert_eq!(
            items[0].song.as_ref().unwrap().title.as_deref(),
            Some("Great Song")
        );
        assert_eq!(items[0].arrangement.as_ref().unwrap().bpm, Some(72.0));
        assert_eq!(items[0].notes[0].content, "Slow start");
        assert_eq!(items[1].id, "2");
    }
}
