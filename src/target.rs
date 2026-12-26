//! 参照先の範囲の推定。PDFのリンクは点しか指さないので、近くの文字と図から、光らせる範囲を決める。
//!
//! 座標はすべてポイントで、ページの左上を原点とし、下へ向かって増える。

use std::cell::LazyCell;

/// ページの中の四角い範囲。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Area {
    pub fn width(self) -> f32 {
        self.right - self.left
    }

    pub fn height(self) -> f32 {
        self.bottom - self.top
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        (self.left..=self.right).contains(&x) && (self.top..=self.bottom).contains(&y)
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    /// 横に重なっている長さ。離れていれば負。
    pub fn beside(self, other: Self) -> f32 {
        self.right.min(other.right) - self.left.max(other.left)
    }

    /// 縦に重なっている長さ。離れていれば負。
    pub fn overlap(self, other: Self) -> f32 {
        self.bottom.min(other.bottom) - self.top.max(other.top)
    }
}

/// リンクの行き先。
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Place(Destination),
    Url(String),
}

/// PDFに書かれている飛び先。`x`と`y`は書かれていないこともある。
///
/// 位置は、左下を原点としたPDFの座標のまま持つ。直すにはページを開く必要があり、リンクが
/// 何百もあるページで時間がかかるので、飛ぶときに直す。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Destination {
    pub page: usize,
    pub x: Option<f32>,
    pub y: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub area: Area,
    pub target: Target,
}

/// 飛んで光らせる場所。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spotlight {
    pub page: usize,
    pub area: Area,
    /// 範囲を推定できず、横帯で代わりにしたか。
    pub band: bool,
}

/// 飛び先から文字までが、これより離れていたら推定しない。
const REACH: f32 = 60.0;
/// 図の部品どうしと、図とキャプションの間が、これより空いていたら別のものとみなす。
const FIGURE_GAP: f32 = 24.0;
/// 同じ高さに並んだ図は、横にこれだけ空いていても1つの図とみなす。
const SIDE_GAP: f32 = 48.0;
/// 軸の名前など、図の外側に書かれた文字までの最大の間。段の間より狭くする。
const LABEL_GAP: f32 = 8.0;
/// 図とみなす最小の高さ。罫線や下線と区別する。
const FIGURE_HEIGHT: f32 = 20.0;
/// 文献やキャプションの最大の行数と、行の間隔の上限（行の高さに対する割合）。
const ENTRY_LINES: usize = 12;
const LINE_PITCH: f32 = 1.75;

/// ページの上の`x`と`y`が指すものの範囲。推定できなければ`None`。
///
/// `texts`は文字のかたまり、`shapes`は文字以外（画像と線）の範囲。`read`は範囲の中の文字を読む。
pub fn estimate(
    x: Option<f32>,
    y: f32,
    texts: &[Area],
    shapes: &[Area],
    read: impl Fn(Area) -> String,
) -> Option<Area> {
    let near = |area: &&Area| area.bottom > y - REACH && area.top < y + 400.0;
    let lines = lines(texts.iter().filter(near).copied().collect(), &read);
    // 右にずれているのは、隣の段であることが多い。
    let in_column = |area: Area| x.is_none_or(|x| area.left - 30.0 <= x && x <= area.right + 2.0);

    // 飛び先の高さを含むか、すぐ下にある行。
    let below = |line: Area| (line.top - y).max(0.0);
    // 左右にずれている行は、離れているものとして扱う。
    let aside = |line: Area| x.map_or(0.0, |x| (line.left - x).max(x - line.right).max(0.0));
    let distance = |line: Area| below(line) + aside(line) * 3.0;
    let line = lines
        .iter()
        .copied()
        .filter(|line| in_column(*line) && (line.top + line.bottom) / 2.0 >= y - 1.0)
        .filter(|line| below(*line) <= REACH)
        .min_by(|a, b| distance(*a).total_cmp(&distance(*b)));

    // 文字を読むのは時間がかかるので、近くに図があるときだけ全部の行を調べる。
    let captions = LazyCell::new(|| {
        let captions = lines.iter().filter(|line| is_caption(&read(**line)));
        captions.copied().collect::<Vec<_>>()
    });

    // 図の上端を指しているなら、図とその下のキャプション。
    let limit = line.map_or(y + REACH, |line| line.top);
    let starts_here = |shape: &&Area| {
        in_column(**shape) && shape.top >= y - 6.0 && shape.top <= limit.min(y + FIGURE_GAP)
    };
    if let Some(start) = shapes.iter().copied().find(|shape| starts_here(&shape)) {
        let figure = grow(start, None, shapes, &captions);
        if figure.height() >= FIGURE_HEIGHT {
            let figure = with_labels(figure, texts, &captions, &read);
            let caption = captions.iter().copied().find(|line| {
                let gap = line.top - figure.bottom;
                (-2.0..FIGURE_GAP).contains(&gap) && line.beside(figure) > 0.0
            });
            let caption = caption.map(|caption| whole_caption(caption, &lines));
            return Some(caption.map_or(figure, |caption| figure.union(caption)));
        }
    }

    let line = line?;
    if is_caption(&read(line)) {
        // キャプションの上に図があれば含める。
        let above = |shape: &&Area| {
            let gap = line.top - shape.bottom;
            (-2.0..FIGURE_GAP).contains(&gap) && line.beside(**shape) > 0.0
        };
        let figure = shapes.iter().copied().find(|shape| above(&shape));
        let figure =
            figure.map(|start| grow(start, Some(line), &above_only(shapes, line.top), &captions));
        let figure = figure.filter(|figure| figure.height() >= FIGURE_HEIGHT);
        let figure = figure.map(|figure| with_labels(figure, texts, &captions, &read));
        let caption = whole_caption(line, &lines);
        return Some(figure.map_or(caption, |figure| figure.union(caption)));
    }
    let line = equation(line, &read(line), &lines);
    Some(entry(line, &lines))
}

/// `area`を、すぐ下に続く同じ段の文章の、左右の端まで広げる。`down`は、上端から調べる高さ。
pub fn column(area: Area, down: f32, texts: &[Area]) -> Area {
    let bottom = area.bottom.max(area.top + down);
    let near = |text: &&Area| text.bottom > area.top && text.top < bottom;
    let lines = lines(texts.iter().filter(near).copied().collect(), |_| {
        String::new()
    });
    let own = lines.into_iter().filter(|line| line.beside(area) > 0.0);
    own.fold(area, |whole, line| Area {
        left: whole.left.min(line.left),
        right: whole.right.max(line.right),
        ..whole
    })
}

fn above_only(shapes: &[Area], bottom: f32) -> Vec<Area> {
    let above = |shape: &&Area| shape.bottom <= bottom + 2.0;
    shapes.iter().filter(above).copied().collect()
}

/// 図のキャプションの書き出しか。
fn is_caption(text: &str) -> bool {
    let text = text.trim_start().to_lowercase();
    ["fig", "図"].iter().any(|start| text.starts_with(start))
}

/// 近くにある部品を足していき、図全体の範囲にする。
///
/// `own`はこの図のキャプション。ほかの`captions`が下にある部品は、隣の段などの別の図とみなす。
fn grow(start: Area, own: Option<Area>, shapes: &[Area], captions: &[Area]) -> Area {
    let below = |shape: Area, caption: Area| {
        caption.beside(shape) > 0.0 && (-2.0..REACH).contains(&(caption.top - shape.bottom))
    };
    let mut figure = start;
    loop {
        let mut next = figure;
        for shape in shapes.iter().copied() {
            let beside = next.beside(shape);
            let overlap = next.overlap(shape);
            let near = if beside > 0.0 {
                overlap > -FIGURE_GAP
            } else {
                let other = |caption: &Area| {
                    let mine = own == Some(*caption) || below(next, *caption);
                    below(shape, *caption) && !mine
                };
                let level = overlap > shape.height().min(next.height()) * 0.5;
                let gap = if level { SIDE_GAP } else { FIGURE_GAP };
                beside > -gap && overlap > -FIGURE_GAP && !captions.iter().any(other)
            };
            if near {
                next = next.union(shape);
            }
        }
        if next == figure {
            return figure;
        }
        figure = next;
    }
}

/// 図のすぐ外にある、軸の名前や目盛りなどの短い文字を含める。
fn with_labels(
    figure: Area,
    texts: &[Area],
    captions: &[Area],
    read: impl Fn(Area) -> String,
) -> Area {
    // 図の中の文字は、数が多いことがあり、範囲も変えないので除く。
    let outside = |text: &&Area| {
        let inside = figure.union(**text) == figure;
        !inside && text.overlap(figure) > -REACH
    };
    let lines = lines(texts.iter().filter(outside).copied().collect(), read);
    let mut whole = figure;
    loop {
        let label = |line: &Area| {
            let (beside, overlap) = (line.beside(whole), line.overlap(whole));
            let level = overlap > line.height() * 0.5 && beside > -LABEL_GAP;
            let stacked = beside > 0.0 && overlap > -LABEL_GAP;
            line.width() < figure.width() * 0.5 && (level || stacked) && !captions.contains(line)
        };
        let labels = lines.iter().copied().filter(label);
        let next = labels.fold(whole, Area::union);
        if next == whole {
            return whole;
        }
        whole = next;
    }
}

/// 同じ行の文字をまとめる。2段組の、隣の段とはまとめない。
fn lines(parts: Vec<Area>, read: impl Fn(Area) -> String) -> Vec<Area> {
    // 段の間は10ポイントほどしかないので、普通は語の間より広くは空けない。
    let words = |left: Area, right: Area| {
        let large = left.height().max(right.height());
        -left.beside(right) < (large * 0.6).min(8.0)
    };
    // 見出しや文献の番号と本文の間は、段の間より広いことがある。行の端の式番号とは区別する。
    let heading = |left: Area, right: Area| {
        let large = left.height().max(right.height());
        -left.beside(right) < large * 1.3
            && is_short(left)
            && read(left)
                .trim_start()
                .starts_with(|c: char| c.is_alphanumeric() || c == '[')
    };
    let joined = bands(parts).into_iter().flat_map(|band| {
        let mut parts = join(band, words);
        // 番号は本文の左にあるので、左から順につなぐ。
        parts.sort_by(|a, b| a.left.total_cmp(&b.left));
        join(parts, heading)
    });
    let mut lines: Vec<_> = joined.collect();
    lines.sort_by(|a, b| a.top.total_cmp(&b.top));
    lines
}

/// 縦に重ならないものどうしを比べなくて済むように、上から順に分ける。
fn bands(mut parts: Vec<Area>) -> Vec<Vec<Area>> {
    parts.sort_by(|a, b| a.top.total_cmp(&b.top));
    let mut bands = Vec::new();
    let mut band: Vec<Area> = Vec::new();
    let mut bottom = f32::MIN;
    for part in parts {
        if part.top >= bottom {
            bands.push(std::mem::take(&mut band));
        }
        bottom = bottom.max(part.bottom);
        band.push(part);
    }
    bands.push(band);
    bands
}

/// 番号くらいの長さしかないか。
fn is_short(line: Area) -> bool {
    line.width() < line.height() * 4.0
}

/// 縦に重なっていて、`near`が左右のつながりを認めたものをまとめる。
fn join(parts: Vec<Area>, near: impl Fn(Area, Area) -> bool) -> Vec<Area> {
    let joins = |a: Area, b: Area| {
        let small = a.height().min(b.height());
        let (left, right) = if a.left <= b.left { (a, b) } else { (b, a) };
        a.overlap(b) > small * 0.3 && near(left, right)
    };
    // どれもつながっていないものだけが入る。
    let mut lines: Vec<Area> = Vec::new();
    for mut part in parts {
        // まとめると広がるので、つながるものがなくなるまで探し直す。続きは最後の方に多い。
        while let Some(index) = lines.iter().rposition(|line| joins(part, *line)) {
            part = part.union(lines.remove(index));
        }
        lines.push(part);
    }
    lines
}

/// 番号だけを指していたら、左にある式も含める。
fn equation(number: Area, text: &str, lines: &[Area]) -> Area {
    /// 式と番号の間の、最大の長さ。
    const REACH: f32 = 250.0;
    let text = text.trim();
    if !(text.starts_with('(') && text.ends_with(')') && is_short(number)) {
        return number;
    }
    let gap = |line: Area| number.left - line.right;
    let beside = |line: &Area| number.overlap(*line) > 0.0 && (0.0..REACH).contains(&gap(*line));
    let lines = lines.iter().copied().filter(beside);
    let formula = lines.min_by(|a, b| gap(*a).total_cmp(&gap(*b)));
    formula.map_or(number, |formula| formula.union(number))
}

/// 2行目からを下げて書く文献なら、1件分の行をまとめる。そうでなければ1行だけ。
fn entry(first: Area, lines: &[Area]) -> Area {
    let indented = first.left + 5.0..first.left + 60.0;
    follow(first, lines, |line| {
        indented.contains(&line.left) && line.beside(first) > 0.0
    })
}

/// キャプションの2行目からも含める。
fn whole_caption(first: Area, lines: &[Area]) -> Area {
    follow(first, lines, |line| {
        line.left >= first.left - 3.0 && line.right <= first.right + 3.0
    })
}

/// 間を空けずに続く行のうち、`accept`が認めるものをまとめる。
fn follow(first: Area, lines: &[Area], accept: impl Fn(Area) -> bool) -> Area {
    let mut whole = first;
    let mut last = first;
    for _ in 1..ENTRY_LINES {
        let next = lines.iter().copied().find(|line| {
            let pitch = line.top - last.top;
            pitch > 1.0 && pitch < first.height() * LINE_PITCH && accept(*line)
        });
        let Some(next) = next else {
            break;
        };
        whole = whole.union(next);
        last = next;
    }
    whole
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(left: f32, top: f32, right: f32, bottom: f32) -> Area {
        Area {
            left,
            top,
            right,
            bottom,
        }
    }

    fn plain(_: Area) -> String {
        "本文".to_owned()
    }

    /// `at`にある文字だけを「Figure 1」と読む。
    fn caption(at: Area) -> impl Fn(Area) -> String {
        move |area| {
            let text = if area == at {
                "Figure 1: 結果"
            } else {
                "本文"
            };
            text.to_owned()
        }
    }

    #[test]
    fn 文字のかたまりが何千もあっても比べる回数は増えすぎない() {
        let part = |index: usize| {
            let (column, row) = ((index % 100) as f32, (index / 100) as f32);
            let (left, top) = (column * 6.0, row * 12.0);
            area(left, top, left + 4.0, top + 10.0)
        };
        let parts: Vec<_> = (0..5000).map(part).collect();
        let count = std::cell::Cell::new(0);
        let near = |left: Area, right: Area| {
            count.set(count.get() + 1);
            right.left - left.right < 3.0
        };
        let lines = join(parts, near);
        assert_eq!(lines.len(), 50);
        assert!(lines.iter().all(|line| line.width() == 598.0));
        assert!(count.get() < 20_000, "{}回", count.get());
    }

    #[test]
    fn 見出しは番号と題名の1行だけになる() {
        let texts = [
            area(72.0, 100.0, 80.0, 112.0),
            area(94.0, 100.0, 160.0, 114.0),
            // 字下げした本文の1行目は含めない。
            area(83.0, 126.0, 520.0, 136.0),
            area(72.0, 139.0, 520.0, 149.0),
        ];
        let found = estimate(Some(72.0), 90.0, &texts, &[], plain);
        assert_eq!(found, Some(area(72.0, 100.0, 160.0, 114.0)));
    }

    #[test]
    fn 文献は1件分の行になり前後の文献は含めない() {
        let texts = [
            area(87.0, 88.0, 150.0, 97.0),
            area(72.0, 107.0, 520.0, 116.0),
            area(87.0, 119.0, 520.0, 128.0),
            area(87.0, 131.0, 200.0, 140.0),
            area(72.0, 150.0, 520.0, 159.0),
        ];
        // 前の文献の最後の行に少しかかる高さを指すことがある。
        let found = estimate(Some(72.0), 96.0, &texts, &[], plain);
        assert_eq!(found, Some(area(72.0, 107.0, 520.0, 140.0)));
    }

    #[test]
    fn 番号と本文の間が広い文献でも1件分になる() {
        // LuaLaTeXの`ltjsarticle`で組んだ文献の値。
        let texts = [
            area(308.0, 340.6, 316.2, 350.6),
            area(322.3, 340.3, 520.0, 349.0),
            area(322.3, 356.4, 520.0, 365.1),
            area(322.3, 372.5, 370.0, 381.2),
            area(308.0, 388.4, 316.2, 398.5),
            area(322.3, 388.7, 518.5, 398.0),
        ];
        let read = |line: Area| {
            let label = line.left == 308.0;
            if label { "[1]" } else { "本文" }.to_owned()
        };
        let found = estimate(Some(308.0), 338.0, &texts, &[], read);
        assert_eq!(found, Some(area(308.0, 340.3, 520.0, 381.2)));
    }

    #[test]
    fn 図のすぐ外にある軸の名前も含める() {
        let text = area(235.0, 511.0, 360.0, 519.0);
        let texts = [
            // 縦軸と横軸の名前。
            area(80.0, 339.0, 96.0, 347.0),
            area(499.0, 488.0, 516.0, 496.0),
            text,
            // 図の前の文章の最後の行と、図のすぐ横まである隣の段の文章。
            area(72.0, 318.0, 130.0, 328.0),
            area(500.0, 400.0, 760.0, 410.0),
        ];
        let shapes = [
            area(88.0, 491.0, 495.0, 494.0),
            area(87.0, 351.0, 91.0, 492.0),
            area(110.0, 380.0, 473.0, 492.0),
        ];
        let whole = Some(area(80.0, 339.0, 516.0, 519.0));
        let found = estimate(Some(72.0), 348.0, &texts, &shapes, caption(text));
        assert_eq!(found, whole);
        // キャプションを指していても同じ。
        let found = estimate(Some(235.0), 508.0, &texts, &shapes, caption(text));
        assert_eq!(found, whole);
    }

    #[test]
    fn 式の途中を指しても式全体になる() {
        let texts = [
            area(72.0, 60.0, 520.0, 70.0),
            area(268.0, 98.0, 277.0, 122.0),
            area(279.0, 96.0, 283.0, 103.0),
            area(285.0, 105.0, 320.0, 114.0),
            area(324.0, 98.0, 330.0, 106.0),
            area(324.0, 112.0, 330.0, 120.0),
            // 離れた式番号と、次の本文。
            area(505.0, 105.0, 520.0, 114.0),
            area(72.0, 140.0, 520.0, 150.0),
        ];
        let found = estimate(Some(268.0), 100.0, &texts, &[], plain);
        assert_eq!(found, Some(area(268.0, 96.0, 330.0, 122.0)));
    }

    #[test]
    fn キャプションを指していたら上の図も含める() {
        let text = area(250.0, 300.0, 360.0, 310.0);
        let texts = [
            area(72.0, 80.0, 520.0, 90.0),
            text,
            area(72.0, 330.0, 520.0, 340.0),
        ];
        // 部品が分かれた図と、ずっと上にある別の罫線。
        let shapes = [
            area(180.0, 120.0, 420.0, 200.0),
            area(180.0, 210.0, 420.0, 290.0),
            area(72.0, 50.0, 520.0, 51.0),
        ];
        let found = estimate(Some(290.0), 295.0, &texts, &shapes, caption(text));
        assert_eq!(found, Some(area(180.0, 120.0, 420.0, 310.0)));
        // 図が見つからなければ、キャプションだけにする。
        let found = estimate(Some(290.0), 295.0, &texts, &[], caption(text));
        assert_eq!(found, Some(text));
    }

    #[test]
    fn 図の上端を指していたら図とキャプションになる() {
        let text = area(100.0, 210.0, 260.0, 220.0);
        let texts = [
            // 図の中の文字。
            area(150.0, 130.0, 170.0, 138.0),
            text,
            area(72.0, 240.0, 290.0, 250.0),
        ];
        let shapes = [area(80.0, 102.0, 280.0, 200.0)];
        let found = estimate(Some(72.0), 100.0, &texts, &shapes, caption(text));
        assert_eq!(found, Some(area(80.0, 102.0, 280.0, 220.0)));
    }

    #[test]
    fn 見出しは下に続く文章の幅まで広げ隣の段は含めない() {
        let heading = area(308.0, 100.0, 360.0, 112.0);
        let texts = [
            heading,
            area(308.0, 130.0, 340.0, 140.0),
            area(343.0, 130.0, 520.0, 140.0),
            area(308.0, 146.0, 518.0, 156.0),
            // 左の段と、離れた下にある幅の広い文章。
            area(72.0, 130.0, 298.0, 140.0),
            area(72.0, 300.0, 520.0, 310.0),
        ];
        let own = column(heading, 90.0, &texts);
        assert_eq!(own, area(308.0, 100.0, 520.0, 112.0));
        assert_eq!(column(heading, 90.0, &[]), heading);
    }

    #[test]
    fn 二段組の隣の段は含めない() {
        let texts = [
            area(48.0, 100.0, 300.0, 110.0),
            area(312.0, 100.0, 330.0, 110.0),
            area(338.0, 100.0, 563.0, 110.0),
        ];
        let left = estimate(Some(48.0), 95.0, &texts, &[], plain);
        assert_eq!(left, Some(texts[0]));
        let right = estimate(Some(340.0), 95.0, &texts, &[], plain);
        assert_eq!(right, Some(area(312.0, 100.0, 563.0, 110.0)));
    }

    #[test]
    fn 二段組の長い見出しと式番号は隣の段とつながらない() {
        let texts = [
            // 左の段の見出し。番号と題名の間は、段の間より広い。
            area(72.0, 100.0, 80.0, 112.0),
            area(94.5, 100.0, 299.0, 112.0),
            area(307.0, 101.0, 540.0, 111.0),
            // 左の段の式番号。
            area(288.0, 201.0, 299.0, 211.0),
            area(307.0, 200.0, 540.0, 210.0),
        ];
        let read = |area: Area| {
            let number = area.top == 201.0;
            (if number { "(1)" } else { "2 方法" }).to_owned()
        };
        let heading = estimate(Some(72.0), 95.0, &texts, &[], read);
        assert_eq!(heading, Some(area(72.0, 100.0, 299.0, 112.0)));
        let number = estimate(Some(288.0), 195.0, &texts, &[], read);
        assert_eq!(number, Some(texts[3]));
    }

    #[test]
    fn 右の段の飛び先を左の段と取り違えない() {
        let texts = [
            area(72.0, 104.0, 288.0, 113.0),
            area(308.0, 108.0, 518.0, 117.0),
        ];
        let found = estimate(Some(306.8), 101.0, &texts, &[], plain);
        assert_eq!(found, Some(texts[1]));
    }

    #[test]
    fn 式番号を指していたら式も含める() {
        let texts = [
            // 隣の段の本文、式、式番号。
            area(72.0, 100.0, 300.0, 110.0),
            area(380.0, 95.0, 450.0, 118.0),
            area(527.0, 101.0, 538.0, 111.0),
        ];
        let read = |area: Area| {
            let number = area.left == 527.0;
            (if number { "(2)" } else { "a = b" }).to_owned()
        };
        let found = estimate(Some(526.0), 95.0, &texts, &[], read);
        assert_eq!(found, Some(area(380.0, 95.0, 538.0, 118.0)));
    }

    #[test]
    fn 横に並べた図は両方を含め隣の段の図は含めない() {
        let own = area(230.0, 160.0, 380.0, 170.0);
        let shapes = [
            area(130.0, 50.0, 280.0, 150.0),
            area(315.0, 50.0, 470.0, 150.0),
        ];
        let found = estimate(Some(300.0), 155.0, &[own], &shapes, caption(own));
        assert_eq!(found, Some(area(130.0, 50.0, 470.0, 170.0)));

        // それぞれの下にキャプションがあれば、別の図とみなす。
        let left = area(100.0, 160.0, 270.0, 170.0);
        let right = area(330.0, 165.0, 480.0, 175.0);
        let read = |_| "Figure 1".to_owned();
        let found = estimate(Some(180.0), 155.0, &[left, right], &shapes, read);
        assert_eq!(found, Some(area(100.0, 50.0, 280.0, 170.0)));
    }

    #[test]
    fn キャプションの続きの行も含め本文は含めない() {
        let first = area(100.0, 160.0, 300.0, 170.0);
        let texts = [
            first,
            area(100.0, 172.0, 220.0, 182.0),
            area(100.0, 205.0, 300.0, 215.0),
        ];
        let shapes = [area(120.0, 50.0, 280.0, 150.0)];
        let found = estimate(Some(200.0), 155.0, &texts, &shapes, caption(first));
        assert_eq!(found, Some(area(100.0, 50.0, 300.0, 182.0)));
    }

    #[test]
    fn 行の間が広い日本語の文献も1件分になる() {
        let texts = [
            area(308.0, 584.2, 518.0, 594.2),
            area(322.0, 601.0, 518.0, 610.0),
            area(322.0, 616.9, 480.0, 626.0),
            area(308.0, 632.0, 430.0, 642.0),
        ];
        let found = estimate(Some(306.8), 577.0, &texts, &[], plain);
        assert_eq!(found, Some(area(308.0, 584.2, 518.0, 626.0)));
    }

    #[test]
    fn 近くに何もなければ推定しない() {
        let texts = [area(72.0, 500.0, 520.0, 510.0)];
        assert_eq!(estimate(Some(72.0), 100.0, &texts, &[], plain), None);
        assert_eq!(estimate(None, 100.0, &[], &[], plain), None);
    }
}
