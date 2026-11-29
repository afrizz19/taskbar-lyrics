use crate::lyrics::{Attribution, LyricLine, LyricWord, LyricsDocument, LyricsSource, SyncKind};
use quick_xml::Reader;
use quick_xml::escape::unescape;
use quick_xml::events::{BytesStart, Event};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

static LRC_LINE_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[(\d{1,3}):(\d{2})[\.:](\d{1,3})\]").unwrap());
static LRC_META_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[([a-zA-Z]+):([^\]]*)\]$").unwrap());
static ELRC_WORD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<(\d{1,3}):(\d{2})[\.:](\d{1,3})>").unwrap());
static QRC_LINE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[(\d+),(\d+)\]").unwrap());
static QRC_WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\((\d+),(\d+)\)").unwrap());
static QRC_CREDIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:lyrics?\s*by|composed\s*by|arranged\s*by|produced\s*by|producer|written\s*by|作词|作曲|编曲|制作人?|词|曲|混音|监制)\s*[:：]").unwrap()
});
static KUGOU_BANNED_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^.+：.+").unwrap());

const RTL_LANGS: &[&str] = &["ar", "he", "iw", "fa", "ur", "yi", "ps", "sd", "ug", "dv"];

#[derive(Debug, Clone)]
enum SpanFrame {
    TimedWord {
        start_ms: u64,
        end_ms: u64,
        is_bg: bool,
        text: String,
    },
    Wrapper {
        is_bg: bool,
    },
}

#[derive(Debug)]
struct ActiveParagraph {
    start_ms: u64,
    end_ms: u64,
    agent: Option<String>,
    key: Option<String>,
    lead_words: Vec<LyricWord>,
    bg_words: Vec<LyricWord>,
    raw_lead_text: String,
    raw_bg_text: String,
    spans: Vec<SpanFrame>,
}

#[derive(Debug)]
struct ActiveTranslit {
    for_key: String,
    text: String,
    in_span: bool,
}

pub fn parse_ttml(
    xml: &str,
    source: LyricsSource,
    attribution: Option<Attribution>,
) -> Result<LyricsDocument, String> {
    parse_ttml_full(xml, source, attribution)
}

/// Parses TTML and also applies `<head><metadata><transliterations>` onto `<p lrc:key="...">`.
pub fn parse_ttml_full(
    xml: &str,
    source: LyricsSource,
    attribution: Option<Attribution>,
) -> Result<LyricsDocument, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut language: Option<String> = None;
    let mut is_rtl = false;
    let mut transliterations: HashMap<String, String> = HashMap::new();
    let mut active_translit: Option<ActiveTranslit> = None;
    let mut in_transliterations = false;

    let mut items: Vec<(Option<String>, LyricLine)> = Vec::new();
    let mut current_p: Option<ActiveParagraph> = None;
    let mut has_any_timed_words = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let local = e.local_name().as_ref().to_string();
                match local.as_str() {
                    "tt" => {
                        if let Some(lang) = get_attr(&e, &["xml:lang", "lang"]) {
                            is_rtl = is_rtl_language(&lang);
                            language = Some(lang);
                        }
                    }
                    "transliterations" => in_transliterations = true,
                    "text" if in_transliterations => {
                        if let Some(for_key) = get_attr(&e, &["for"]) {
                            active_translit = Some(ActiveTranslit {
                                for_key,
                                text: String::new(),
                                in_span: false,
                            });
                        }
                    }
                    "span" if active_translit.is_some() => {
                        if let Some(t) = active_translit.as_mut() {
                            t.in_span = true;
                        }
                    }
                    "p" => {
                        let start_ms = get_attr(&e, &["begin"]).and_then(|v| parse_ttml_time(&v));
                        if let Some(start_ms) = start_ms {
                            let end_ms = get_attr(&e, &["end"])
                                .and_then(|v| parse_ttml_time(&v))
                                .unwrap_or(start_ms);
                            let agent = get_attr(&e, &["ttm:agent", "agent"]);
                            let key = get_attr(&e, &["lrc:key", "itunes:key", "key"]);
                            current_p = Some(ActiveParagraph {
                                start_ms,
                                end_ms,
                                agent,
                                key,
                                lead_words: Vec::new(),
                                bg_words: Vec::new(),
                                raw_lead_text: String::new(),
                                raw_bg_text: String::new(),
                                spans: Vec::new(),
                            });
                        }
                    }
                    "span" if current_p.is_some() => {
                        let p = current_p.as_mut().unwrap();
                        let parent_bg = p.spans.iter().any(|s| match s {
                            SpanFrame::TimedWord { is_bg, .. } => *is_bg,
                            SpanFrame::Wrapper { is_bg } => *is_bg,
                        });
                        let role_bg = get_attr(&e, &["ttm:role", "role"])
                            .map(|r| r == "x-bg")
                            .unwrap_or(false);
                        let is_bg = parent_bg || role_bg;

                        if let Some(begin_str) = get_attr(&e, &["begin"]) {
                            if let Some(start_ms) = parse_ttml_time(&begin_str) {
                                let end_ms = get_attr(&e, &["end"])
                                    .and_then(|v| parse_ttml_time(&v))
                                    .unwrap_or(p.end_ms.max(start_ms));
                                p.spans.push(SpanFrame::TimedWord {
                                    start_ms,
                                    end_ms,
                                    is_bg,
                                    text: String::new(),
                                });
                            } else {
                                p.spans.push(SpanFrame::Wrapper { is_bg });
                            }
                        } else {
                            p.spans.push(SpanFrame::Wrapper { is_bg });
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == "br"
                    && let Some(p) = current_p.as_mut()
                {
                    append_gap_whitespace(p, " ");
                }
            }
            Ok(Event::Text(e)) => {
                let decoded = unescape(e.as_ref())
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| e.as_ref().to_string());
                handle_xml_text(&decoded, &mut current_p, &mut active_translit);
            }
            Ok(Event::GeneralRef(e)) => {
                let entity = format!("&{};", e.as_ref());
                let decoded = unescape(&entity).map(|c| c.into_owned()).unwrap_or(entity);
                handle_xml_text(&decoded, &mut current_p, &mut active_translit);
            }
            Ok(Event::End(e)) => {
                let local = e.local_name().as_ref().to_string();
                match local.as_str() {
                    "transliterations" => in_transliterations = false,
                    "text" if active_translit.is_some() => {
                        if let Some(t) = active_translit.take() {
                            let cleaned = collapse_ws(t.text.trim());
                            if !cleaned.is_empty() {
                                transliterations.insert(t.for_key, cleaned);
                            }
                        }
                    }
                    "span" if active_translit.is_some() => {
                        if let Some(t) = active_translit.as_mut() {
                            t.in_span = false;
                        }
                    }
                    "span" if current_p.is_some() => {
                        let p = current_p.as_mut().unwrap();
                        if let Some(SpanFrame::TimedWord {
                            start_ms,
                            end_ms,
                            is_bg,
                            text,
                        }) = p.spans.pop()
                            && !text.is_empty()
                        {
                            let word = LyricWord {
                                text,
                                start_ms,
                                end_ms,
                                is_background: is_bg,
                            };
                            if is_bg {
                                p.bg_words.push(word);
                            } else {
                                p.lead_words.push(word);
                            }
                        }
                    }
                    "p" if current_p.is_some() => {
                        if let Some(p) = current_p.take() {
                            let key = p.key.clone();
                            if let Some(line) = finalize_paragraph(p, &mut has_any_timed_words) {
                                items.push((key, line));
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("TTML XML parse error: {err}")),
            _ => {}
        }
    }

    if items.is_empty() {
        return Err("TTML contained no lyric lines".to_string());
    }

    let mut lines: Vec<LyricLine> = items
        .into_iter()
        .map(|(key, mut line)| {
            if let Some(k) = key
                && let Some(tr) = transliterations.get(&k)
            {
                line.transliteration = Some(tr.clone());
            }
            line
        })
        .collect();

    lines.sort_by_key(|l| l.start_ms);
    fix_line_end_times(&mut lines);

    let sync_kind = if has_any_timed_words {
        SyncKind::Syllable
    } else {
        SyncKind::Line
    };

    Ok(LyricsDocument {
        source,
        sync_kind,
        is_rtl,
        language,
        attribution,
        lines,
    })
}

fn handle_xml_text(
    decoded: &str,
    current_p: &mut Option<ActiveParagraph>,
    active_translit: &mut Option<ActiveTranslit>,
) {
    if let Some(t) = active_translit.as_mut() {
        if t.in_span {
            t.text.push_str(decoded);
        } else if !decoded.is_empty() && decoded.chars().all(|c| c.is_whitespace()) {
            if !t.text.ends_with(' ') && !t.text.is_empty() {
                t.text.push(' ');
            }
        } else {
            t.text.push_str(decoded);
        }
    }

    let Some(p) = current_p.as_mut() else {
        return;
    };

    // If inside an enclosing TimedWord (even via an untimed inner wrapper span), append to it
    if let Some(SpanFrame::TimedWord { text, .. }) = p
        .spans
        .iter_mut()
        .rev()
        .find(|s| matches!(s, SpanFrame::TimedWord { .. }))
    {
        text.push_str(decoded);
        return;
    }

    let is_bg = p.spans.iter().any(|s| match s {
        SpanFrame::TimedWord { is_bg, .. } => *is_bg,
        SpanFrame::Wrapper { is_bg } => *is_bg,
    });
    append_gap_to_bucket(p, is_bg, decoded);
}

fn append_gap_whitespace(p: &mut ActiveParagraph, ws: &str) {
    let in_bg = p.spans.iter().any(|s| match s {
        SpanFrame::TimedWord { is_bg, .. } => *is_bg,
        SpanFrame::Wrapper { is_bg } => *is_bg,
    });
    append_gap_to_bucket(p, in_bg, ws);
}

fn append_gap_to_bucket(p: &mut ActiveParagraph, is_bg: bool, text: &str) {
    if text.is_empty() {
        return;
    }
    let words = if is_bg {
        &mut p.bg_words
    } else {
        &mut p.lead_words
    };
    let raw = if is_bg {
        &mut p.raw_bg_text
    } else {
        &mut p.raw_lead_text
    };

    if text.chars().all(|c| c.is_whitespace()) {
        // Inter-span whitespace like `<span ...>The</span> <span ...>city's</span>`:
        // attach a single space to the preceding word if it doesn't already end with whitespace!
        if let Some(prev) = words.last_mut()
            && !prev.text.ends_with(char::is_whitespace)
        {
            prev.text.push(' ');
        }
        if !raw.is_empty() && !raw.ends_with(char::is_whitespace) {
            raw.push(' ');
        }
    } else {
        raw.push_str(text);
    }
}

fn finalize_paragraph(mut p: ActiveParagraph, has_any_timed_words: &mut bool) -> Option<LyricLine> {
    if !p.lead_words.is_empty() || !p.bg_words.is_empty() {
        *has_any_timed_words = true;
    }

    // Trim trailing whitespace on the final word of each bucket
    if let Some(last) = p.lead_words.last_mut() {
        let trimmed = last.text.trim_end().to_string();
        last.text = trimmed;
    }
    if let Some(last) = p.bg_words.last_mut() {
        let trimmed = last.text.trim_end().to_string();
        last.text = trimmed;
    }

    let mut words = Vec::new();
    let (text, bg_text) = if !p.lead_words.is_empty() {
        let lead_joined: String = p.lead_words.iter().map(|w| w.text.as_str()).collect();
        let bg_joined: String = p.bg_words.iter().map(|w| w.text.as_str()).collect();
        words.extend(p.lead_words);
        words.extend(p.bg_words);
        let bg = if bg_joined.trim().is_empty() {
            None
        } else {
            Some(bg_joined.trim().to_string())
        };
        (lead_joined.trim().to_string(), bg)
    } else if !p.bg_words.is_empty() {
        // Background-only paragraph
        let bg_joined: String = p.bg_words.iter().map(|w| w.text.as_str()).collect();
        words.extend(p.bg_words);
        (bg_joined.trim().to_string(), None)
    } else {
        // Line-synced TTML without <span> elements
        let lead = collapse_ws(p.raw_lead_text.trim());
        let bg = collapse_ws(p.raw_bg_text.trim());
        let bg_opt = if bg.is_empty() { None } else { Some(bg) };
        (lead, bg_opt)
    };

    if text.is_empty() && bg_text.is_none() {
        return None;
    }

    // Fix zero-duration words by extending to next word or line end
    for i in 0..words.len() {
        if words[i].end_ms <= words[i].start_ms {
            let fallback = words
                .get(i + 1)
                .map(|w| w.start_ms)
                .unwrap_or(p.end_ms)
                .max(words[i].start_ms);
            words[i].end_ms = fallback;
        }
    }

    Some(LyricLine {
        start_ms: p.start_ms,
        end_ms: p.end_ms,
        agent: p.agent,
        text,
        transliteration: None,
        words,
        bg_text,
        is_instrumental: false,
    })
}

fn get_attr(e: &BytesStart<'_>, names: &[&str]) -> Option<String> {
    for attr in e.attributes().flatten() {
        let key = attr.key.as_ref();
        let local_name = attr.key.local_name();
        let local = local_name.as_ref();
        if (names.contains(&key) || names.contains(&local))
            && let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
        {
            return Some(val.into_owned());
        }
    }
    None
}

fn is_rtl_language(lang: &str) -> bool {
    let base = lang
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    RTL_LANGS.contains(&base.as_str())
}

pub fn parse_ttml_time(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(ms_str) = s.strip_suffix("ms") {
        let val: f64 = ms_str.trim().parse().ok()?;
        return Some(val.max(0.0).round() as u64);
    }
    if let Some(sec_str) = s.strip_suffix('s') {
        let val: f64 = sec_str.trim().parse().ok()?;
        return Some((val.max(0.0) * 1000.0).round() as u64);
    }

    let parts: Vec<&str> = s.split(':').collect();
    let total_secs = match parts.len() {
        3 => {
            let h: f64 = parts[0].parse().ok()?;
            let m: f64 = parts[1].parse().ok()?;
            let sec: f64 = parts[2].parse().ok()?;
            h * 3600.0 + m * 60.0 + sec
        }
        2 => {
            let m: f64 = parts[0].parse().ok()?;
            let sec: f64 = parts[1].parse().ok()?;
            m * 60.0 + sec
        }
        1 => parts[0].parse::<f64>().ok()?,
        _ => return None,
    };
    Some((total_secs.max(0.0) * 1000.0).round() as u64)
}

/// Parses QRC (QQ Music word-synced lyrics, either XML `<QrcInfos>...LyricContent="..."` or raw).
pub fn parse_qrc(
    raw: &str,
    source: LyricsSource,
    song_hint: Option<&str>,
    artist_hint: Option<&str>,
) -> Result<LyricsDocument, String> {
    let body = extract_qrc_content(raw);
    let mut lines: Vec<LyricLine> = Vec::new();
    let mut current_agent: Option<String> = None;
    let mut agent_map: HashMap<String, String> = HashMap::new();
    let mut has_word_sync = false;

    for raw_line in body.lines() {
        let line = raw_line.trim();
        let Some(hdr) = QRC_LINE_RE.captures(line) else {
            continue;
        };
        let line_start: u64 = hdr[1].parse().unwrap_or(0);
        let line_dur: u64 = hdr[2].parse().unwrap_or(0);
        let line_end = line_start.saturating_add(line_dur);

        let rest = &line[hdr[0].len()..];
        let mut words = Vec::new();
        let mut cursor = 0usize;

        for caps in QRC_WORD_RE.captures_iter(rest) {
            let whole = caps.get(0).unwrap();
            let text = &rest[cursor..whole.start()];
            let w_start: u64 = caps[1].parse().unwrap_or(line_start);
            let w_dur: u64 = caps[2].parse().unwrap_or(0);
            words.push(LyricWord {
                text: text.to_string(),
                start_ms: w_start,
                end_ms: w_start.saturating_add(w_dur),
                is_background: false,
            });
            cursor = whole.end();
        }

        if words.is_empty() && !rest.trim().is_empty() {
            let full_text = rest.trim().to_string();
            if should_skip_qrc_line(&full_text, lines.len(), song_hint, artist_hint) {
                continue;
            }
            lines.push(LyricLine {
                start_ms: line_start,
                end_ms: line_end,
                agent: current_agent.clone(),
                text: full_text,
                transliteration: None,
                words: Vec::new(),
                bg_text: None,
                is_instrumental: false,
            });
            continue;
        }

        // Fill zero-duration word end_ms
        for i in 0..words.len() {
            if words[i].end_ms <= words[i].start_ms {
                let next_start = words
                    .get(i + 1)
                    .map(|w| w.start_ms)
                    .unwrap_or(line_end)
                    .max(words[i].start_ms);
                words[i].end_ms = next_start;
            }
        }

        let full_text: String = words.iter().map(|w| w.text.as_str()).collect();
        let trimmed = full_text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if should_skip_qrc_line(trimmed, lines.len(), song_hint, artist_hint) {
            continue;
        }

        // Detect singer prefix like "The Weeknd：" or "男："
        if let Some((prefix, remainder)) = split_singer_prefix(trimmed) {
            let next_num = agent_map.len() + 1;
            let agent_id = agent_map
                .entry(prefix.to_string())
                .or_insert_with(|| format!("v{next_num}"))
                .clone();
            current_agent = Some(agent_id);
            if remainder.is_empty() {
                continue;
            }
            // Trim prefix tokens from words
            strip_prefix_from_words(&mut words, trimmed.len() - remainder.len());
        }

        if !words.is_empty() {
            has_word_sync = true;
        }

        let final_text: String = words.iter().map(|w| w.text.as_str()).collect();
        let final_trimmed = final_text.trim().to_string();
        if final_trimmed.is_empty() {
            continue;
        }

        lines.push(LyricLine {
            start_ms: line_start,
            end_ms: line_end,
            agent: current_agent.clone(),
            text: final_trimmed,
            transliteration: None,
            words,
            bg_text: None,
            is_instrumental: false,
        });
    }

    if lines.is_empty() {
        return Err("QRC contained no lyric lines".to_string());
    }

    lines.sort_by_key(|l| l.start_ms);
    fix_line_end_times(&mut lines);

    Ok(LyricsDocument {
        source,
        sync_kind: if has_word_sync {
            SyncKind::Word
        } else {
            SyncKind::Line
        },
        is_rtl: false,
        language: None,
        attribution: None,
        lines,
    })
}

fn extract_qrc_content(raw: &str) -> String {
    if let Some(pos) = raw.find("LyricContent=\"") {
        let after = &raw[pos + "LyricContent=\"".len()..];
        if let Some(end) = after.find('"') {
            let inner = &after[..end];
            return unescape(inner)
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| inner.to_string());
        }
    }
    raw.to_string()
}

fn should_skip_qrc_line(
    text: &str,
    existing_count: usize,
    song_hint: Option<&str>,
    artist_hint: Option<&str>,
) -> bool {
    if QRC_CREDIT_RE.is_match(text) {
        return true;
    }
    if existing_count < 3
        && let (Some(song), Some(artist)) = (song_hint, artist_hint)
    {
        let t_norm = text.to_ascii_lowercase();
        let s_norm = song.trim().to_ascii_lowercase();
        let a_norm = artist.trim().to_ascii_lowercase();
        if !s_norm.is_empty()
            && !a_norm.is_empty()
            && t_norm.contains(&s_norm)
            && t_norm.contains(&a_norm)
            && t_norm.len() <= s_norm.len() + a_norm.len() + 12
        {
            return true;
        }
    }
    false
}

fn split_singer_prefix(text: &str) -> Option<(&str, &str)> {
    // Only treat short prefix ending with full-width `：` (or `:` if single short speaker name)
    if let Some((left, right)) = text.split_once('：') {
        let l = left.trim();
        if !l.is_empty() && l.chars().count() <= 24 {
            return Some((l, right.trim_start()));
        }
    }
    None
}

fn strip_prefix_from_words(words: &mut Vec<LyricWord>, mut bytes_to_strip: usize) {
    while bytes_to_strip > 0 && !words.is_empty() {
        let len = words[0].text.len();
        if len <= bytes_to_strip {
            bytes_to_strip -= len;
            words.remove(0);
        } else {
            // Safe char-boundary slice
            let mut cut = bytes_to_strip;
            while !words[0].text.is_char_boundary(cut) && cut < len {
                cut += 1;
            }
            words[0].text = words[0].text[cut..].trim_start().to_string();
            break;
        }
    }
}

/// Parses standard LRC and Enhanced LRC (`<mm:ss.xx>word`) lyrics.
pub fn parse_lrc(
    raw: &str,
    source: LyricsSource,
    attribution: Option<Attribution>,
) -> Result<LyricsDocument, String> {
    let mut offset_ms: i64 = 0;
    let mut raw_entries: Vec<(u64, String)> = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(meta) = LRC_META_RE.captures(trimmed) {
            if meta[1].eq_ignore_ascii_case("offset")
                && let Ok(off) = meta[2].trim().parse::<i64>()
            {
                offset_ms = off;
            }
            continue;
        }

        let mut timestamps = Vec::new();
        let mut cursor = 0usize;
        while let Some(m) = LRC_LINE_TAG_RE.find(&trimmed[cursor..]) {
            if m.start() != 0 {
                break;
            }
            let caps = LRC_LINE_TAG_RE.captures(&trimmed[cursor..]).unwrap();
            if let Some(ms) = parse_lrc_timestamp(&caps[1], &caps[2], &caps[3]) {
                timestamps.push(ms);
            }
            cursor += m.end();
        }

        if timestamps.is_empty() {
            continue;
        }
        let body = trimmed[cursor..].trim();
        for ts in timestamps {
            let shifted = if offset_ms >= 0 {
                ts.saturating_sub(offset_ms as u64)
            } else {
                ts.saturating_add(offset_ms.unsigned_abs())
            };
            raw_entries.push((shifted, body.to_string()));
        }
    }

    if raw_entries.is_empty() {
        return Err("LRC contained no timed lines".to_string());
    }

    raw_entries.sort_by_key(|(ts, _)| *ts);

    let total = raw_entries.len();
    let mut lines = Vec::with_capacity(total);
    let mut has_enhanced_words = false;

    for (idx, (start_ms, body)) in raw_entries.into_iter().enumerate() {
        let trimmed = body.trim();
        if trimmed.is_empty() {
            // Blank timestamped line serves as end marker for the previous line
            if let Some(prev) = lines.last_mut() {
                let prev_line: &mut LyricLine = prev;
                if prev_line.end_ms <= prev_line.start_ms {
                    prev_line.end_ms = start_ms;
                }
            }
            continue;
        }

        // Skip Kugou credit lines near head/tail
        let near_edge = idx < 12 || idx + 12 >= total;
        if near_edge
            && source == LyricsSource::BetterLyricsKugou
            && (QRC_CREDIT_RE.is_match(trimmed) || KUGOU_BANNED_RE.is_match(trimmed))
        {
            continue;
        }

        if trimmed == "纯音乐，请欣赏" {
            lines.push(LyricLine {
                start_ms,
                end_ms: start_ms.saturating_add(30_000),
                agent: None,
                text: "Instrumental".to_string(),
                transliteration: None,
                words: Vec::new(),
                bg_text: None,
                is_instrumental: true,
            });
            continue;
        }

        let words = parse_enhanced_lrc_words(trimmed, start_ms);
        if !words.is_empty() {
            has_enhanced_words = true;
            let text: String = words.iter().map(|w| w.text.as_str()).collect();
            lines.push(LyricLine {
                start_ms,
                end_ms: start_ms,
                agent: None,
                text: text.trim().to_string(),
                transliteration: None,
                words,
                bg_text: None,
                is_instrumental: false,
            });
        } else {
            lines.push(LyricLine {
                start_ms,
                end_ms: start_ms,
                agent: None,
                text: trimmed.to_string(),
                transliteration: None,
                words: Vec::new(),
                bg_text: None,
                is_instrumental: false,
            });
        }
    }

    if lines.is_empty() {
        return Err("LRC contained no valid lyric lines".to_string());
    }

    fix_line_end_times(&mut lines);

    // Fix trailing word end times in enhanced LRC lines
    for line in &mut lines {
        let line_end = line.end_ms;
        let len = line.words.len();
        for i in 0..len {
            if line.words[i].end_ms <= line.words[i].start_ms {
                let next_start = line
                    .words
                    .get(i + 1)
                    .map(|w| w.start_ms)
                    .unwrap_or(line_end)
                    .max(line.words[i].start_ms);
                line.words[i].end_ms = next_start;
            }
        }
    }

    Ok(LyricsDocument {
        source,
        sync_kind: if has_enhanced_words {
            SyncKind::Word
        } else {
            SyncKind::Line
        },
        is_rtl: false,
        language: None,
        attribution,
        lines,
    })
}

fn parse_enhanced_lrc_words(body: &str, line_start_ms: u64) -> Vec<LyricWord> {
    let matches: Vec<_> = ELRC_WORD_RE.captures_iter(body).collect();
    if matches.is_empty() {
        return Vec::new();
    }

    let mut words = Vec::with_capacity(matches.len());
    for i in 0..matches.len() {
        let caps = &matches[i];
        let full = caps.get(0).unwrap();
        let word_start = parse_lrc_timestamp(&caps[1], &caps[2], &caps[3]).unwrap_or(line_start_ms);
        let text_start = full.end();
        let text_end = if i + 1 < matches.len() {
            matches[i + 1].get(0).unwrap().start()
        } else {
            body.len()
        };
        let text = &body[text_start..text_end];
        if !text.is_empty() {
            words.push(LyricWord {
                text: text.to_string(),
                start_ms: word_start,
                end_ms: word_start,
                is_background: false,
            });
        }
    }
    words
}

fn parse_lrc_timestamp(min_str: &str, sec_str: &str, frac_str: &str) -> Option<u64> {
    let mins: u64 = min_str.parse().ok()?;
    let secs: u64 = sec_str.parse().ok()?;
    let raw_frac: u64 = frac_str.parse().ok()?;
    let millis = match frac_str.len() {
        1 => raw_frac * 100,
        2 => raw_frac * 10,
        _ => raw_frac,
    };
    Some(mins * 60_000 + secs * 1_000 + millis)
}

pub fn parse_plain(
    raw: &str,
    source: LyricsSource,
    attribution: Option<Attribution>,
) -> LyricsDocument {
    let lines = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| LyricLine {
            start_ms: 0,
            end_ms: 0,
            agent: None,
            text: l.to_string(),
            transliteration: None,
            words: Vec::new(),
            bg_text: None,
            is_instrumental: false,
        })
        .collect();
    LyricsDocument {
        source,
        sync_kind: SyncKind::Plain,
        is_rtl: false,
        language: None,
        attribution,
        lines,
    }
}

fn fix_line_end_times(lines: &mut [LyricLine]) {
    let len = lines.len();
    for i in 0..len {
        if lines[i].end_ms <= lines[i].start_ms {
            let next_start = if i + 1 < len {
                lines[i + 1].start_ms.max(lines[i].start_ms)
            } else {
                lines[i].start_ms.saturating_add(5000)
            };
            lines[i].end_ms = next_start;
        }
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_betterlyrics_ttml_preserving_syllables_and_spaces() {
        let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" xmlns:lrc="http://example.com/lrc" xml:lang="en">
  <head>
    <metadata>
      <transliterations>
        <transliteration xml:lang="en-test">
          <text for="L20"><span begin="1:47.105" end="1:49.596">translit test</span></text>
        </transliteration>
      </transliterations>
    </metadata>
  </head>
  <body>
    <div>
      <p begin="1:47.105" end="1:49.596" lrc:key="L20" ttm:agent="v1"><span begin="1:47.105" end="1:47.347">The</span> <span begin="1:47.347" end="1:47.930">city&apos;s</span> <span begin="1:47.930" end="1:48.313">cold</span> <span begin="1:48.313" end="1:48.647">and</span> <span begin="1:48.647" end="1:48.995">emp</span><span begin="1:48.995" end="1:49.596">ty</span></p>
      <p begin="2:19.610" end="2:23.809" lrc:key="L27" ttm:agent="v1"><span begin="2:19.610" end="2:21.445">Let you </span><span begin="2:21.445" end="2:22.261">know</span> <span ttm:role="x-bg"><span begin="2:21.720" end="2:23.809">(Back to know)</span></span></p>
    </div>
  </body>
</tt>"#;

        let doc = parse_ttml_full(ttml, LyricsSource::BetterLyricsTtml, None).unwrap();
        assert_eq!(doc.sync_kind, SyncKind::Syllable);
        assert_eq!(doc.language.as_deref(), Some("en"));
        assert!(!doc.is_rtl);
        assert_eq!(doc.lines.len(), 2);

        let l0 = &doc.lines[0];
        assert_eq!(l0.text, "The city's cold and empty");
        assert_eq!(l0.transliteration.as_deref(), Some("translit test"));
        assert_eq!(l0.words.len(), 6);
        assert_eq!(l0.words[0].text, "The ");
        assert_eq!(l0.words[4].text, "emp");
        assert_eq!(l0.words[5].text, "ty");

        let l1 = &doc.lines[1];
        assert_eq!(l1.text, "Let you know");
        assert_eq!(l1.bg_text.as_deref(), Some("(Back to know)"));
    }

    #[test]
    fn detects_rtl_language_in_ttml() {
        let ttml = r#"<tt xml:lang="ar" xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="0:01.000" end="0:03.000">مرحبا</p></div></body></tt>"#;
        let doc = parse_ttml_full(ttml, LyricsSource::BetterLyricsTtml, None).unwrap();
        assert!(doc.is_rtl);
        assert_eq!(doc.sync_kind, SyncKind::Line);
    }

    #[test]
    fn parses_qq_qrc_and_drops_credits() {
        let qrc = r#"<?xml version="1.0" encoding="utf-8"?><QrcInfos><Lyric_1 LyricType="1" LyricContent="[ti:Wanderlust]&#10;[5767,324]Wanderlust - (5767,109)The (5876,106)Weeknd(5982,109)&#10;[6091,2858]Lyrics (6091,125)by：(6216,117)QUENNEVILLE(6333,120)&#10;[12765,752]The (12765,487)Weeknd：(13252,265)&#10;[13517,1500]Good (13517,500)girls(14017,1000)"/></QrcInfos>"#;

        let doc = parse_qrc(
            qrc,
            LyricsSource::BetterLyricsQq,
            Some("Wanderlust"),
            Some("The Weeknd"),
        )
        .unwrap();
        assert_eq!(doc.sync_kind, SyncKind::Word);
        assert_eq!(doc.lines.len(), 1);
        assert_eq!(doc.lines[0].text, "Good girls");
        assert_eq!(doc.lines[0].agent.as_deref(), Some("v1"));
        assert_eq!(doc.lines[0].words.len(), 2);
    }

    #[test]
    fn parses_standard_and_enhanced_lrc() {
        let lrc = "[offset:100]\n[00:10.50][01:00.00]Chorus line\n[00:20.00]<00:20.00>Word <00:20.50>by <00:21.00>word\n";
        let doc = parse_lrc(lrc, LyricsSource::BetterLyricsKugou, None).unwrap();
        assert_eq!(doc.sync_kind, SyncKind::Word);
        assert_eq!(doc.lines.len(), 3);
        assert_eq!(doc.lines[0].start_ms, 10_400);
        assert_eq!(doc.lines[1].text, "Word by word");
        assert_eq!(doc.lines[1].words.len(), 3);
        assert_eq!(doc.lines[2].start_ms, 59_900);
    }
}
