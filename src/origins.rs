//! 図や文献の番号から、それを参照している本文をたどる。
//!
//! PDFには、本文のリンクから参照先への向きしか書かれていない。そこで、全ページのリンクを読み、
//! 番号を囲む範囲を指しているものを集める。

use std::{collections::HashMap, ops::Range};

use crate::target::{Area, Destination, Found, Link, Target};

/// 番号の近くを指す飛び先のうち、範囲を調べる数。文献の多いページでも、すぐに終わるようにする。
const NEAREST: usize = 12;
/// 番号の長さの上限。
const LONGEST: usize = 12;

/// 参照している所の、ページと範囲。
pub type Origin = (usize, Area);

/// ページにある、図、表、式、文献の番号。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Label {
    pub area: Area,
    /// 式の番号か。「(2020)」のような、ただのかっこのこともある。
    pub equation: bool,
    /// ページの文字の中での、始まりと終わり。
    pub glyphs: (usize, usize),
}

impl Label {
    fn inside(&self, area: Area) -> bool {
        let own = self.area;
        area.contains(own.left.midpoint(own.right), own.top.midpoint(own.bottom))
    }
}

/// 全角の数字と「．」「－」を半角にそろえる。それ以外はそのまま。
fn ascii(c: char) -> char {
    match c {
        '０'..='９' | '．' | '－' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        _ => c,
    }
}

/// 行にある番号の範囲と、式の番号か。
pub fn labels(line: &[char]) -> impl Iterator<Item = (Range<usize>, bool)> {
    let head = caption(line).or_else(|| entry(line));
    let tail = equation(line).filter(|_| head.is_none());
    let head = head.map(|own| (own, false));
    head.into_iter().chain(tail.map(|own| (own, true)))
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
        .take_while(|c| {
            let c = ascii(**c);
            c.is_ascii_alphanumeric() || ".-".contains(c)
        })
        .count();
    let number = &line[at..at + length];
    let tail = number
        .iter()
        .rev()
        .take_while(|c| ".-".contains(ascii(**c)));
    let number = &number[..length - tail.count()];
    let roman = !number.is_empty() && number.iter().all(|c| "IVXLC".contains(*c));
    let numbered = roman || number.iter().any(|c| ascii(*c).is_ascii_digit());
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
    let plain = |c: &char| {
        let c = ascii(*c);
        c.is_ascii_alphanumeric() || ".-′'".contains(c)
    };
    let numbered = inner.1.iter().all(plain) && inner.1.iter().any(|c| ascii(*c).is_ascii_digit());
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

/// 番号と、それを参照している所。
struct Mark {
    label: Label,
    /// `label`を指していそうな飛び先。
    near: Vec<Destination>,
    origins: Option<Vec<Origin>>,
}

/// これまでに調べた番号を覚えておく。
#[derive(Default)]
pub struct Origins {
    marks: HashMap<usize, Vec<Mark>>,
    /// 飛び先の範囲。頼んだだけなら`None`で、推定できなければ`Some(None)`。
    areas: Vec<(Destination, Option<Option<Found>>)>,
}

impl Origins {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// `label`を参照している所。範囲を調べていない飛び先があれば`ask`に渡し、`None`を返す。
    ///
    /// `labels`は、そのページのすべての番号。`links`は、全ページのリンクを、ページの番号を付けて
    /// 順に並べたもの。
    pub fn of<'a>(
        &mut self,
        page: usize,
        label: Label,
        labels: &[Label],
        height: f32,
        links: impl Iterator<Item = (usize, &'a Link)> + Clone,
        mut ask: impl FnMut(Destination),
    ) -> Option<&[Origin]> {
        let marks = self.marks.entry(page).or_default();
        let index = marks.iter().position(|mark| mark.label == label);
        let index = index.unwrap_or_else(|| {
            let all = links.clone().map(|(_, link)| link);
            let near = candidates(all, page, label.area, height);
            for to in &near {
                if !self.areas.iter().any(|(own, _)| own == to) {
                    self.areas.push((*to, None));
                    ask(*to);
                }
            }
            marks.push(Mark {
                label,
                near,
                origins: None,
            });
            marks.len() - 1
        });
        let mark = &mut marks[index];
        if mark.origins.is_none() {
            let known = |to: &Destination| self.areas.iter().find(|(own, _)| own == to)?.1;
            let areas = mark.near.iter().map(|to| Some((*to, known(to)?)));
            let areas: Option<Vec<_>> = areas.collect();
            // 図や文献の中の「(3)」は、式の番号ではない。
            let other = |area: Area| {
                let mut others = labels.iter().filter(|own| !own.equation);
                label.equation && others.any(|own| own.inside(area))
            };
            // 図や表の中には、ほかの図や文献の番号もある。題名が分かれば、その中の番号だけを結ぶ。
            let own = |found: &Found| {
                let titled = found.title.is_none_or(|title| label.inside(title));
                label.inside(found.area) && titled && !other(found.area)
            };
            let around = areas?.into_iter().filter_map(|(to, found)| {
                let found = found.filter(own)?;
                Some((to, found.area))
            });
            mark.origins = Some(collect(links, &around.collect::<Vec<_>>()));
        }
        mark.origins.as_deref()
    }

    /// `page`の中で、参照されていると分かっている番号の範囲。
    pub fn known(&self, page: usize) -> impl Iterator<Item = Area> {
        let marks = self.marks.get(&page).into_iter().flatten();
        let own = marks.filter(|mark| mark.origins.as_ref().is_some_and(|own| !own.is_empty()));
        own.map(|mark| mark.label.area)
    }

    /// 飛び先の範囲が分かった。推定できなければ`found`は`None`。
    pub fn reached(&mut self, to: Destination, found: Option<Found>) {
        if let Some(own) = self.areas.iter_mut().find(|(own, _)| *own == to) {
            own.1 = Some(found);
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
        labels(&chars)
            .map(|(own, _)| chars[own].iter().collect())
            .collect()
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

    #[test]
    fn 全角の数字とかっこと改行しない空白の番号を見分ける() {
        for (line, range, equation, expected) in [
            ("図３ 実験の結果", 0..2, false, "図３"),
            ("図３の結果", 0..2, false, "図３"),
            ("図３．結果", 0..2, false, "図３"),
            ("表１．２：条件", 0..4, false, "表１．２"),
            ("図１－２ 構成", 0..4, false, "図１－２"),
            ("Figure\u{00A0}1: Results", 0..8, false, "Figure\u{00A0}1"),
            ("図\u{00A0}１ 見本", 0..3, false, "図\u{00A0}１"),
            ("a + b = c （１）", 10..13, true, "（１）"),
            ("（４．１）", 0..5, true, "（４．１）"),
            ("（１－２）", 0..5, true, "（１－２）"),
            ("a = b (１）", 6..9, true, "(１）"),
            ("a = b （１)", 6..9, true, "（１)"),
        ] {
            let chars: Vec<_> = line.chars().collect();
            let found: Vec<_> = labels(&chars).collect();
            assert_eq!(found, [(range.clone(), equation)], "{line}");
            assert_eq!(chars[range].iter().collect::<String>(), expected, "{line}");
        }
        for line in [
            "図に示す",
            "表す",
            "（２０２４年）",
            "（図２）",
            "表Ｓ２：条件",
            "［１２］ 著者",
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

    fn found(area: Area) -> Option<Found> {
        Some(Found { area, title: None })
    }

    fn label(area: Area) -> Label {
        Label {
            area,
            equation: false,
            glyphs: (0, 0),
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
        let label = label(area(100.0, 290.0, 130.0, 300.0));
        let mut origins = Origins::default();
        let mut asked = Vec::new();
        let mut ask = |to| asked.push(to);
        assert!(
            origins
                .of(3, label, &[label], 800.0, all(), &mut ask)
                .is_none()
        );
        // 2回目からは頼まない。
        assert!(
            origins
                .of(3, label, &[label], 800.0, all(), &mut ask)
                .is_none()
        );
        assert_eq!(asked, [title, top, other, outer]);

        let figure = area(100.0, 100.0, 300.0, 310.0);
        origins.reached(top, found(figure));
        origins.reached(title, found(area(100.0, 100.0, 300.0, 320.0)));
        origins.reached(other, found(area(100.0, 400.0, 300.0, 600.0)));
        assert!(
            origins
                .of(3, label, &[label], 800.0, all(), |_| {})
                .is_none()
        );
        origins.reached(outer, found(area(0.0, 0.0, 600.0, 800.0)));
        let own = origins
            .of(3, label, &[label], 800.0, all(), |_| {})
            .unwrap();
        let expected = [0, 2, 6, 7].map(|at| (links[at].0, links[at].1.area));
        assert_eq!(own, expected);
    }

    #[test]
    fn 図の中にある別の図の番号は題名と間違えない() {
        let to = Destination {
            page: 0,
            x: None,
            y: Some(700.0),
        };
        let links = [link(100.0, 600.0, to)];
        let all = || links.iter().map(|link| (0, link));
        let title = label(area(204.0, 410.0, 230.0, 420.0));
        let inner = label(area(344.0, 183.0, 370.0, 191.0));
        let mut origins = Origins::default();
        for (label, expected) in [(title, 1), (inner, 0)] {
            origins.of(0, label, &[title, inner], 800.0, all(), |_| {});
            let own = Found {
                area: area(126.0, 142.0, 469.0, 420.0),
                title: Some(area(204.0, 410.0, 392.0, 420.0)),
            };
            origins.reached(to, Some(own));
            let found = origins.of(0, label, &[title, inner], 800.0, all(), |_| {});
            assert_eq!(found.unwrap().len(), expected);
        }
    }

    #[test]
    fn 参照がなければ空にする() {
        let mut origins = Origins::default();
        let label = label(area(100.0, 290.0, 130.0, 300.0));
        let links = std::iter::empty::<(usize, &Link)>();
        assert_eq!(
            origins.of(0, label, &[], 800.0, links, |_| {}),
            Some(&[][..])
        );
    }

    #[test]
    fn 図や文献の中のかっこは式の番号にしない() {
        let to = Destination {
            page: 0,
            x: None,
            y: Some(700.0),
        };
        let links = [link(100.0, 600.0, to)];
        let all = || links.iter().map(|link| (0, link));
        let title = label(area(100.0, 290.0, 130.0, 300.0));
        let number = Label {
            area: area(270.0, 302.0, 290.0, 312.0),
            equation: true,
            glyphs: (0, 0),
        };
        for (labels, expected) in [(vec![number], 1), (vec![title, number], 0)] {
            let mut origins = Origins::default();
            origins.of(0, number, &labels, 800.0, all(), |_| {});
            origins.reached(to, found(area(100.0, 100.0, 300.0, 320.0)));
            let found = origins.of(0, number, &labels, 800.0, all(), |_| {});
            assert_eq!(found.unwrap().len(), expected);
            assert_eq!(origins.known(0).count(), expected);
        }
    }
}
