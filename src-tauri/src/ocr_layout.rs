// Puts the lines read from a picture back together: paragraphs, and tables that must be translated as a whole.
use crate::ocr_small::Line;
use serde::{Deserialize, Serialize};

/// A paragraph is a table of one cell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub cells: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tr: Option<Vec<Vec<String>>>,
}

impl Block {
    fn new(cells: Vec<Vec<String>>) -> Self {
        Self { cells, tr: None }
    }
    pub fn is_table(&self) -> bool {
        self.cells.len() > 1
    }
}

struct Item {
    line: Line,
    /// Starts with a bullet or a number, so it starts a paragraph.
    starts: bool,
}

pub fn blocks(lines: Vec<Line>) -> Vec<Block> {
    let mut items: Vec<Item> = lines.into_iter().filter_map(item).collect();
    items.sort_by(|a, b| {
        a.line
            .y
            .total_cmp(&b.line.y)
            .then(a.line.x.total_cmp(&b.line.x))
    });

    // (top, left, block), so that everything can be put in reading order at the end.
    let mut out: Vec<(f32, f32, f32, Block)> = Vec::new();
    let (tight, rest) = take_tables(items, true);
    out.extend(tight);
    let paragraphs: Vec<Item> = join_paragraphs(rest);
    let (tables, rest) = take_tables(paragraphs, false);
    out.extend(tables);
    out.extend(rest.into_iter().map(|i| {
        let l = i.line;
        (l.y, l.x, l.h, Block::new(vec![vec![l.text]]))
    }));
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Things side by side are read from the left even if one is a pixel higher.
    let mut i = 0;
    while i < out.len() {
        let (top, h) = (out[i].0, out[i].2);
        let n = out[i..]
            .iter()
            .take_while(|o| o.0 - top < 0.5 * h)
            .count()
            .max(1);
        out[i..i + n].sort_by(|a, b| a.1.total_cmp(&b.1));
        i += n;
    }
    out.into_iter().map(|o| o.3).collect()
}

fn item(mut line: Line) -> Option<Item> {
    let t = line.text.trim();
    let bare = t.trim_start_matches([
        '•', '·', '・', '●', '○', '▪', '■', '-', '–', '—', '*', '→', '>', ' ',
    ]);
    let digits = bare.chars().take_while(|c| c.is_ascii_digit()).count();
    let numbered = digits > 0 && digits < 3 && {
        let mut after = bare[digits..].chars();
        matches!(after.next(), Some('.' | ')')) && after.next().is_some_and(char::is_whitespace)
    };
    let starts = numbered || bare.len() != t.len();
    if !bare.chars().any(char::is_alphanumeric) {
        return None;
    }
    // "-5 %" is a number, not a bullet.
    let keep = t.starts_with(['-', '–']) && bare.starts_with(|c: char| c.is_ascii_digit());
    let text = if keep { t } else { bare }.to_string();
    line.text = text;
    Some(Item { line, starts })
}

fn center(l: &Line) -> f32 {
    l.x + l.w / 2.0
}

struct Group {
    last: Line,
    first_x: f32,
    top: f32,
    left: f32,
    right: f32,
    height: f32,
    bottom: f32,
    text: String,
    starts: bool,
}

fn join_paragraphs(items: Vec<Item>) -> Vec<Item> {
    let mut groups: Vec<Group> = Vec::new();
    for Item { line: l, starts } in items {
        let mut best: Option<(f32, usize)> = None;
        for (i, g) in groups.iter().enumerate() {
            let p = &g.last;
            let h = p.h.min(l.h);
            let gap = l.y - (p.y + p.h);
            let aligned = (p.x - l.x).abs() < 1.2 * h
                || (center(p) - center(&l)).abs() < 0.8 * h
                || (g.starts && (g.first_x - l.x).abs() < 2.5 * h);
            let fits =
                !starts && p.h.max(l.h) / h < 1.45 && aligned && gap > -0.5 * h && gap < 0.75 * h;
            if fits && best.is_none_or(|b| gap < b.0) {
                best = Some((gap, i));
            }
        }
        if let Some((_, i)) = best {
            let g = &mut groups[i];
            join_text(&mut g.text, &l.text);
            g.left = g.left.min(l.x);
            g.right = g.right.max(l.x + l.w);
            g.bottom = l.y + l.h;
            g.last = l;
        } else {
            groups.push(Group {
                first_x: l.x,
                top: l.y,
                left: l.x,
                right: l.x + l.w,
                height: l.h,
                bottom: l.y + l.h,
                text: l.text.clone(),
                starts,
                last: l,
            });
        }
    }
    groups
        .into_iter()
        .map(|g| Item {
            starts: g.starts || g.bottom - g.top > 1.8 * g.height, // more than one line: not a table cell
            line: Line {
                text: g.text,
                x: g.left,
                y: g.top,
                w: g.right - g.left,
                h: g.height,
            },
        })
        .collect()
}

/// Joins two lines of a paragraph; Japanese and Chinese are written without spaces.
fn join_text(a: &mut String, b: &str) {
    let wide = |c: Option<char>| {
        c.is_some_and(|c| {
            ('\u{3000}'..='\u{9fff}').contains(&c) || ('\u{ff00}'..='\u{ffef}').contains(&c)
        })
    };
    if a.ends_with('-')
        && a.chars().rev().nth(1).is_some_and(char::is_alphabetic)
        && b.starts_with(char::is_lowercase)
    {
        // "main-" + "tenance" and "high-" + "speed" look the same: keep the hyphen, which reads well enough.
    } else if !(wide(a.chars().last()) && wide(b.chars().next())) {
        a.push(' ');
    }
    a.push_str(b);
}

type Placed = (f32, f32, f32, Block);

/// Takes out runs of rows whose cells stand in the same columns. `tight`: rows as close as the lines of a
/// paragraph, where only short cells can be told from text in columns.
fn take_tables(items: Vec<Item>, tight: bool) -> (Vec<Placed>, Vec<Item>) {
    let mut rows: Vec<Vec<Item>> = Vec::new();
    for i in items {
        let mid = i.line.y + i.line.h / 2.0;
        match rows.iter_mut().rev().take(3).find(|r| {
            let l = &r[0].line;
            (l.y + l.h / 2.0 - mid).abs() < 0.5 * l.h.min(i.line.h)
        }) {
            Some(r) => r.push(i),
            None => rows.push(vec![i]),
        }
    }
    for r in &mut rows {
        r.sort_by(|a, b| a.line.x.total_cmp(&b.line.x));
    }
    rows.sort_by(|a, b| a[0].line.y.total_cmp(&b[0].line.y));

    let same_column = |a: &Line, b: &Line| {
        let h = a.h.min(b.h);
        (a.x - b.x).abs() < 0.8 * h
            || (a.x + a.w - b.x - b.w).abs() < 0.8 * h
            || (!tight && (center(a) - center(b)).abs() < 0.8 * h)
    };
    let row_ok = |r: &[Item]| r.len() >= 3 && r.iter().all(|i| !i.starts);
    let follows = |a: &[Item], b: &[Item]| {
        let near = b[0].line.y - a[0].line.y < 6.0 * a[0].line.h;
        near && b
            .iter()
            .filter(|c| a.iter().any(|d| same_column(&c.line, &d.line)))
            .count()
            * 3
            >= b.len() * 2
    };

    let (mut tables, mut rest) = (Vec::new(), Vec::new());
    let mut run: Vec<Vec<Item>> = Vec::new();
    let mut finish = |run: &mut Vec<Vec<Item>>, rest: &mut Vec<Item>| {
        let cells = run.iter().map(Vec::len).sum::<usize>().max(1);
        let words = run
            .iter()
            .flatten()
            .map(|i| i.line.text.split_whitespace().count())
            .sum::<usize>();
        let long = run
            .iter()
            .flatten()
            .filter(|i| i.line.text.chars().count() > 24)
            .count();
        let ok = if tight {
            run.len() >= 3 && words <= 3 * cells && long * 5 < cells
        } else {
            run.len() >= 2
        };
        if ok {
            tables.push(table(std::mem::take(run)));
        } else {
            rest.extend(run.drain(..).flatten());
        }
    };
    for r in rows {
        // A row may have an empty cell, but not the first row of a table.
        let joins = run
            .last()
            .is_some_and(|p| r.len() >= 2 && r.iter().all(|i| !i.starts) && follows(p, &r));
        if !joins {
            finish(&mut run, &mut rest);
        }
        if joins || row_ok(&r) {
            run.push(r);
        } else {
            rest.extend(r);
        }
    }
    finish(&mut run, &mut rest);
    rest.sort_by(|a, b| {
        a.line
            .y
            .total_cmp(&b.line.y)
            .then(a.line.x.total_cmp(&b.line.x))
    });
    (tables, rest)
}

fn table(rows: Vec<Vec<Item>>) -> Placed {
    // The fullest row tells the columns; the others may have empty cells.
    let columns: Vec<Line> = rows
        .iter()
        .max_by_key(|r| r.len())
        .unwrap()
        .iter()
        .map(|i| i.line.clone())
        .collect();
    let first = &rows[0][0].line;
    let (top, left, height) = (first.y, first.x, first.h);
    let cells = rows
        .into_iter()
        .map(|r| {
            let mut out = vec![String::new(); columns.len()];
            for i in r {
                let off = |c: &Line| {
                    (c.x - i.line.x)
                        .abs()
                        .min((center(c) - center(&i.line)).abs())
                };
                let at = (0..columns.len())
                    .min_by(|&a, &b| off(&columns[a]).total_cmp(&off(&columns[b])))
                    .unwrap();
                if !out[at].is_empty() {
                    out[at].push(' ');
                }
                out[at].push_str(&i.line.text);
            }
            out
        })
        .collect();
    (top, left, height, Block::new(cells))
}

/// A table as text for the translator.
pub fn table_text(rows: &[Vec<String>]) -> String {
    let line = |r: &Vec<String>| {
        r.iter()
            .map(|c| c.replace('|', "/"))
            .collect::<Vec<_>>()
            .join(" | ")
    };
    rows.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// The translated table, unless the translator changed its shape.
pub fn table_cells(text: &str, like: &[Vec<String>]) -> Option<Vec<Vec<String>>> {
    let rows: Vec<Vec<String>> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.split(['|', '｜']).map(|c| c.trim().to_string()).collect())
        .collect();
    let same = rows.len() == like.len()
        && rows.iter().zip(like).all(|(a, b)| {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.is_empty() == y.is_empty())
        });
    same.then_some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(text: &str, x: f32, y: f32, w: f32, h: f32) -> Line {
        Line {
            text: text.into(),
            x,
            y,
            w,
            h,
        }
    }
    fn texts(b: &[Block]) -> Vec<String> {
        b.iter()
            .map(|b| {
                if b.is_table() {
                    table_text(&b.cells)
                } else {
                    b.cells[0][0].clone()
                }
            })
            .collect()
    }

    #[test]
    fn joins_the_lines_of_paragraphs_and_keeps_columns_apart() {
        let b = blocks(vec![
            l("Why digital work instructions?", 60., 45., 600., 42.),
            l(
                "Operators searched for the latest drawing in",
                60.,
                190.,
                500.,
                24.,
            ),
            l(
                "A tablet at each station always shows the",
                680.,
                189.,
                500.,
                24.,
            ),
            l("three different systems.", 60., 224., 300., 24.),
            l("current revision.", 680., 223., 200., 24.),
            l("• First point goes on", 60., 350., 300., 24.),
            l("in a second line", 84., 384., 200., 24.),
            l("• Second point", 60., 418., 200., 24.),
            l("→", 600., 418., 20., 24.),
            l("-5 % scrap", 60., 520., 200., 24.),
        ]);
        assert_eq!(
            texts(&b),
            [
                "Why digital work instructions?",
                "Operators searched for the latest drawing in three different systems.",
                "A tablet at each station always shows the current revision.",
                "First point goes on in a second line",
                "Second point",
                "-5 % scrap",
            ]
        );
        assert_eq!(
            texts(&blocks(vec![
                l("納期が6週間から", 0., 0., 200., 20.),
                l("延びました。", 0., 28., 100., 20.)
            ])),
            ["納期が6週間から延びました。"]
        );
        assert!(blocks(vec![]).is_empty());
    }

    #[test]
    fn finds_tables_with_wide_and_narrow_rows() {
        for step in [95., 30.] {
            let mut lines = vec![l("Pilot schedule", 70., 40., 300., 40.)];
            let rows = [
                ["Milestone", "Owner", "Due"],
                ["Sensor installation", "Maintenance", "Nov 8"],
                ["Go/no-go review", "", "Dec 13"],
                ["Training", "Production", "Dec 6"],
            ];
            for (i, r) in rows.iter().enumerate() {
                for (j, c) in r.iter().enumerate().filter(|c| !c.1.is_empty()) {
                    lines.push(l(
                        c,
                        [70., 560., 850.][j],
                        150. + i as f32 * step + j as f32,
                        12. * c.len() as f32,
                        22.,
                    ));
                }
            }
            let b = blocks(lines);
            assert_eq!(b.len(), 2, "{step}: {b:?}");
            assert_eq!(b[1].cells, rows.map(|r| r.map(String::from).to_vec()));
        }
    }

    #[test]
    fn boxes_of_a_diagram_are_not_a_table() {
        let boxes = [
            ["Vibration sensors", "sample the spindle", "10,000 times"],
            ["An edge computer", "extracts features", "and discards data"],
            [
                "The model estimates",
                "the remaining life",
                "of the bearing",
            ],
        ];
        let mut lines = vec![];
        for (j, b) in boxes.iter().enumerate() {
            for (i, t) in b.iter().enumerate() {
                let w = 10. * t.len() as f32 + 7. * ((i * 5 + j * 3) % 4) as f32;
                lines.push(l(
                    t,
                    185. + 310. * j as f32 - w / 2.,
                    250. + 27. * i as f32,
                    w,
                    20.,
                ));
            }
        }
        assert_eq!(texts(&blocks(lines)), boxes.map(|b| b.join(" ")));
    }

    #[test]
    fn accepts_a_translated_table_only_in_the_same_shape() {
        let t = vec![
            vec!["Due".to_string(), "A|B".into()],
            vec!["Nov 8".into(), "".into()],
        ];
        assert_eq!(table_text(&t), "Due | A/B\nNov 8 | ");
        assert_eq!(
            table_cells("期限 | A/B\n11月8日 |", &t).unwrap()[1],
            ["11月8日", ""]
        );
        assert!(table_cells("期限 | A/B", &t).is_none());
        assert!(table_cells("期限\n11月8日", &t).is_none());
    }
}
