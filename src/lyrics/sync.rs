use crate::lyrics::{LyricLine, LyricsDocument, SyncKind};

#[derive(Debug, Clone, PartialEq)]
pub struct WordSlice {
    pub utf16_start: u32,
    pub utf16_len: u32,
    pub progress: f32,
    pub is_background: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActiveLineView {
    pub line_index: usize,
    pub text: String,
    pub secondary_text: Option<String>,
    pub words: Vec<WordSlice>,
    pub line_progress: f32,
    pub is_word_synced: bool,
    pub is_rtl: bool,
    pub is_interlude: bool,
    pub interlude_dots: u8,
}

pub fn resolve_active_line(
    doc: &LyricsDocument,
    raw_position_ms: u64,
    offset_ms: i64,
    show_transliteration: bool,
) -> Option<ActiveLineView> {
    if doc.lines.is_empty() {
        return None;
    }

    let pos_ms = if offset_ms >= 0 {
        raw_position_ms.saturating_add(offset_ms as u64)
    } else {
        raw_position_ms.saturating_sub(offset_ms.unsigned_abs())
    };

    if matches!(doc.sync_kind, SyncKind::Plain) {
        return Some(ActiveLineView {
            line_index: 0,
            text: doc.lines[0].text.clone(),
            secondary_text: doc.lines.get(1).map(|l| l.text.clone()),
            words: Vec::new(),
            line_progress: 0.0,
            is_word_synced: false,
            is_rtl: doc.is_rtl,
            is_interlude: false,
            interlude_dots: 0,
        });
    }

    // Find all lines active at `pos_ms`; prefer the latest-started active line so
    // overlapping background echoes from the previous line do not block the new lead line.
    let active_idx = doc
        .lines
        .iter()
        .enumerate()
        .filter(|(_, line)| pos_ms >= line.start_ms && pos_ms < line.effective_end_ms(doc))
        .max_by_key(|(idx, line)| (line.start_ms, *idx))
        .map(|(idx, _)| idx);

    if let Some(idx) = active_idx {
        let line = &doc.lines[idx];
        if line.is_instrumental {
            let dur = line
                .effective_end_ms(doc)
                .saturating_sub(line.start_ms)
                .max(1);
            let frac = ((pos_ms - line.start_ms) as f32 / dur as f32).clamp(0.0, 1.0);
            let dots = (((frac * 3.0) as u8) + 1).clamp(1, 3);
            return Some(ActiveLineView {
                line_index: idx,
                text: "♪ • • •".to_string(),
                secondary_text: next_line_preview(doc, idx),
                words: Vec::new(),
                line_progress: frac,
                is_word_synced: false,
                is_rtl: false,
                is_interlude: true,
                interlude_dots: dots,
            });
        }

        let is_word_synced =
            !line.words.is_empty() && matches!(doc.sync_kind, SyncKind::Syllable | SyncKind::Word);

        let words = if is_word_synced {
            build_word_slices(line, pos_ms)
        } else {
            Vec::new()
        };

        let end_ms = line.effective_end_ms(doc);
        let line_dur = end_ms.saturating_sub(line.start_ms).max(1);
        let line_progress =
            ((pos_ms.saturating_sub(line.start_ms)) as f32 / line_dur as f32).clamp(0.0, 1.0);

        let secondary_text = if show_transliteration {
            line.transliteration
                .clone()
                .or_else(|| line.bg_text.clone())
                .or_else(|| next_line_preview(doc, idx))
        } else {
            line.bg_text.clone().or_else(|| next_line_preview(doc, idx))
        };

        return Some(ActiveLineView {
            line_index: idx,
            text: line.text.clone(),
            secondary_text,
            words,
            line_progress,
            is_word_synced,
            is_rtl: doc.is_rtl,
            is_interlude: false,
            interlude_dots: 0,
        });
    }

    // No line is directly active right now — check if we are in an intro or interlude gap.
    let next_idx = doc.lines.iter().position(|l| l.start_ms > pos_ms);
    match next_idx {
        Some(0) => {
            let first = &doc.lines[0];
            let gap = first.start_ms.saturating_sub(pos_ms);
            if gap > 3000 {
                let dots = interlude_dots(pos_ms, 0, first.start_ms);
                Some(ActiveLineView {
                    line_index: 0,
                    text: format_dots(dots),
                    secondary_text: Some(first.text.clone()),
                    words: Vec::new(),
                    line_progress: 0.0,
                    is_word_synced: false,
                    is_rtl: false,
                    is_interlude: true,
                    interlude_dots: dots,
                })
            } else {
                // Within 3s lead-in: show upcoming line dimly ready to start
                Some(ActiveLineView {
                    line_index: 0,
                    text: first.text.clone(),
                    secondary_text: next_line_preview(doc, 0),
                    words: build_word_slices(first, pos_ms),
                    line_progress: 0.0,
                    is_word_synced: !first.words.is_empty(),
                    is_rtl: doc.is_rtl,
                    is_interlude: false,
                    interlude_dots: 0,
                })
            }
        }
        Some(n_idx) => {
            let prev = &doc.lines[n_idx - 1];
            let next = &doc.lines[n_idx];
            let prev_end = prev.effective_end_ms(doc);
            let gap = next.start_ms.saturating_sub(prev_end);

            if gap >= 4500 && pos_ms.saturating_sub(prev_end) >= 800 {
                let dots = interlude_dots(pos_ms, prev_end, next.start_ms);
                Some(ActiveLineView {
                    line_index: n_idx,
                    text: format_dots(dots),
                    secondary_text: Some(next.text.clone()),
                    words: Vec::new(),
                    line_progress: 0.0,
                    is_word_synced: false,
                    is_rtl: false,
                    is_interlude: true,
                    interlude_dots: dots,
                })
            } else {
                // Hold the just-finished line briefly during short breaths between lines
                Some(ActiveLineView {
                    line_index: n_idx - 1,
                    text: prev.text.clone(),
                    secondary_text: Some(next.text.clone()),
                    words: build_word_slices(prev, pos_ms),
                    line_progress: 1.0,
                    is_word_synced: !prev.words.is_empty(),
                    is_rtl: doc.is_rtl,
                    is_interlude: false,
                    interlude_dots: 0,
                })
            }
        }
        None => {
            // After last line
            let last_idx = doc.lines.len() - 1;
            let last = &doc.lines[last_idx];
            let last_end = last.effective_end_ms(doc);
            if pos_ms.saturating_sub(last_end) < 4000 {
                Some(ActiveLineView {
                    line_index: last_idx,
                    text: last.text.clone(),
                    secondary_text: doc.attribution.as_ref().and_then(|a| {
                        a.submitter_name
                            .as_ref()
                            .map(|s| format!("{} · {}", a.provider_name, s))
                    }),
                    words: build_word_slices(last, pos_ms),
                    line_progress: 1.0,
                    is_word_synced: !last.words.is_empty(),
                    is_rtl: doc.is_rtl,
                    is_interlude: false,
                    interlude_dots: 0,
                })
            } else if let Some(attr) = &doc.attribution {
                let credit = match &attr.submitter_name {
                    Some(sub) => {
                        format!("Lyrics from {} · submitted by {}", attr.provider_name, sub)
                    }
                    None => format!("Lyrics from {}", attr.provider_name),
                };
                Some(ActiveLineView {
                    line_index: last_idx,
                    text: credit,
                    secondary_text: None,
                    words: Vec::new(),
                    line_progress: 1.0,
                    is_word_synced: false,
                    is_rtl: false,
                    is_interlude: false,
                    interlude_dots: 0,
                })
            } else {
                Some(ActiveLineView {
                    line_index: last_idx,
                    text: "♪".to_string(),
                    secondary_text: None,
                    words: Vec::new(),
                    line_progress: 1.0,
                    is_word_synced: false,
                    is_rtl: false,
                    is_interlude: true,
                    interlude_dots: 0,
                })
            }
        }
    }
}

fn build_word_slices(line: &LyricLine, pos_ms: u64) -> Vec<WordSlice> {
    // Only map words that belong to `line.text` (either lead-only words, or all words if the line is bg-only)
    let has_lead = line.words.iter().any(|w| !w.is_background);
    let mut slices = Vec::with_capacity(line.words.len());
    let mut utf16_cursor: u32 = 0;

    for w in &line.words {
        if has_lead && w.is_background {
            continue;
        }
        let len16 = w.text.encode_utf16().count() as u32;
        let progress = if pos_ms <= w.start_ms {
            0.0
        } else if pos_ms >= w.end_ms {
            1.0
        } else {
            let dur = w.end_ms.saturating_sub(w.start_ms).max(1);
            ((pos_ms - w.start_ms) as f32 / dur as f32).clamp(0.0, 1.0)
        };
        slices.push(WordSlice {
            utf16_start: utf16_cursor,
            utf16_len: len16,
            progress,
            is_background: w.is_background,
        });
        utf16_cursor += len16;
    }

    slices
}

fn next_line_preview(doc: &LyricsDocument, idx: usize) -> Option<String> {
    doc.lines
        .get(idx + 1)
        .filter(|l| !l.is_instrumental && !l.text.trim().is_empty())
        .map(|l| l.text.clone())
}

fn interlude_dots(pos_ms: u64, start_ms: u64, end_ms: u64) -> u8 {
    let span = end_ms.saturating_sub(start_ms).max(1);
    let elapsed = pos_ms.saturating_sub(start_ms);
    let frac = (elapsed as f32 / span as f32).clamp(0.0, 0.999);
    ((frac * 3.0) as u8 + 1).clamp(1, 3)
}

fn format_dots(dots: u8) -> String {
    match dots {
        1 => "♪ •".to_string(),
        2 => "♪ • •".to_string(),
        _ => "♪ • • •".to_string(),
    }
}

impl LyricLine {
    pub fn effective_end_ms(&self, doc: &LyricsDocument) -> u64 {
        if self.end_ms > self.start_ms {
            return self.end_ms;
        }
        // Fallback: infer from next line or +5s
        if let Some(pos) = doc.lines.iter().position(|l| std::ptr::eq(l, self))
            && let Some(next) = doc.lines.get(pos + 1)
            && next.start_ms > self.start_ms
        {
            return next.start_ms;
        }
        self.start_ms.saturating_add(5000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::{Attribution, LyricWord, LyricsSource};

    #[test]
    fn resolves_syllable_progress_with_utf16_offsets() {
        let doc = LyricsDocument {
            source: LyricsSource::BetterLyricsTtml,
            sync_kind: SyncKind::Syllable,
            is_rtl: false,
            language: Some("en".into()),
            attribution: None,
            lines: vec![LyricLine {
                start_ms: 10_000,
                end_ms: 12_000,
                agent: Some("v1".into()),
                text: "Café🎵 glow".into(),
                transliteration: None,
                words: vec![
                    LyricWord {
                        text: "Café🎵 ".into(), // C(1) a(1) f(1) é(1) 🎵(2) ' '(1) = 7 UTF-16 units!
                        start_ms: 10_000,
                        end_ms: 11_000,
                        is_background: false,
                    },
                    LyricWord {
                        text: "glow".into(),
                        start_ms: 11_000,
                        end_ms: 12_000,
                        is_background: false,
                    },
                ],
                bg_text: None,
                is_instrumental: false,
            }],
        };

        let view = resolve_active_line(&doc, 11_500, 0, false).unwrap();
        assert_eq!(view.words.len(), 2);
        assert_eq!(view.words[0].utf16_start, 0);
        assert_eq!(view.words[0].utf16_len, 7);
        assert!((view.words[0].progress - 1.0).abs() < 0.01);
        assert_eq!(view.words[1].utf16_start, 7);
        assert_eq!(view.words[1].utf16_len, 4);
        assert!((view.words[1].progress - 0.5).abs() < 0.01);
    }

    #[test]
    fn unison_attribution_appears_after_final_line() {
        let doc = LyricsDocument {
            source: LyricsSource::Unison,
            sync_kind: SyncKind::Line,
            is_rtl: false,
            language: None,
            attribution: Some(Attribution {
                provider_name: "Unison".into(),
                song_url: Some("https://unison.betterlyrics.org/song/abc".into()),
                submitter_name: Some("boidu".into()),
                submitter_url: Some("https://unison.betterlyrics.org/curator/123".into()),
            }),
            lines: vec![LyricLine {
                start_ms: 1000,
                end_ms: 3000,
                agent: None,
                text: "Final line".into(),
                transliteration: None,
                words: vec![],
                bg_text: None,
                is_instrumental: false,
            }],
        };

        let view = resolve_active_line(&doc, 8000, 0, false).unwrap();
        assert_eq!(view.text, "Lyrics from Unison · submitted by boidu");
    }
}
