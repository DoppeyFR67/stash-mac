//! Windows CF_HTML handling, so HTML captured on Windows can be pasted on macOS.

const START_MARK: &str = "<!--StartFragment-->";
const END_MARK: &str = "<!--EndFragment-->";

/// If `html` begins with a CF_HTML header (`Version:`, `StartHTML:`, `StartFragment:` ...), returns the HTML
/// document between `StartHTML` and `EndHTML` (byte offsets into the UTF-8 text). When those offsets are
/// unusable it falls back to the text between the `<!--StartFragment-->` / `<!--EndFragment-->` markers, then
/// to the `StartFragment`/`EndFragment` offsets, then to everything after the header. Anything that is not
/// CF_HTML is returned unchanged.
pub fn html_fragment(html: &str) -> &str {
    if !html.starts_with("Version:") {
        return html;
    }

    let (mut start_html, mut end_html, mut start_frag, mut end_frag) = (None, None, None, None);
    let mut header_end = 0;
    let mut pos = 0;
    for line in html.split_inclusive('\n') {
        let trimmed = line.trim_end();
        let Some((key, value)) = trimmed.split_once(':') else { break };
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphabetic()) {
            break;
        }
        let num = value.trim().parse::<i64>().ok().filter(|n| *n >= 0).map(|n| n as usize);
        match key {
            "StartHTML" => start_html = num,
            "EndHTML" => end_html = num,
            "StartFragment" => start_frag = num,
            "EndFragment" => end_frag = num,
            "Version" | "SourceURL" | "StartSelection" | "EndSelection" => {}
            _ => break,
        }
        pos += line.len();
        header_end = pos;
    }

    let slice = |s: Option<usize>, e: Option<usize>| -> Option<&str> {
        let (s, e) = (s?, e?);
        (s < e && e <= html.len() && html.is_char_boundary(s) && html.is_char_boundary(e)).then(|| &html[s..e])
    };
    if let Some(s) = slice(start_html, end_html) {
        return s;
    }
    if let (Some(a), Some(b)) = (html.find(START_MARK), html.find(END_MARK)) {
        let a = a + START_MARK.len();
        if a <= b {
            return &html[a..b];
        }
    }
    if let Some(s) = slice(start_frag, end_frag) {
        return s;
    }
    &html[header_end..]
}
