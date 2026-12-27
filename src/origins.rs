//! 図や文献の番号から、それを参照している本文をたどる。
//!
//! PDFには、本文のリンクから参照先への向きしか書かれていない。そこで、全ページのリンクを読み、
//! 番号を囲む範囲を指しているものを集める。

use std::ops::Range;

use crate::target::{Area, Destination, Link, Target};

/// 番号の近くを指す飛び先のうち、範囲を調べる数。文献の多いページでも、すぐに終わるようにする。
const NEAREST: usize = 12;
/// 番号の長さの上限。
const LONGEST: usize = 12;

/// 参照している所の、ページと範囲。
pub type Origin = (usize, Area);

/// 行の`at`文字目を含む、図、表、式、文献の番号。
pub fn label(line: &[char], at: usize) -> Option<Range<usize>> {
    let found = caption(line).or_else(|| entry(line));
    let found = found.filter(|own| own.contains(&at));
    found.or_else(|| equation(line).filter(|own| own.contains(&at)))
}

/// 「図2」「Fig. 3」「TABLE IV」のような、題名の書き出し。
fn caption(line: &[char]) -> Option<Range<usize>> {
    const WORDS: [&str; 10] = [
        "figure",
        "fig",
        "図",
        "table",
        "tab",
        "表",
        "algorithm",
        "アルゴリズム",
        "listing",
        "リスト",
    ];
    let start = line.iter().position(|c| !c.is_whitespace())?;
    let after = |word: &&str| {
        let length = word.chars().count();
        let own = line.get(start..start + length)?;
        let same = own.iter().flat_map(|c| c.to_lowercase()).eq(word.chars());
        same.then_some(start + length)
    };
    let mut at = WORDS.iter().find_map(after)?;
    while line.get(at).is_some_and(|c| c.is_whitespace() || *c == '.') {
        at += 1;
    }
    let length = line[at..]
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || ".-".contains(**c))
        .count();
    let number = &line[at..at + length];
    let tail = number.iter().rev().take_while(|c| ".-".contains(**c));
    let number = &number[..length - tail.count()];
    let roman = !number.is_empty() && number.iter().all(|c| "IVXLC".contains(*c));
    let numbered = roman || number.iter().any(char::is_ascii_digit);
    (numbered && number.len() <= LONGEST).then_some(start..at + number.len())
}

/// 文献一覧の「[12]」。
fn entry(line: &[char]) -> Option<Range<usize>> {
    let start = line.iter().position(|c| !c.is_whitespace())?;
    let length = line[start..].iter().take(LONGEST).position(|c| *c == ']')?;
    (line[start] == '[' && length > 1).then_some(start..start + length + 1)
}

/// 行の終わりにある、式の番号「(3)」。
fn equation(line: &[char]) -> Option<Range<usize>> {
    let end = line.iter().rposition(|c| !c.is_whitespace())? + 1;
    let start = line[..end].iter().rposition(|c| "(（".contains(*c))?;
    let inner = line[start + 1..end].split_last()?;
    let plain = |c: &char| c.is_ascii_alphanumeric() || ".-′'".contains(*c);
    let numbered = inner.1.iter().all(plain) && inner.1.iter().any(char::is_ascii_digit);
    let closed = ")）".contains(*inner.0) && end - start <= LONGEST;
    (closed && numbered).then_some(start..end)
}

/// `page`の`label`を指していそうな飛び先を、近い順に返す。`height`はページの高さ。
fn candidates<'a>(
    links: impl Iterator<Item = &'a Link>,
    page: usize,
    label: Area,
    height: f32,
) -> Vec<Destination> {
    let mut found: Vec<Destination> = Vec::new();
    for link in links {
        if let Target::Place(to) = link.target
            && to.page == page
            && to.y.is_some()
            && !found.contains(&to)
        {
            found.push(to);
        }
    }
    let far = |to: &Destination| (height - to.y.unwrap_or(0.0) - label.top).abs();
    found.sort_by(|a, b| far(a).total_cmp(&far(b)));
    found.truncate(NEAREST);
    found
}

/// 触れた番号と、それを参照している所。
struct Mark {
    page: usize,
    label: Area,
    /// 範囲を調べている飛び先。
    waiting: Vec<Destination>,
    /// `label`を囲んでいた飛び先と、その範囲。
    around: Vec<(Destination, Area)>,
    origins: Option<Vec<Origin>>,
}

/// これまでに触れた番号を覚えておく。
#[derive(Default)]
pub struct Origins(Vec<Mark>);

impl Origins {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// `label`を参照している所。初めてなら、範囲を調べてほしい飛び先を`ask`に渡し、`None`を返す。
    ///
    /// `links`は、全ページのリンクを、ページの番号を付けて順に並べたもの。
    pub fn of<'a>(
        &mut self,
        page: usize,
        label: Area,
        height: f32,
        links: impl Iterator<Item = (usize, &'a Link)> + Clone,
        ask: impl FnMut(Destination),
    ) -> Option<&[Origin]> {
        let known = |mark: &Mark| mark.page == page && mark.label == label;
        let index = self.0.iter().position(known).unwrap_or_else(|| {
            let all = links.clone().map(|(_, link)| link);
            let waiting = candidates(all, page, label, height);
            waiting.iter().copied().for_each(ask);
            self.0.push(Mark {
                page,
                label,
                waiting,
                around: Vec::new(),
                origins: None,
            });
            self.0.len() - 1
        });
        let mark = &mut self.0[index];
        if !mark.waiting.is_empty() {
            return None;
        }
        let around = &mark.around;
        let origins = mark.origins.get_or_insert_with(|| collect(links, around));
        Some(origins)
    }

    /// 飛び先の範囲が分かった。推定できなければ`area`は`None`。
    pub fn reached(&mut self, to: Destination, area: Option<Area>) {
        for mark in &mut self.0 {
            let Some(at) = mark.waiting.iter().position(|own| *own == to) else {
                continue;
            };
            mark.waiting.swap_remove(at);
            let (x, y) = (
                mark.label.left.midpoint(mark.label.right),
                mark.label.top.midpoint(mark.label.bottom),
            );
            if let Some(area) = area.filter(|area| area.contains(x, y)) {
                mark.around.push((to, area));
            }
        }
    }
}

/// `around`のうち一番狭い範囲を指しているリンクを、順に集める。
fn collect<'a>(
    links: impl Iterator<Item = (usize, &'a Link)>,
    around: &[(Destination, Area)],
) -> Vec<Origin> {
    let size = |area: &Area| area.width() * area.height();
    let sizes = around.iter().map(|(_, area)| size(area));
    let least = sizes.min_by(f32::total_cmp).unwrap_or(0.0);
    // 図の上端と題名のように、同じものを指す飛び先が2つあることもある。
    let own = |to: &Destination| {
        let same = |(own, area): &(Destination, Area)| own == to && size(area) <= least * 1.5;
        around.iter().any(same)
    };
    let mut found: Vec<(Origin, Destination)> = Vec::new();
    for (page, link) in links {
        let Target::Place(to) = link.target else {
            continue;
        };
        if !own(&to) {
            continue;
        }
        // 行をまたぐリンクは2つに分かれているので、1か所と数える。
        let split = found.last().is_some_and(|((last_page, last), last_to)| {
            let below = link.area.top - last.bottom;
            let near = (-last.height()..last.height()).contains(&below);
            *last_page == page
                && *last_to == to
                && near
                && link.area.top > last.top + last.height() * 0.5
                && link.area.right < last.left
        });
        if !split {
            found.push(((page, link.area), to));
        }
    }
    found.into_iter().map(|(origin, _)| origin).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Vec<String> {
        let chars: Vec<_> = line.chars().collect();
        let mut found: Vec<String> = Vec::new();
        for at in 0..chars.len() {
            let own = label(&chars, at).map(|own| chars[own].iter().collect());
            found.extend(own.filter(|own| found.last() != Some(own)));
        }
        found
    }

    #[test]
    fn 図と表と文献と式の番号だけを見分ける() {
        for (line, expected) in [
            ("図2 実験の結果", "図2"),
            ("図 11. 双腕ロボット", "図 11"),
            ("Fig. 3. Results", "Fig. 3"),
            ("Figure A.1: Setup", "Figure A.1"),
            ("TABLE IV", "TABLE IV"),
            ("表S2：条件", "表S2"),
            ("アルゴリズム1 学習", "アルゴリズム1"),
            ("[12] A. Author, Title.", "[12]"),
            ("a + b = c (3)", "(3)"),
            ("（4.1）", "（4.1）"),
        ] {
            assert_eq!(read(line), [expected], "{line}");
        }
        for line in [
            "図に示すように",
            "Figures are shown",
            "表す",
            "table of contents",
            "(see above)",
            "[",
            "",
            "本文の中の図2を見る",
        ] {
            assert!(read(line).is_empty(), "{line}");
        }
    }

    fn area(left: f32, top: f32, right: f32, bottom: f32) -> Area {
        Area {
            left,
            top,
            right,
            bottom,
        }
    }

    fn link(left: f32, top: f32, to: Destination) -> Link {
        Link {
            area: area(left, top, left + 20.0, top + 10.0),
            target: Target::Place(to),
            color: None,
        }
    }

    #[test]
    fn 番号を囲む飛び先へのリンクを順に集める() {
        let to = |page, y| Destination {
            page,
            x: None,
            y: Some(y),
        };
        // 図の上端と題名の、2通りの飛び先。ほかの図と、図を含む大きな枠への飛び先もある。
        let (top, title, other, outer) = (to(3, 700.0), to(3, 500.0), to(3, 300.0), to(3, 790.0));
        let links = [
            (0, link(100.0, 100.0, top)),
            (0, link(300.0, 200.0, other)),
            // 行をまたぐので、2つに分かれている。
            (1, link(300.0, 100.0, title)),
            (1, link(50.0, 112.0, title)),
            (2, link(100.0, 100.0, outer)),
            (2, link(100.0, 300.0, to(4, 700.0))),
            (5, link(100.0, 300.0, top)),
            (5, link(200.0, 300.0, top)),
        ];
        let all = || links.iter().map(|(page, link)| (*page, link));
        let label = area(100.0, 290.0, 130.0, 300.0);
        let mut origins = Origins::default();
        let mut asked = Vec::new();
        let mut ask = |to| asked.push(to);
        assert!(origins.of(3, label, 800.0, all(), &mut ask).is_none());
        // 2回目からは頼まない。
        assert!(origins.of(3, label, 800.0, all(), &mut ask).is_none());
        assert_eq!(asked, [title, top, other, outer]);

        let figure = area(100.0, 100.0, 300.0, 310.0);
        origins.reached(top, Some(figure));
        origins.reached(title, Some(area(100.0, 100.0, 300.0, 320.0)));
        origins.reached(other, Some(area(100.0, 400.0, 300.0, 600.0)));
        assert!(origins.of(3, label, 800.0, all(), |_| {}).is_none());
        origins.reached(outer, Some(area(0.0, 0.0, 600.0, 800.0)));
        let found = origins.of(3, label, 800.0, all(), |_| {}).unwrap();
        let expected = [0, 2, 6, 7].map(|at| (links[at].0, links[at].1.area));
        assert_eq!(found, expected);
    }

    #[test]
    fn 参照がなければ空にする() {
        let mut origins = Origins::default();
        let label = area(100.0, 290.0, 130.0, 300.0);
        let links = std::iter::empty::<(usize, &Link)>();
        assert_eq!(origins.of(0, label, 800.0, links, |_| {}), Some(&[][..]));
    }
}
