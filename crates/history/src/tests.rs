use super::*;
use chrono::Duration;
use std::path::{Path, PathBuf};

fn ts(s: &str) -> Timestamp {
    parse_timestamp(s).unwrap_or_else(|| panic!("bad timestamp {s}"))
}

/// Sunday 2026-10-18 13:00:00 at +02:00.
fn now() -> Timestamp {
    ts("2026-10-18T13:00:00.0000000+02:00")
}

fn text_item(text: &str) -> ClipItem {
    ClipItem::new_text(text.to_string(), None, None, None, None, now())
}

fn files_item(files: &[&str]) -> ClipItem {
    ClipItem::new_files(files.iter().map(|s| s.to_string()).collect(), None, None, now())
}

fn image_item(w: u32, h: u32) -> ClipItem {
    ClipItem::new_image(w, h, format!("Ihash{w}x{h}{}", new_id()), Some("Snip".into()), None, now())
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stash-history-test-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// ---- hashes ---------------------------------------------------------------------------------------------

#[test]
fn text_hash_vectors() {
    assert_eq!(text_hash("hello"), "TAAF4C61DDCC5E8A2DABEDE0F3B482CD9AEA9434D");
    assert_eq!(text_hash(""), "TDA39A3EE5E6B4B0D3255BFEF95601890AFD80709");
    // UTF-8, not UTF-16: "ä" is C3 A4.
    assert_eq!(text_hash("ä"), text_hash(std::str::from_utf8(&[0xC3, 0xA4]).unwrap()));
    assert_ne!(text_hash("ä"), text_hash("a"));
}

#[test]
fn files_hash_joins_with_pipe() {
    let expected = format!("F{}", &text_hash("C:\\a.txt|C:\\b.txt")[1..]);
    assert_eq!(files_hash(&["C:\\a.txt".to_string(), "C:\\b.txt".to_string()]), expected);
    assert_eq!(files_hash(&["hello".to_string()]), "FAAF4C61DDCC5E8A2DABEDE0F3B482CD9AEA9434D");
    assert_eq!(files_hash::<String>(&[]), "FDA39A3EE5E6B4B0D3255BFEF95601890AFD80709");
}

#[test]
fn image_hash_appends_size_text() {
    assert_eq!(image_hash(b"hello", 5, 1), "IAAF4C61DDCC5E8A2DABEDE0F3B482CD9AEA9434D5x1");
    assert_eq!(image_hash(&[], 0, 0), "IDA39A3EE5E6B4B0D3255BFEF95601890AFD807090x0");
    assert_eq!(image_hash(b"hello", 1920, 1080), "IAAF4C61DDCC5E8A2DABEDE0F3B482CD9AEA9434D1920x1080");
}

#[test]
fn new_id_is_32_lowercase_hex_and_unique() {
    let mut seen = std::collections::HashSet::new();
    for _ in 0..2000 {
        let id = new_id();
        assert_eq!(id.len(), 32);
        assert!(id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{id}");
        assert_eq!(id.as_bytes()[12], b'4');
        assert!(seen.insert(id));
    }
}

// ---- timestamps and JSON ---------------------------------------------------------------------------------

#[test]
fn timestamp_parse_and_format() {
    let t = ts("2026-10-18T13:32:11.1234567+02:00");
    assert_eq!(format_timestamp(&t), "2026-10-18T13:32:11.1234567+02:00");
    assert_eq!(t.timestamp_subsec_nanos(), 123_456_700);

    // Shorter fractions and none.
    assert_eq!(format_timestamp(&ts("2026-10-18T13:32:11.12+02:00")), "2026-10-18T13:32:11.1200000+02:00");
    assert_eq!(format_timestamp(&ts("2026-10-18T13:32:11+02:00")), "2026-10-18T13:32:11.0000000+02:00");
    assert_eq!(format_timestamp(&ts("2026-10-18T13:32:11.5-05:30")), "2026-10-18T13:32:11.5000000-05:30");
    // UTC marker.
    assert_eq!(format_timestamp(&ts("2026-10-18T11:32:11.1234567Z")), "2026-10-18T11:32:11.1234567+00:00");
    // No offset at all: parsed as local time, the wall clock is preserved.
    let naive = ts("2026-10-18T13:32:11.25");
    assert_eq!(naive.format("%Y-%m-%dT%H:%M:%S%.3f").to_string(), "2026-10-18T13:32:11.250");
    assert!(parse_timestamp("not a date").is_none());
    assert!(parse_timestamp("").is_none());
}

const FIXTURE: &str = concat!(
    r#"[{"Id":"0123456789abcdef0123456789abcdef","Kind":0,"Text":"hi\r\n\tthere \"q\" \\ ä😀","#,
    r#""Html":"<b>hi</b>","Rtf":"{\\rtf1 hi}","ImageFile":null,"ImageWidth":0,"ImageHeight":0,"Files":null,"#,
    r#""Created":"2026-10-18T13:32:11.1234567+02:00","SourceApp":"Notepad","SourceExe":"C:\\Windows\\notepad.exe","#,
    r#""Hash":"TAAF4C61DDCC5E8A2DABEDE0F3B482CD9AEA9434D","Pinned":true},"#,
    r#"{"Id":"fedcba9876543210fedcba9876543210","Kind":1,"Text":null,"Html":null,"Rtf":null,"#,
    r#""ImageFile":"fedcba9876543210fedcba9876543210.png","ImageWidth":1920,"ImageHeight":1080,"Files":null,"#,
    r#""Created":"2026-10-17T09:05:00.0000001+02:00","SourceApp":"Stash","SourceExe":null,"#,
    r#""Hash":"I00000000000000000000000000000000000000001920x1080","Pinned":false},"#,
    r#"{"Id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","Kind":2,"Text":null,"Html":null,"Rtf":null,"ImageFile":null,"#,
    r#""ImageWidth":0,"ImageHeight":0,"Files":["C:\\Users\\a\\one.txt","D:\\two.png"],"#,
    r#""Created":"2026-01-02T03:04:05.9999999+01:00","SourceApp":null,"SourceExe":null,"Hash":"F1","Pinned":false}]"#,
);

#[test]
fn windows_history_round_trips_byte_for_byte() {
    // The image hash literal above is split across two raw strings; join it back for the comparison.
    let fixture = FIXTURE;
    let items: Vec<ClipItem> = serde_json::from_str(fixture).unwrap();
    assert_eq!(items.len(), 3);

    let a = &items[0];
    assert_eq!(a.id, "0123456789abcdef0123456789abcdef");
    assert_eq!(a.kind, ClipKind::Text);
    assert_eq!(a.text.as_deref(), Some("hi\r\n\tthere \"q\" \\ ä😀"));
    assert_eq!(a.html.as_deref(), Some("<b>hi</b>"));
    assert_eq!(a.rtf.as_deref(), Some("{\\rtf1 hi}"));
    assert_eq!(a.image_file, None);
    assert_eq!(a.created, ts("2026-10-18T13:32:11.1234567+02:00"));
    assert_eq!(a.source_app.as_deref(), Some("Notepad"));
    assert_eq!(a.source_exe.as_deref(), Some("C:\\Windows\\notepad.exe"));
    assert!(a.pinned);

    let b = &items[1];
    assert_eq!((b.kind, b.image_width, b.image_height), (ClipKind::Image, 1920, 1080));
    assert_eq!(b.image_file.as_deref(), Some("fedcba9876543210fedcba9876543210.png"));
    assert_eq!(b.created.timestamp_subsec_nanos(), 100);
    assert!(!b.pinned);

    let c = &items[2];
    assert_eq!(c.kind, ClipKind::Files);
    assert_eq!(c.files.as_deref().unwrap(), ["C:\\Users\\a\\one.txt".to_string(), "D:\\two.png".to_string()]);

    let h = History::from_items(items);
    assert_eq!(String::from_utf8(h.to_json()).unwrap(), fixture);
}

#[test]
fn json_key_order_kind_number_and_nulls() {
    let mut item = text_item("x");
    item.id = "id".into();
    item.created = ts("2026-10-18T13:32:11.1234567+02:00");
    let json = serde_json::to_string(&item).unwrap();
    assert_eq!(
        json,
        r#"{"Id":"id","Kind":0,"Text":"x","Html":null,"Rtf":null,"ImageFile":null,"ImageWidth":0,"ImageHeight":0,"Files":null,"Created":"2026-10-18T13:32:11.1234567+02:00","SourceApp":null,"SourceExe":null,"Hash":"TC1A5298F939E87E8F962A5EDFC206918B67D3C59","Pinned":false}"#
            .replace("TC1A5298F939E87E8F962A5EDFC206918B67D3C59", &text_hash("x"))
    );
}

#[test]
fn reads_dotnet_escaped_json_and_missing_fields() {
    let json = r#"[{"Id":"x","Kind":2,"Text":"a\u003Cb\u003E\u0026 \u00E4 \u0027","Created":"2026-10-18T13:32:11+02:00","Extra":1}]"#;
    let items: Vec<ClipItem> = serde_json::from_str(json).unwrap();
    assert_eq!(items[0].text.as_deref(), Some("a<b>& ä '"));
    assert_eq!(items[0].kind, ClipKind::Files);
    assert!(items[0].hash.is_none() && !items[0].pinned && items[0].image_width == 0);
    assert!(serde_json::from_str::<Vec<ClipItem>>(r#"[{"Kind":7}]"#).is_err());
    assert!(serde_json::from_str::<Vec<ClipItem>>(r#"[{"Created":"garbage"}]"#).is_err());
}

#[test]
fn load_save_and_dirty_tracking() {
    let dir = temp_dir();
    let path = dir.join("history.json");

    // Missing file: empty, clean.
    let mut h = History::load(&path).unwrap();
    assert!(h.is_empty() && !h.is_dirty());

    h.add_text("one".into(), None, None, Some("App".into()), None, now());
    h.add_text("two".into(), None, None, None, None, now());
    assert!(h.is_dirty());
    h.save_atomic(&path).unwrap();
    assert!(!h.is_dirty());
    assert!(!dir.join("history.json.tmp").exists());

    let loaded = History::load(&path).unwrap();
    assert!(!loaded.is_dirty());
    assert_eq!(loaded.items(), h.items());
    assert_eq!(loaded.to_json(), h.to_json());

    // Any mutation makes it dirty again; a stale mark_saved does not clear a newer revision.
    let mut loaded = loaded;
    let rev = loaded.revision();
    loaded.toggle_pin(&loaded.items()[0].id.clone());
    assert!(loaded.is_dirty());
    loaded.mark_saved(rev);
    assert!(loaded.is_dirty());
    loaded.mark_saved(loaded.revision());
    assert!(!loaded.is_dirty());

    // Overwrites an existing file atomically.
    loaded.save_atomic(&path).unwrap();
    assert!(History::load(&path).unwrap().items()[0].pinned);

    // BOM, null and garbage.
    std::fs::write(&path, b"\xEF\xBB\xBF[]").unwrap();
    assert!(History::load(&path).unwrap().is_empty());
    std::fs::write(&path, b"null").unwrap();
    assert!(History::load(&path).unwrap().is_empty());
    std::fs::write(&path, b"{not json").unwrap();
    assert!(History::load(&path).is_err());
    std::fs::write(&path, b"").unwrap();
    assert!(History::load(&path).is_err());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn save_creates_missing_parent_directory() {
    let dir = temp_dir();
    let path = dir.join("nested").join("history.json");
    History::new().save_atomic(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"[]");
    std::fs::remove_dir_all(&dir).unwrap();
}

// ---- store ---------------------------------------------------------------------------------------------------

#[test]
fn retention_keeps_pins_and_trims_oldest_unpinned() {
    let mut h = History::new();
    let mut removed_all = Vec::new();
    for i in 0..3 {
        let mut p = text_item(&format!("pin{i}"));
        p.pinned = true;
        removed_all.extend(h.insert(p));
    }
    for i in 0..505 {
        removed_all.extend(h.insert(text_item(&format!("u{i}"))));
    }
    assert_eq!(removed_all.len(), 5);
    let texts: Vec<_> = removed_all.iter().map(|i| i.text.clone().unwrap()).collect();
    assert_eq!(texts, ["u0", "u1", "u2", "u3", "u4"]);
    assert_eq!(h.len(), 503);
    assert_eq!(h.items().iter().filter(|i| i.pinned).count(), 3);
    assert_eq!(h.items().iter().filter(|i| !i.pinned).count(), MAX_UNPINNED);
    assert_eq!(h.items()[0].text.as_deref(), Some("u504"));
}

#[test]
fn retention_with_pin_in_the_middle_does_not_count_it() {
    let mut h = History::new();
    for i in 0..MAX_UNPINNED {
        h.insert(text_item(&format!("u{i}")));
    }
    // Pin the oldest: it leaves the unpinned count, so the next insert trims nothing.
    let oldest = h.items().last().unwrap().id.clone();
    assert_eq!(h.toggle_pin(&oldest), Some(true));
    assert!(h.insert(text_item("new")).is_empty());
    assert_eq!(h.len(), MAX_UNPINNED + 1);
    // One more pushes the oldest unpinned ("u1") out, not the pinned "u0".
    let removed = h.insert(text_item("newer"));
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].text.as_deref(), Some("u1"));
    assert!(h.get(&oldest).is_some());
}

#[test]
fn touch_moves_to_top_and_updates_created_only() {
    let mut h = History::new();
    let mut a = text_item("a");
    a.created = now() - Duration::hours(3);
    a.pinned = true;
    a.source_app = Some("Src".into());
    let a_before = a.clone();
    h.insert(a);
    h.insert(text_item("b"));
    h.insert(text_item("c"));
    assert_eq!(h.items()[2].text.as_deref(), Some("a"));

    let later = now() + Duration::minutes(5);
    assert!(h.touch(&text_hash("a"), later));
    let items: Vec<_> = h.items().iter().map(|i| i.text.clone().unwrap()).collect();
    assert_eq!(items, ["a", "c", "b"]);
    let a_after = &h.items()[0];
    assert_eq!(a_after.created, later);
    assert_eq!(ClipItem { created: a_before.created, ..(**a_after).clone() }, a_before);

    assert!(!h.touch("Tnope", later));
    assert!(!h.touch("", later));
    // Touching the item already on top still re-dates it.
    let even_later = later + Duration::minutes(1);
    assert!(h.touch(&text_hash("a"), even_later));
    assert_eq!(h.items()[0].created, even_later);
}

#[test]
fn touch_does_not_match_items_without_a_hash() {
    let mut h = History::new();
    let mut item = text_item("x");
    item.hash = None;
    h.insert(item);
    assert!(!h.touch("", now()));
}

#[test]
fn touch_top_text_fast_path() {
    let mut h = History::new();
    h.insert(files_item(&["f"]));
    assert!(!h.touch_top_text("a", now()));
    h.insert(text_item("a"));
    h.insert(text_item("b"));
    assert!(!h.touch_top_text("a", now()), "only the top item counts");
    let later = now() + Duration::seconds(30);
    let rev = h.revision();
    assert!(h.touch_top_text("b", later));
    assert_eq!(h.items()[0].created, later);
    assert!(h.revision() > rev);
    assert!(!h.touch_top_text("B", later), "case sensitive");
    assert!(!History::new().touch_top_text("a", later));
}

#[test]
fn add_text_dedups_and_limits_rich_text() {
    let mut h = History::new();
    assert!(!h.add_text("a".into(), None, None, None, None, now()).touched);
    assert!(!h.add_text("b".into(), None, None, None, None, now()).touched);
    let later = now() + Duration::seconds(1);
    // Not on top: found by hash, moved up.
    assert!(h.add_text("a".into(), None, None, None, None, later).touched);
    assert_eq!(h.items()[0].text.as_deref(), Some("a"));
    assert_eq!(h.items()[0].created, later);
    // On top: fast path.
    assert!(h.add_text("a".into(), None, None, None, None, later).touched);
    assert_eq!(h.len(), 2);

    let big = "a".repeat(MAX_RICH_CHARS + 1);
    let ok = "a".repeat(MAX_RICH_CHARS);
    h.add_text("c".into(), Some(big.clone()), Some(ok.clone()), None, None, now());
    assert_eq!(h.items()[0].html, None);
    assert_eq!(h.items()[0].rtf.as_deref(), Some(ok.as_str()));
}

#[test]
fn add_files_and_images_dedup() {
    let mut h = History::new();
    assert!(!h.add_files(vec!["/a".into(), "/b".into()], None, None, now()).touched);
    assert!(h.add_files(vec!["/a".into(), "/b".into()], None, None, now()).touched);
    assert!(!h.add_files(vec!["/b".into(), "/a".into()], None, None, now()).touched);
    assert_eq!(h.len(), 2);

    let img = ClipItem::new_image(2, 2, image_hash(&[1; 16], 2, 2), None, None, now());
    let dup = ClipItem::new_image(2, 2, image_hash(&[1; 16], 2, 2), None, None, now());
    assert!(!h.add_image(img.clone(), now()).touched);
    h.add_text("x".into(), None, None, None, None, now());
    let out = h.add_image(dup, now());
    assert!(out.touched);
    assert_eq!(h.items()[0].id, img.id, "the original is moved to the top, the duplicate is not stored");
    assert_eq!(h.len(), 4);
}

#[test]
fn remove_toggle_pin_and_clear_unpinned() {
    let mut h = History::new();
    let ids: Vec<String> = ["a", "b", "c", "d"]
        .iter()
        .map(|t| {
            let item = text_item(t);
            let id = item.id.clone();
            h.insert(item);
            id
        })
        .collect();
    assert_eq!(h.get(&ids[0]).unwrap().text.as_deref(), Some("a"));

    assert_eq!(h.toggle_pin(&ids[1]), Some(true));
    assert_eq!(h.toggle_pin(&ids[1]), Some(false));
    assert_eq!(h.toggle_pin(&ids[1]), Some(true));
    assert_eq!(h.toggle_pin("missing"), None);

    let removed = h.remove(&ids[2]).unwrap();
    assert_eq!(removed.text.as_deref(), Some("c"));
    assert!(h.remove(&ids[2]).is_none());
    assert_eq!(h.len(), 3);

    let cleared = h.clear_unpinned();
    let texts: Vec<_> = cleared.iter().map(|i| i.text.clone().unwrap()).collect();
    assert_eq!(texts, ["d", "a"], "returned in list order");
    assert_eq!(h.len(), 1);
    assert_eq!(h.items()[0].text.as_deref(), Some("b"));
    let rev = h.revision();
    assert!(h.clear_unpinned().is_empty());
    assert_eq!(h.revision(), rev, "nothing changed, nothing to save");
}

#[test]
fn filters_and_search() {
    let mut h = History::new();
    let mut hello = ClipItem::new_text("Hello World".into(), None, None, Some("Notepad".into()), None, now());
    hello.pinned = true;
    h.insert(hello);
    h.insert(text_item("just text"));
    h.insert(image_item(10, 10)); // source app "Snip"
    h.insert(files_item(&["C:\\Docs\\Report.PDF"]));
    h.insert(files_item(&["/Users/a/photo.png"]));
    // newest first: 0 photo.png (files + thumbnail), 1 Report.PDF, 2 image, 3 "just text", 4 "Hello World"
    assert_eq!(h.filtered(Filter::All, ""), [0, 1, 2, 3, 4]);
    assert_eq!(h.filtered(Filter::Pinned, ""), [4]);
    assert_eq!(h.filtered(Filter::Text, ""), [3, 4]);
    assert_eq!(h.filtered(Filter::Images, ""), [0, 2], "a single image file counts as an image");
    assert_eq!(h.filtered(Filter::Files, ""), [0, 1]);

    assert_eq!(h.filtered(Filter::All, "hello"), [4]);
    assert_eq!(h.filtered(Filter::All, "  HELLO  "), [4], "query is trimmed");
    assert_eq!(h.filtered(Filter::All, "notepad"), [4], "source app matches");
    assert_eq!(h.filtered(Filter::All, "report.pdf"), [1], "files match on the full path");
    assert_eq!(h.filtered(Filter::All, "c:\\docs"), [1]);
    assert_eq!(h.filtered(Filter::All, "text"), [3]);
    assert_eq!(h.filtered(Filter::Text, "xyz"), Vec::<usize>::new());
    // Images match "image screenshot picture" and their source app.
    assert_eq!(h.filtered(Filter::All, "screenshot"), [2]);
    assert_eq!(h.filtered(Filter::All, "pic"), [2], "photo.png is a file, only the image item says 'picture'");
    assert_eq!(h.filtered(Filter::All, "snip"), [2]);
    assert_eq!(h.filtered(Filter::All, "image screenshot picture"), [2]);
    assert_eq!(h.filtered(Filter::All, "image  screenshot"), Vec::<usize>::new());
    assert_eq!(h.filtered(Filter::Pinned, "just"), Vec::<usize>::new());
}

#[test]
fn search_is_case_insensitive_for_non_ascii() {
    let item = text_item("Grüße aus ÄPFEL");
    assert!(item.matches("GRÜSSE") || item.matches("grüße"));
    assert!(item.matches("äpfel"));
    assert!(item.matches("ÄPF"));
    assert!(!item.matches("birne"));
    assert!(item.matches(""));
}

#[test]
fn filter_cycling_and_labels() {
    assert_eq!(Filter::All.next(), Filter::Pinned);
    assert_eq!(Filter::Files.next(), Filter::All);
    assert_eq!(Filter::All.prev(), Filter::Files);
    assert_eq!(Filter::Images.prev(), Filter::Text);
    let labels: Vec<_> = Filter::ALL.iter().map(|f| f.label()).collect();
    assert_eq!(labels, ["All", "Pinned", "Text", "Images", "Files"]);
}

#[test]
fn limits() {
    assert_eq!(MAX_UNPINNED, 500);
    assert_eq!(MAX_TEXT_CHARS, 10_000_000);
    assert_eq!(MAX_RICH_CHARS, 2_000_000);
    assert_eq!(MAX_IMAGE_PIXELS, 120_000_000);
    assert!(!is_storable_text("  \r\n\t "));
    assert!(!is_storable_text(""));
    assert!(is_storable_text(" a "));
    assert!(image_within_limit(12_000, 10_000));
    assert!(!image_within_limit(12_001, 10_000));
}

// ---- item view helpers ---------------------------------------------------------------------------------------

#[test]
fn preview_rules() {
    assert_eq!(text_item("hello").preview(), "hello");
    assert_eq!(text_item("a\t b  \r\n\r\n\r\n  c\r\nd\r\ne\r\nf").preview(), "a  b\n  c\nd\ne");
    assert_eq!(text_item("   leading\nnext").preview(), "leading\nnext");
    assert_eq!(text_item("1\n2\n3\n4\n5\n6").preview(), "1\n2\n3\n4");
    assert_eq!(text_item("a\n   \n\t\nb").preview(), "a\nb");
    assert_eq!(text_item("\n\n  \n").preview(), "");
    // Only the first 600 chars are considered.
    let long = "x".repeat(700);
    assert_eq!(text_item(&long).preview().len(), 600);
    let tail = format!("{}\nsecond", "y".repeat(600));
    assert_eq!(text_item(&tail).preview(), "y".repeat(600));
    // Cutting after 600 UTF-16 units never splits an emoji.
    let emoji = "😀".repeat(400);
    assert_eq!(text_item(&emoji).preview().chars().count(), 300);
    // Non-text items have no preview.
    assert_eq!(files_item(&["a"]).preview(), "");
}

#[test]
fn short_label() {
    assert_eq!(text_item("first\nsecond").short_label(), "first");
    let long = "z".repeat(80);
    assert_eq!(text_item(&long).short_label(), format!("{}…", "z".repeat(60)));
    assert_eq!(text_item(&"z".repeat(60)).short_label(), "z".repeat(60));
    assert_eq!(image_item(800, 600).short_label(), "Image · 800 × 600");
    assert_eq!(files_item(&["/a/b/report.txt"]).short_label(), "report.txt");
    assert_eq!(files_item(&["/a", "/b"]).short_label(), "2 items");
    assert_eq!(text_item("   ").short_label(), "");
}

#[test]
fn link_detection() {
    for yes in [
        "https://example.com",
        "http://example.com/a/b?c=d#e",
        "  https://example.com/x  ",
        "HTTPS://EXAMPLE.COM",
        "http://localhost:8080/path",
        "http://user:pw@host.example:81/",
        "http://192.168.0.1",
        "http://[::1]:3000/",
        "https://münchen.de/straße",
    ] {
        assert!(text_item(yes).is_link(), "{yes}");
    }
    for no in [
        "ftp://example.com",
        "example.com",
        "www.example.com",
        "http://",
        "https:// ",
        "http:///path",
        "https://a b",
        "see https://example.com",
        "mailto:a@b.c",
        "http://host:notaport/",
        "http://host:99999/",
        "file:///etc/hosts",
        "",
    ] {
        assert!(!text_item(no).is_link(), "{no}");
    }
    let long = format!("https://example.com/{}", "a".repeat(2000));
    assert!(!text_item(&long).is_link());
    let just_under = format!("https://example.com/{}", "a".repeat(1999 - "https://example.com/".len()));
    assert_eq!(just_under.len(), 1999);
    assert!(text_item(&just_under).is_link());
    assert!(!files_item(&["https://example.com"]).is_link());
}

#[test]
fn swatch_detection() {
    assert_eq!(text_item("#FF8800").swatch(), Some([255, 136, 0]));
    assert_eq!(text_item("ff8800").swatch(), Some([255, 136, 0]));
    assert_eq!(text_item("#f80").swatch(), Some([255, 136, 0]));
    assert_eq!(text_item("abc").swatch(), Some([170, 187, 204]));
    assert_eq!(text_item("#1A2B3C\n").swatch(), Some([0x1A, 0x2B, 0x3C]));
    assert_eq!(text_item(" #1A2B3C ").swatch(), None, "9 chars: the length limit applies before trimming");
    assert_eq!(text_item("#000").swatch(), Some([0, 0, 0]));
    assert_eq!(text_item("#abcd").swatch(), None);
    assert_eq!(text_item("12345").swatch(), None);
    assert_eq!(text_item("#GGGGGG").swatch(), None);
    assert_eq!(text_item("##fff").swatch(), None);
    assert_eq!(text_item("#").swatch(), None);
    assert_eq!(text_item("").swatch(), None);
    assert_eq!(text_item("#ff8800ff").swatch(), None, "longer than 8 chars / not 3 or 6 digits");
    assert_eq!(text_item("ff8800  extra").swatch(), None);
    assert_eq!(files_item(&["#fff"]).swatch(), None);
}

#[test]
fn thumbnails_badges_and_files_display() {
    let img = image_item(4, 4);
    assert!(img.has_thumbnail() && !img.shows_files() && img.badge().is_none());
    let images_dir = Path::new("images");
    assert_eq!(img.thumbnail_path(images_dir), Some(images_dir.join(img.image_file.as_ref().unwrap())));

    let png = files_item(&["C:\\pics\\Cat.PNG"]);
    assert!(png.has_thumbnail() && !png.shows_files() && png.badge().is_none());
    assert_eq!(png.thumbnail_path(images_dir), Some(PathBuf::from("C:\\pics\\Cat.PNG")));
    for ext in ["png", "jpg", "jpeg", "gif", "bmp", "webp", "JPEG", "WebP"] {
        assert!(files_item(&[&format!("/x/y.{ext}")]).has_thumbnail(), "{ext}");
    }
    for no in ["/x/y.txt", "/x/y.", "/x/png", "/x.png/y", "/x/y.png.bak", "/x/y.tiff"] {
        assert!(!files_item(&[no]).has_thumbnail(), "{no}");
    }
    assert!(files_item(&["/x/.png"]).has_thumbnail(), "like Path.GetExtension, a dotfile name is an extension");

    let gif = files_item(&["/a/anim.GIF"]);
    assert_eq!(gif.badge(), Some("GIF"));
    assert!(gif.has_thumbnail());
    assert_eq!(files_item(&["/a/a.gif", "/a/b.gif"]).badge(), None);
    assert!(files_item(&["/a/a.png", "/a/b.png"]).shows_files());
    assert!(files_item(&["/a/a.png", "/a/b.png"]).thumbnail_path(images_dir).is_none());
    assert!(text_item("x").thumbnail_path(images_dir).is_none());

    let doc = files_item(&["C:\\Users\\a\\one.txt"]);
    assert!(doc.shows_files());
    assert_eq!(doc.files_title(), "one.txt");
    assert_eq!(doc.files_subtitle(), "C:\\Users\\a");
    let dir = files_item(&["/Users/a/Docs/"]);
    assert_eq!((dir.files_title().as_str(), dir.files_subtitle().as_str()), ("Docs", "/Users/a"));
    assert_eq!(files_item(&["C:\\x.txt"]).files_subtitle(), "C:\\");
    assert_eq!(files_item(&["/x.txt"]).files_subtitle(), "/");
    assert_eq!(files_item(&["x.txt"]).files_subtitle(), "");
    assert_eq!(files_item(&["/"]).files_title(), "/");

    assert_eq!(files_item(&["/a/1", "/a/2"]).files_title(), "2 items");
    assert_eq!(files_item(&["/a/1", "/a/2"]).files_subtitle(), "1, 2");
    assert_eq!(files_item(&["/a/1", "/a/2", "/a/3"]).files_subtitle(), "1, 2, 3");
    assert_eq!(files_item(&["/a/1", "/a/2", "/a/3", "/b/4"]).files_subtitle(), "1, 2, 3…");
    assert_eq!(files_item(&["/a/1", "/a/2", "/a/3", "/b/4"]).files_title(), "4 items");
    assert_eq!(text_item("x").files_title(), "");
    assert_eq!(text_item("x").files_subtitle(), "");
}

#[test]
fn meta_strings() {
    let n = now();
    let mut t = text_item("hi");
    t.created = n - Duration::seconds(10);
    assert_eq!(t.meta(n), "Just now");
    t.source_app = Some("Safari".into());
    t.created = n - Duration::minutes(5);
    assert_eq!(t.meta(n), "Safari  ·  5m ago");
    t.source_app = Some(String::new());
    assert_eq!(t.meta(n), "5m ago", "an empty source app is skipped");

    let mut long = text_item(&"a".repeat(1234));
    long.source_app = Some("Notes".into());
    long.created = n - Duration::hours(3);
    assert_eq!(long.meta(n), "Notes  ·  3h ago  ·  1,234 chars");
    let mut exactly = text_item(&"a".repeat(600));
    exactly.created = n;
    assert_eq!(exactly.meta(n), "Just now", "600 chars is not over 600");
    let mut over = text_item(&"a".repeat(601));
    over.created = n;
    assert_eq!(over.meta(n), "Just now  ·  601 chars");
    // Counted in UTF-16 units like .NET: 301 emoji = 602 units.
    let mut emoji = text_item(&"😀".repeat(301));
    emoji.created = n;
    assert_eq!(emoji.meta(n), "Just now  ·  602 chars");
    let mut million = text_item(&"a".repeat(1_234_567));
    million.created = n;
    assert_eq!(million.meta(n), "Just now  ·  1,234,567 chars");

    let mut img = image_item(800, 600);
    img.created = n - Duration::days(1);
    assert_eq!(img.meta(n), "Snip  ·  Yesterday  ·  800 × 600");
    img.image_width = 0;
    assert_eq!(img.meta(n), "Snip  ·  Yesterday");

    let mut f = files_item(&["/a"]);
    f.created = n - Duration::days(30);
    assert_eq!(f.meta(n), "Sep 18");
}

#[test]
fn thousands_separator() {
    use crate::text::thousands;
    assert_eq!(thousands(0), "0");
    assert_eq!(thousands(999), "999");
    assert_eq!(thousands(1000), "1,000");
    assert_eq!(thousands(12_345), "12,345");
    assert_eq!(thousands(10_000_000), "10,000,000");
}

// ---- format ------------------------------------------------------------------------------------------------

#[test]
fn ago_boundaries() {
    let n = now();
    let at = |d: Duration| format::ago(n - d, n);
    assert_eq!(at(Duration::seconds(0)), "Just now");
    assert_eq!(at(Duration::milliseconds(44_999)), "Just now");
    assert_eq!(at(Duration::seconds(45)), "0m ago");
    assert_eq!(at(Duration::seconds(59)), "0m ago");
    assert_eq!(at(Duration::seconds(60)), "1m ago");
    assert_eq!(at(Duration::minutes(59) + Duration::seconds(59)), "59m ago");
    assert_eq!(at(Duration::minutes(60)), "1h ago");
    assert_eq!(at(Duration::hours(23) + Duration::minutes(59)), "23h ago");
    assert_eq!(at(Duration::hours(24)), "Yesterday");
    assert_eq!(at(Duration::hours(47) + Duration::minutes(59)), "Yesterday");
    // Now is Sunday 2026-10-18 13:00.
    assert_eq!(at(Duration::hours(48)), "Friday");
    assert_eq!(at(Duration::days(3)), "Thursday");
    assert_eq!(at(Duration::days(7) - Duration::seconds(1)), "Sunday");
    assert_eq!(at(Duration::days(7)), "Oct 11");
    assert_eq!(at(Duration::days(17)), "Oct 1");
    assert_eq!(at(Duration::days(30)), "Sep 18");
    assert_eq!(at(Duration::days(290)), "Jan 1");
    assert_eq!(at(Duration::days(291)), "Dec 31, 2025");
    assert_eq!(format::ago(ts("2024-03-05T08:00:00+01:00"), n), "Mar 5, 2024");
    // The future (clock skew) is "Just now".
    assert_eq!(format::ago(n + Duration::minutes(10), n), "Just now");
}

#[test]
fn ago_uses_the_local_zone_of_now() {
    // 23:30 UTC on Oct 1 is already Oct 2 in +02:00; a week earlier than now this decides the date shown.
    let n = ts("2026-10-18T13:00:00+02:00");
    let created = ts("2026-10-01T23:30:00+00:00");
    assert_eq!(format::ago(created, n), "Oct 2");
}

#[test]
fn size_formatting() {
    assert_eq!(format::size(0), "0 B");
    assert_eq!(format::size(1), "1 B");
    assert_eq!(format::size(1023), "1023 B");
    assert_eq!(format::size(1024), "1 KB");
    assert_eq!(format::size(1100), "1 KB");
    assert_eq!(format::size(1536), "2 KB", "half rounds away from zero like .NET");
    assert_eq!(format::size(2560), "3 KB");
    assert_eq!(format::size(1023 * 1024), "1023 KB");
    assert_eq!(format::size(1024 * 1024 - 1), "1024 KB");
    assert_eq!(format::size(1024 * 1024), "1.0 MB");
    assert_eq!(format::size(1_572_864), "1.5 MB");
    assert_eq!(format::size(1_310_720), "1.3 MB", "1.25 rounds up");
    assert_eq!(format::size(5 * 1024 * 1024 + 100_000), "5.1 MB");
    assert_eq!(format::size(1024 * 1024 * 1024), "1024.0 MB");
    assert!(format::size(u64::MAX).ends_with(" MB"));
}

#[test]
fn duration_formatting() {
    assert_eq!(format::duration(0), "0:00");
    assert_eq!(format::duration(5), "0:05");
    assert_eq!(format::duration(59), "0:59");
    assert_eq!(format::duration(60), "1:00");
    assert_eq!(format::duration(185), "3:05");
    assert_eq!(format::duration(3599), "59:59");
    assert_eq!(format::duration(3600), "1:00:00");
    assert_eq!(format::duration(3725), "1:02:05");
    assert_eq!(format::duration(36_000), "10:00:00");
}

// ---- html_fragment -----------------------------------------------------------------------------------------

fn cf_html(body_before: &str, fragment: &str, body_after: &str) -> String {
    let header = |sh: usize, eh: usize, sf: usize, ef: usize| {
        format!(
            "Version:0.9\r\nStartHTML:{sh:010}\r\nEndHTML:{eh:010}\r\nStartFragment:{sf:010}\r\nEndFragment:{ef:010}\r\n"
        )
    };
    let hlen = header(0, 0, 0, 0).len();
    let html = format!("{body_before}<!--StartFragment-->{fragment}<!--EndFragment-->{body_after}");
    let sf = hlen + body_before.len() + "<!--StartFragment-->".len();
    let ef = sf + fragment.len();
    format!("{}{}", header(hlen, hlen + html.len(), sf, ef), html)
}

#[test]
fn html_fragment_extracts_document_between_start_and_end_html() {
    let s = cf_html("<html><body>", "<b>Grüße 😀</b>", "</body></html>");
    assert_eq!(html_fragment(&s), "<html><body><!--StartFragment--><b>Grüße 😀</b><!--EndFragment--></body></html>");
}

#[test]
fn html_fragment_falls_back_to_markers_on_bad_offsets() {
    let s = cf_html("<html><body>", "<i>x</i>", "</body></html>");
    let broken = s.replace("EndHTML:", "EndHTML:9").replacen("StartHTML:0", "StartHTML:9", 1);
    assert_eq!(html_fragment(&broken), "<i>x</i>");
    let negative = s.replacen("StartHTML:0000000", "StartHTML:-000001", 1);
    assert_eq!(html_fragment(&negative), "<i>x</i>");
    // Offsets that fall inside a multi-byte character are bad too.
    let s2 = cf_html("<p>", "ä", "</p>");
    let hlen = s2.find("<p>").unwrap();
    let inside = s2.replace(
        &format!("StartHTML:{hlen:010}"),
        &format!("StartHTML:{:010}", hlen + 3 + "<!--StartFragment-->".len() + 1),
    );
    assert_eq!(html_fragment(&inside), "ä");
}

#[test]
fn html_fragment_without_markers_uses_offsets_or_header_end() {
    let hdr = "Version:1.0\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
    let s = format!("{hdr}<p>plain</p>");
    assert_eq!(html_fragment(&s), "<p>plain</p>");
}

#[test]
fn html_fragment_leaves_other_strings_alone() {
    for s in ["<p>hi</p>", "", "Version", "plain text", "  Version:0.9\r\n"] {
        assert_eq!(html_fragment(s), s);
    }
}

#[test]
fn snapshot_is_isolated_from_later_changes() {
    let mut h = History::new();
    h.add_text("a".into(), None, None, None, None, now());
    let (rev, snap) = h.snapshot();
    let before = items_to_json(&snap);
    let id = snap[0].id.clone();
    h.toggle_pin(&id);
    assert!(!snap[0].pinned, "snapshot must not see the pin");
    assert!(h.items()[0].pinned);
    assert_eq!(items_to_json(&snap), before);
    assert!(rev < h.revision());
    assert_eq!(h.to_json(), items_to_json(h.items()));
}
