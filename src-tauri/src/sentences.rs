// Splits recognized text into sentences and uses the word times to say where each one lies in the audio.
use crate::transcribe_ffi::Word;

/// A sentence and its place in the audio, in seconds. Consecutive sentences touch: `end` == next `start`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Sentence {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

const ABBREVIATIONS: &[&str] = &[
    "mr", "mrs", "ms", "dr", "prof", "st", "jr", "sr", "vs", "no", "inc", "corp", "ltd", "co",
    "gen", "sen", "rep", "gov", "lt", "col", "sgt", "etc", "approx", "dept", "fig",
];

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}')
}

/// Too short to stand on a line of its own ("Yes.", "はい。").
fn is_short(s: &str) -> bool {
    let n = s.trim().chars().count();
    n < if s.chars().any(is_cjk) { 6 } else { 12 }
}

/// Byte offsets where a new sentence starts, not counting 0.
fn starts(text: &str) -> Vec<usize> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = Vec::new();
    for (i, &(at, c)) in chars.iter().enumerate() {
        let next = |n: usize| chars.get(i + n).map(|x| x.1);
        if matches!(c, '。' | '！' | '？') {
            // A stop inside brackets or before another mark does not end the sentence.
            if let Some(&(pos, n)) = chars.get(i + 1) {
                if !matches!(n, '。' | '！' | '？' | '」' | '』' | '）' | ')' | '"' | '”') {
                    out.push(pos);
                }
            }
        } else if matches!(c, '.' | '!' | '?') {
            let quote = usize::from(matches!(next(1), Some('"' | '\'' | '”' | '’' | ')')));
            if !next(1 + quote).is_some_and(char::is_whitespace) {
                continue;
            }
            let Some(&(pos, first)) = chars[i + 1 + quote..].iter().find(|x| !x.1.is_whitespace())
            else {
                continue;
            };
            if first.is_lowercase() {
                continue;
            }
            if c == '.' {
                let word = text[..at].rsplit(char::is_whitespace).next().unwrap_or("");
                let word = word.trim_start_matches(['(', '"', '“']);
                let initial = word.chars().count() == 1
                    && word.chars().all(char::is_uppercase)
                    && word != "I";
                if initial
                    || word.contains('.')
                    || ABBREVIATIONS.contains(&word.to_lowercase().as_str())
                {
                    continue;
                }
            }
            out.push(pos);
        }
    }
    out
}

/// Sentences of `text` with the byte offset each starts at; very short ones stay with a neighbour.
fn split(text: &str) -> Vec<(usize, &str)> {
    let mut out: Vec<(usize, &str)> = Vec::new();
    let mut from = 0;
    let mut cuts = starts(text);
    cuts.push(text.len());
    for (i, &to) in cuts.iter().enumerate() {
        let last = i + 1 == cuts.len();
        if is_short(&text[from..to]) {
            if !last {
                continue; // goes with the sentence after it
            }
            if let Some(prev) = out.last_mut() {
                prev.1 = &text[prev.0..to];
                continue;
            }
        }
        out.push((from, &text[from..to]));
        from = to;
    }
    out
}

/// One line per sentence, for text whose times are not needed.
pub fn lines(text: &str) -> String {
    split(text)
        .iter()
        .map(|s| s.1.trim())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Sentences of `text`, spoken in `duration` seconds of audio. `offset_ms` is what `words` times start at.
/// Without usable word times the text stays in one piece.
pub fn timed(text: &str, words: &[Word], offset_ms: i64, duration: f64) -> Vec<Sentence> {
    let whole = || {
        vec![Sentence {
            text: text.trim().to_string(),
            start: 0.0,
            end: duration,
        }]
    };
    let parts = split(text);
    // Where each word is in the text. Punctuation may be missing from the words, so search forward.
    let mut at = 0;
    let mut placed = Vec::new();
    for w in words {
        let t = w.text.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(i) = text[at..].find(t) {
            placed.push((at + i, w));
            at += i + t.len();
        }
    }
    let mut cuts = vec![0.0];
    for &(from, _) in &parts[1..] {
        let before = placed.iter().rev().find(|p| p.0 < from);
        let after = placed.iter().find(|p| p.0 >= from);
        let (Some(b), Some(a)) = (before, after) else {
            return whole();
        };
        let mid = ((b.1.t1 + a.1.t0) / 2 - offset_ms) as f64 / 1000.0;
        if mid <= *cuts.last().unwrap() || mid >= duration {
            return whole();
        }
        cuts.push(mid);
    }
    cuts.push(duration);
    let mut out = Vec::new();
    for (&(from, part), c) in parts.iter().zip(cuts.windows(2)) {
        let mut edges = vec![(from, c[0])];
        for (at, ms) in breaks(text, from, from + part.len(), &placed) {
            let sec = (ms - offset_ms) as f64 / 1000.0;
            if sec > edges.last().unwrap().1 && sec < c[1] {
                edges.push((at, sec));
            }
        }
        edges.push((from + part.len(), c[1]));
        out.extend(edges.windows(2).map(|e| Sentence {
            text: text[e[0].0..e[1].0].trim().to_string(),
            start: e[0].1,
            end: e[1].1,
        }));
    }
    out
}

/// Whether `before` ends like a clause, going by its words alone, when `after` follows it.
fn ends_clause(before: &str, after: &str) -> bool {
    let ends = |all: &[&str]| all.iter().any(|e| before.ends_with(e));
    let goes_on = ["が", "け", "の", "か", "よ", "ね", "と", "し", "から"];
    ends(&[
        "、",
        ",",
        ";",
        "けれども",
        "けど",
        "ので",
        "ですね",
        "ますね",
    ]) || ends(&["です", "ます", "でした", "ました", "ません", "ください"])
        && !goes_on.iter().any(|w| after.starts_with(w))
}

/// How well a line may end between `before` and `after`, going by the words alone; `None` inside a word or phrase.
/// Japanese has no spaces: a phrase begins where another script follows hiragana (引|き込む is inside a word, で|引き込む
/// is not), and a pause alone does not tell, as people also stop in the middle of a phrase.
fn boundary(before: &str, after: &str) -> Option<i64> {
    let kana = |c: char| matches!(c, '\u{3041}'..='\u{309f}');
    let (Some(a), Some(b)) = (before.chars().last(), after.chars().next()) else {
        return None;
    };
    if ends_clause(before, after) {
        return Some(2000);
    }
    if !before.chars().chain(after.chars()).any(kana) || !a.is_alphanumeric() {
        return Some(0);
    }
    if !kana(a) || kana(b) {
        return None;
    }
    let links = ["て", "で", "から", "たら", "れば", "たり", "し"];
    Some(if links.iter().any(|e| before.ends_with(e)) {
        200
    } else {
        0
    })
}

/// Where to divide `text[from..to]` when it is too long for one line: after a clause if there is one, else at a pause
/// between phrases. Text without punctuation would otherwise grow until the recognizer's limit. Gives byte offsets and the
/// time (ms) of each; nothing when no place is good enough.
fn breaks(text: &str, from: usize, to: usize, placed: &[(usize, &Word)]) -> Vec<(usize, i64)> {
    let part = &text[from..to];
    let chars = |s: &str| s.chars().count();
    let longest = if part.chars().any(is_cjk) { 80 } else { 240 };
    if chars(part) <= longest {
        return Vec::new();
    }
    let mut best: Option<(i64, usize, i64)> = None;
    for pair in placed.windows(2) {
        let ((a_at, a), (b_at, b)) = (pair[0], pair[1]);
        if a_at < from || b_at >= to {
            continue;
        }
        let end = a_at + a.text.trim().len();
        // Marks stay with the words before them.
        let at = text[end..b_at]
            .find(char::is_alphanumeric)
            .map_or(b_at, |i| end + i);
        if chars(&text[from..at]) < longest / 5 || chars(&text[at..to]) < longest / 5 {
            continue;
        }
        let Some(good) = boundary(text[from..at].trim_end(), &text[at..to]) else {
            continue;
        };
        // A character missing from the words may belong to either side.
        if at != b_at && good < 2000 {
            continue;
        }
        let score = (b.t0 - a.t1).max(0) + good;
        if score >= 240 && best.is_none_or(|x| score > x.0) {
            best = Some((score, at, (a.t1 + b.t0) / 2));
        }
    }
    let Some((_, at, ms)) = best else {
        return Vec::new();
    };
    let mut out = breaks(text, from, at, placed);
    out.push((at, ms));
    out.extend(breaks(text, at, to, placed));
    out
}

pub fn is_punctuated(parts: &[Sentence]) -> bool {
    parts
        .iter()
        .any(|s| s.text.contains(['。', '！', '？', '.', '!', '?']))
}

/// Whether `new` has about as many letters as `old`: a second reading may word things differently, but not drop them.
pub fn keeps_words(old: &[Sentence], new: &[Sentence]) -> bool {
    let letters = |parts: &[Sentence]| -> usize {
        let all = parts.iter().flat_map(|s| s.text.chars());
        all.filter(|c| c.is_alphanumeric()).count()
    };
    letters(new) * 100 >= letters(old) * 98
}

/// The sentences spoken after `lead` seconds, with times counted from there. None if no sentence starts near it.
pub fn after(parts: Vec<Sentence>, lead: f64) -> Option<Vec<Sentence>> {
    let first = (1..parts.len()).min_by(|&a, &b| {
        let off = |i: usize| (parts[i].start - lead).abs();
        off(a).total_cmp(&off(b))
    })?;
    if (parts[first].start - lead).abs() > 0.5 {
        return None;
    }
    let mut rest = parts[first..].to_vec();
    for s in &mut rest {
        s.start -= lead;
        s.end -= lead;
    }
    rest[0].start = 0.0;
    Some(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_when_a_second_reading_drops_words() {
        let said = |text: &str| {
            vec![Sentence {
                text: text.to_string(),
                start: 0.0,
                end: 1.0,
            }]
        };
        let old = said("担当は佐藤さんです期限は十二月二十一日です");
        assert!(keeps_words(
            &old,
            &said("担当は佐藤さんです。期限は12月二十一日です。")
        ));
        assert!(!keeps_words(&old, &said("担当は佐藤さんです。")));
    }

    fn w(text: &str, t0: i64, t1: i64) -> Word {
        Word {
            text: text.into(),
            t0,
            t1,
        }
    }

    #[test]
    fn splits_at_sentence_ends_only() {
        assert_eq!(
            lines("Nvidia may divert chips to China. Bloomberg's Maggie Eastland, thank you. Stay with Bloomberg, we're going to have full coverage."),
            "Nvidia may divert chips to China.\nBloomberg's Maggie Eastland, thank you.\nStay with Bloomberg, we're going to have full coverage."
        );
        for one in [
            "Mr. Lutnick spoke to the U.S. Senate at 9.30 today.",
            "The J. P. Morgan report cost 3.5 million dollars.",
            "Is it over? no one knows yet.",
            "彼は「終わりました。」と言いました。",
            "",
        ] {
            assert_eq!(lines(one), one);
        }
        assert_eq!(
            lines("Yes. It is down six dollars. Okay."),
            "Yes. It is down six dollars. Okay."
        );
        assert_eq!(
            lines("時間がかかっている。さらに、車両が襲撃される。"),
            "時間がかかっている。\nさらに、車両が襲撃される。"
        );
    }

    #[test]
    fn takes_off_the_sentence_before() {
        let s = |text: &str, start: f64, end: f64| Sentence {
            text: text.into(),
            start,
            end,
        };
        let parts = vec![
            s("遅れている。", 0.0, 2.6),
            s("さらに襲撃される。", 2.6, 6.0),
            s("政府は", 6.0, 8.0),
        ];
        let rest = after(parts.clone(), 2.5).unwrap();
        assert_eq!(rest.len(), 2);
        assert_eq!(
            (rest[0].text.as_str(), rest[0].start, rest[0].end),
            ("さらに襲撃される。", 0.0, 3.5)
        );
        assert_eq!(after(parts.clone(), 4.2), None);
        assert_eq!(after(parts[..1].to_vec(), 2.5), None);
        assert!(is_punctuated(&parts) && !is_punctuated(&parts[2..]));
    }

    #[test]
    fn divides_long_text_after_clauses_and_at_pauses() {
        // One word per 5 characters, 100 ms each; `|` stands for a pause of 400 ms.
        let said = |marked: &str| {
            let (mut words, mut t) = (Vec::new(), 250);
            for run in marked.split('|') {
                let chars: Vec<char> = run.chars().filter(|c| *c != '、').collect();
                for c in chars.chunks(5) {
                    words.push(w(&c.iter().collect::<String>(), t, t + 100));
                    t += 100;
                }
                t += 400;
            }
            let text = marked.replace('|', "");
            let parts = timed(&text, &words, 250, t as f64 / 1000.0);
            let joined: String = parts.iter().map(|s| s.text.as_str()).collect();
            assert_eq!(joined, text);
            assert!(parts.windows(2).all(|p| p[0].end == p[1].start));
            parts.into_iter().map(|s| s.text).collect::<Vec<_>>()
        };
        let clause = "代表質問が今後始まる予定になっておりますけれども"; // 24 characters
        let plain = "未来をどう作るかという話を党の中で議論している所"; // 24 characters
                                                                        // Short enough: left alone, whatever pauses there are.
        assert_eq!(said(&format!("{clause}|{plain}|{plain}")).len(), 1);
        // The end of a clause wins over an equally long pause elsewhere.
        assert_eq!(
            said(&format!("{plain}|{clause}|{plain}|{plain}")),
            [format!("{plain}{clause}"), format!("{plain}{plain}")]
        );
        // Without any place to divide it stays whole.
        assert_eq!(said(&plain.repeat(4)).len(), 1);
        // A mark stays at the end of its line, and a sentence in polite form is not cut before its particle.
        let marked = said(&format!("{plain}、|{}", "あ".repeat(60)));
        assert_eq!(marked[0], format!("{plain}、"));
        assert!(!ends_clause("始まります", "が、") && ends_clause("始まります", "次の"));
        // People stop inside words and phrases too; the line ends between phrases.
        assert_eq!(boundary("魅力のあるお店で引", "き込むという"), None);
        assert_eq!(boundary("コミュニティー", "で避難"), None);
        assert!(boundary("声をかけて", "全員") > boundary("たくさんの", "全員"));
        assert_eq!(boundary("the parts", "arrive"), Some(0));
    }

    #[test]
    fn sentence_times_come_from_the_words() {
        let words = [
            w("The", 250, 400),
            w("line", 400, 700),
            w("stopped.", 700, 1250),
            w("Parts", 1650, 2000),
            w("arrive", 2000, 2300),
            w("soon.", 2300, 2800),
        ];
        let s = timed("The line stopped. Parts arrive soon.", &words, 250, 3.0);
        assert_eq!(s.len(), 2);
        assert_eq!(
            (s[0].text.as_str(), s[0].start, s[0].end),
            ("The line stopped.", 0.0, 1.2)
        );
        assert_eq!(
            (s[1].text.as_str(), s[1].start, s[1].end),
            ("Parts arrive soon.", 1.2, 3.0)
        );
        // Japanese words come without the punctuation.
        let ja = [
            w("終わり", 250, 700),
            w("ました", 700, 1250),
            w("次の", 1450, 1700),
            w("話題", 1700, 2000),
            w("です", 2000, 2300),
        ];
        assert_eq!(
            timed("終わりました。次の話題です。", &ja, 250, 2.5)[1].start,
            1.1
        );
        assert_eq!(
            timed("The line stopped. Parts arrive soon.", &[], 250, 3.0).len(),
            1
        );
    }
}
