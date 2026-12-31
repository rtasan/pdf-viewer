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

    /// 左右の中央。
    fn middle(self) -> f32 {
        self.left.midpoint(self.right)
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
    /// PDFに書かれた枠の色（赤、緑、青）。
    pub color: Option<[u8; 3]>,
}

/// 飛び先から推定した範囲。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    pub area: Area,
    /// 図や表の題名。分からなければ`None`。
    pub title: Option<Area>,
}

/// 飛んで光らせる場所。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spotlight {
    pub page: usize,
    pub area: Area,
    /// 図や表の題名。分からなければ`None`。
    pub title: Option<Area>,
    /// 範囲を推定できず、横帯で代わりにしたか。
    pub band: bool,
    /// リンクとつなぐ線を着ける高さ。
    pub gap: f32,
    /// 線が左から来る途中で隣の段を通るなら、その段の右端と、行の間の高さ。
    pub lane: Option<(f32, f32)>,
    /// ページの文字の左端。線は、これより左で曲げる。
    pub margin: Option<f32>,
}

/// `area`に線を着ける高さ。横に並ぶ段の文字に重ならない所のうち、真ん中に近い所を選ぶ。
pub fn gap(area: Area, texts: &[Area]) -> f32 {
    /// `area`を囲む枠の分は、上下にはみ出してもよい。
    const AROUND: f32 = 3.0;
    /// 文字との間。
    const CLEAR: f32 = 2.0;
    let middle = area.top.midpoint(area.bottom);
    let aside = texts.iter().filter(|text| area.beside(**text) <= 0.0);
    let mut rows: Vec<_> = aside.map(|text| (text.top, text.bottom)).collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    // 上から順に、文字と文字の間を調べる。最後の行より下も、間とみなす。
    let mut above = f32::NEG_INFINITY;
    let mut best: Option<f32> = None;
    for (top, bottom) in rows.into_iter().chain([(f32::INFINITY, f32::INFINITY)]) {
        if top > above {
            let clear = CLEAR.min((top - above) / 2.0);
            let y = middle.max(above + clear).min(top - clear);
            let inside = (area.top - AROUND..=area.bottom + AROUND).contains(&y);
            let nearer = best.is_none_or(|best| (y - middle).abs() < (best - middle).abs());
            if inside && nearer {
                best = Some(y);
            }
        }
        above = above.max(bottom);
    }
    best.unwrap_or(middle)
}

/// 飛び先から文字までが、これより離れていたら推定しない。章の見出しの上は、広く空いている。
const FAR: f32 = 130.0;
/// 飛び先や図の上下で、関係のある文字を探す範囲。
const REACH: f32 = 60.0;
/// 段と段の間の、中央までの長さの目安。
const HALF_GUTTER: f32 = 15.0;
/// 図の部品どうしと、図とキャプションの間が、これより空いていたら別のものとみなす。
const FIGURE_GAP: f32 = 24.0;
/// 同じ高さに並んだ図は、横にこれだけ空いていても1つの図とみなす。
const SIDE_GAP: f32 = 48.0;
/// 軸の名前など、図の外側に書かれた文字までの最大の間。段の間より狭くする。
const LABEL_GAP: f32 = 8.0;
/// 図とみなす最小の高さ。罫線や下線と区別する。
const FIGURE_HEIGHT: f32 = 20.0;
/// 表の行の間。表の前後の本文までは、これより広い。
const ROW_GAP: f32 = 12.0;
/// 文献やキャプションの最大の行数と、行の間隔の上限（行の高さに対する割合）。
const ENTRY_LINES: usize = 12;
const LINE_PITCH: f32 = 1.75;

/// 飛び先の点。
struct Aim {
    x: Option<f32>,
    y: f32,
    /// 飛び先のある段の、右端の位置。
    edge: Option<f32>,
}

impl Aim {
    fn new(x: Option<f32>, y: f32, lines: &[Area]) -> Self {
        // 飛び先は段の左端にあることが多いので、そこから始まる行の右端を、段の右端とみなす。
        let edge = x.and_then(|x| {
            let own = |line: &&Area| (-5.0..30.0).contains(&(line.left - x));
            let rights = lines.iter().filter(own).map(|line| line.right);
            rights.max_by(f32::total_cmp)
        });
        Self { x, y, edge }
    }

    /// 飛び先と同じ段にあるか。
    fn in_column(&self, area: Area) -> bool {
        let Some(x) = self.x else {
            return true;
        };
        // 図や式は、段の幅より狭く、中央に置いてあることが多い。
        let edge = self.edge.map(|edge| edge + HALF_GUTTER);
        let inside = area.left >= x && edge.is_none_or(|edge| area.middle() < edge);
        inside || (area.left - 30.0 <= x && x <= area.right + 2.0)
    }

    /// 飛び先から、下にある行までの長さ。
    fn below(&self, line: Area) -> f32 {
        (line.top - self.y).max(0.0)
    }

    /// 飛び先から、右にある行の左端までの長さ。
    fn aside(&self, line: Area) -> f32 {
        self.x.map_or(0.0, |x| (line.left - x).max(0.0))
    }

    /// 段の中央に置いてあるか。
    fn is_centered(&self, line: Area) -> bool {
        let left = self.aside(line);
        let right = self.edge.map(|edge| edge - line.right);
        left > 30.0 && right.is_some_and(|right| (left - right).abs() < 20.0)
    }

    /// 飛び先が指していそうな行ほど小さい。
    fn distance(&self, line: Area) -> f32 {
        let aside = self.aside(line);
        // 飛び先の高さにかかっていて右にずれている行は、前の文献の続きであることが多い。
        let rest = line.top < self.y && aside > 5.0 && !self.is_centered(line);
        // 飛び先が行の右端にあるなら、右の段の行を指していることが多い。
        let end = self.x.is_some_and(|x| x > line.right - 2.0);
        self.below(line) + aside * if rest { 3.0 } else { 0.1 } + if end { 5.0 } else { 0.0 }
    }

    /// 飛び先の高さを含むか、すぐ下にある行。
    fn line(&self, lines: &[Area]) -> Option<Area> {
        let near = |line: &Area| {
            self.in_column(*line)
                && line.top.midpoint(line.bottom) >= self.y - 1.0
                && self.below(*line) <= FAR
        };
        let lines = lines.iter().copied().filter(near);
        lines.min_by(|a, b| self.distance(*a).total_cmp(&self.distance(*b)))
    }

    /// 飛び先のすぐ下から始まる図形。
    fn start(&self, shapes: &[Area]) -> Option<Area> {
        let below = self.y - 6.0..=self.y + FIGURE_GAP;
        let starts = |shape: &Area| below.contains(&shape.top) && self.in_column(*shape);
        shapes.iter().copied().find(starts)
    }

    /// `start`から横に並んだ部品の、真ん中の下にある題名。短いと、`start`の真下までは届かない。
    fn title(&self, start: Area, shapes: &[Area], captions: &[Area]) -> Option<Area> {
        let level = |shape: &&Area| {
            let least = shape.height().min(start.height()) * 0.5;
            self.in_column(**shape) && shape.overlap(start) > least
        };
        let row = shapes.iter().filter(level).copied();
        let row = row.fold(start, Area::union);
        let below = |area: Area, caption: Area| {
            caption.beside(area) > 0.0 && (-2.0..REACH).contains(&(caption.top - area.bottom))
        };
        // 真下に題名があれば、隣の部品は別の図かもしれない。
        if captions.iter().any(|caption| below(start, *caption)) {
            return None;
        }
        let centered = |caption: &Area| (caption.middle() - row.middle()).abs() < 10.0;
        let mut captions = captions.iter().copied();
        captions.find(|caption| below(row, *caption) && centered(caption))
    }

    /// `start`から始まる図と、分かっていればその題名。`line`は、飛び先が指していそうな行。
    fn figure(
        &self,
        start: Area,
        line: Option<Area>,
        texts: &[Area],
        shapes: &[Area],
        captions: &[Area],
    ) -> Option<(Area, Option<Area>)> {
        // 上にあるものは、前の図や、文章の罫線。
        let own = |shape: &&Area| shape.top >= self.y - 6.0;
        let shapes: Vec<_> = shapes.iter().filter(own).copied().collect();
        let title = self.title(start, &shapes, captions);
        let shape = grow(start, title, &shapes, captions);
        if shape.height() < FIGURE_HEIGHT {
            return None;
        }
        let figure = with_labels(shape, texts, captions);
        // 図の題名ではない文字が、図の上や左にあれば、そちらを指している。
        let other = line.is_some_and(|line| {
            let centered = (line.middle() - start.middle()).abs() < 10.0;
            let title = centered && self.aside(line) > 5.0 && figure.union(line) == figure;
            let left = line.right < figure.left && line.overlap(figure) > 0.0;
            (line.top < start.top && !title) || (left && self.below(line) < FIGURE_GAP)
        });
        (!other).then_some((figure, title))
    }
}

/// ページの上の`x`と`y`が指すものの範囲。推定できなければ`None`。
///
/// `texts`は文字のかたまりをPDFに書かれた順に並べたもので、`shapes`は文字以外（画像と線）の範囲。
/// `read`は範囲の中の文字を読む。
pub fn estimate(
    x: Option<f32>,
    y: f32,
    texts: &[Area],
    shapes: &[Area],
    read: impl Fn(Area) -> String,
) -> Option<Found> {
    // 縦に長い図の題名は、飛び先からページの高さ近くまで離れるので、下は限らない。
    let lines = lines(texts, |area| area.bottom > y - REACH);
    let aim = Aim::new(x, y, &lines);
    let line = aim.line(&lines);
    // 文字を読むのは時間がかかるので、近くに図や表があるときだけ全部の行を調べる。
    let captions_of = |kind| {
        let own = |line: &&Area| caption_kind(&read(**line)) == Some(kind);
        lines.iter().filter(own).copied().collect::<Vec<_>>()
    };
    let captions = LazyCell::new(|| captions_of(Caption::Figure));
    let with_table = |first: Area| {
        // 題名と本体の間に罫線があれば、その下の行は題名に含めない。
        let below = |shape: &&Area| shape.top >= first.bottom - 2.0 && shape.beside(first) > 0.0;
        let rules = shapes.iter().filter(below).map(|shape| shape.top);
        let rule = rules.min_by(f32::total_cmp).unwrap_or(f32::MAX);
        let above = lines.iter().copied().filter(|line| line.top < rule);
        let caption = whole_caption(first, &above.collect::<Vec<_>>());
        let table = table(caption, texts, shapes)?.union(caption);
        // 題名のすぐ上の罫線も含める。
        let own = |shape: &&Area| {
            let gap = caption.top - shape.bottom;
            shape.height() < 3.0 && is_inside(**shape, table) && (-2.0..LABEL_GAP).contains(&gap)
        };
        let rules = shapes.iter().copied();
        Some(Found {
            area: rules.filter(|shape| own(&shape)).fold(table, Area::union),
            title: Some(caption),
        })
    };

    let formula = LazyCell::new(|| equation(line?, &lines, &read));

    // 図の上端を指しているなら、図とその下のキャプション。
    if let Some(start) = aim.start(shapes) {
        let tables = captions_of(Caption::Table).into_iter();
        let own = |table: &Found| table.area.union(start) == table.area;
        if let Some(table) = tables.filter_map(with_table).find(own) {
            return Some(table);
        }
    }
    // 表の上端の罫線と間違えないように、表を調べてから除く。
    let shapes = &without_header(shapes, texts, || &captions);
    if let Some(start) = aim.start(shapes) {
        let figure = aim.figure(start, line, texts, shapes, &captions);
        // 分数の横線だけなら、図ではなく式。
        let is_formula = |figure: &Area| {
            let mut own = shapes
                .iter()
                .filter(|shape| figure.union(**shape) == *figure);
            own.all(|shape| shape.height() < 3.0) && formula.is_some()
        };
        if let Some((figure, title)) = figure.filter(|(figure, _)| !is_formula(figure)) {
            let caption = captions.iter().copied().find(|line| {
                let gap = line.top - figure.bottom;
                (-2.0..FIGURE_GAP).contains(&gap) && line.beside(figure) > 0.0
            });
            let caption = caption.or(title);
            let caption = caption.map(|caption| whole_caption(caption, &lines));
            return Some(Found {
                area: caption.map_or(figure, |caption| figure.union(caption)),
                title: caption,
            });
        }
    }

    let line = line?;
    let text = read(line);
    if caption_kind(&text) == Some(Caption::Table) {
        return with_table(line).or_else(|| {
            let title = whole_caption(line, &lines);
            Some(Found {
                area: title,
                title: Some(title),
            })
        });
    }
    if caption_kind(&text) == Some(Caption::Figure) {
        // キャプションの上に図があれば含める。
        let above = |shape: &&Area| {
            let gap = line.top - shape.bottom;
            (-2.0..FIGURE_GAP).contains(&gap) && line.beside(**shape) > 0.0
        };
        let figure = shapes.iter().copied().find(|shape| above(&shape));
        let figure =
            figure.map(|start| grow(start, Some(line), &above_only(shapes, line.top), &captions));
        let figure = figure.filter(|figure| figure.height() >= FIGURE_HEIGHT);
        let figure = figure.map(|figure| with_labels(figure, texts, &captions));
        let caption = whole_caption(line, &lines);
        return Some(Found {
            area: figure.map_or(caption, |figure| figure.union(caption)),
            title: Some(caption),
        });
    }
    let area = if is_footnote(&text) {
        footnote(line, &lines)
    } else {
        formula.unwrap_or_else(|| entry(line, &lines))
    };
    Some(Found { area, title: None })
}

/// ページの一番上にある見出しの、すぐ下の罫線を除く。図がページの上端にあると、近すぎて区別できない。
///
/// `captions`は文字を読むので、罫線らしいものがあるときだけ呼ぶ。
fn without_header<'a>(
    shapes: &[Area],
    texts: &[Area],
    captions: impl Fn() -> &'a [Area],
) -> Vec<Area> {
    /// 罫線と本文の間の、最小の長さ。枠や表の線なら、中身や縦の線がこれより近くにある。
    const CLEAR: f32 = 5.0;
    let first = texts.iter().min_by(|a, b| a.top.total_cmp(&b.top));
    let header = first.map(|first| {
        let row = texts.iter().filter(|text| text.overlap(*first) > 0.0);
        row.copied().fold(*first, Area::union)
    });
    let is_rule = |shape: Area| {
        let Some(header) = header else {
            return false;
        };
        let near = |other: &Area| {
            let gap = other.top - shape.bottom;
            other.bottom > shape.bottom && (-CLEAR..CLEAR).contains(&gap)
        };
        shape.height() < 3.0
            && (-2.0..ROW_GAP).contains(&(shape.top - header.bottom))
            && is_inside(header, shape)
            && !texts.iter().chain(shapes).any(near)
            && !captions()
                .iter()
                .any(|caption| caption.overlap(header) > 0.0)
    };
    let own = shapes.iter().copied().filter(|shape| !is_rule(*shape));
    own.collect()
}

/// `area`を、すぐ下に続く同じ段の文章の、左右の端まで広げる。`down`は、上端から調べる高さ。
pub fn column(area: Area, down: f32, texts: &[Area]) -> Area {
    let bottom = area.bottom.max(area.top + down);
    let lines = lines(texts, |text| text.bottom > area.top && text.top < bottom);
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

#[derive(Clone, Copy, Debug, PartialEq)]
enum Caption {
    Figure,
    /// 表のほか、罫線や枠で囲んで載せる、手順やプログラム。
    Table,
}

/// 図や表の題名の書き出しなら、その種類。「表す」などの普通の言葉と区別するため、番号まで調べる。
fn caption_kind(text: &str) -> Option<Caption> {
    const FIGURE: [&str; 2] = ["fig", "図"];
    const TABLE: [&str; 6] = [
        "tab",
        "表",
        "algorithm",
        "アルゴリズム",
        "listing",
        "リスト",
    ];
    let starts = |words: &[&str]| {
        let mut rests = words.iter().filter_map(|word| after(text, word));
        // 「Figure」や「Tabelle」の、残りの字を飛ばす。
        rests.any(|rest| {
            let letters = |c: char| c.is_ascii_alphabetic();
            is_numbered(rest) || is_numbered(rest.trim_start_matches(letters))
        })
    };
    if starts(&FIGURE) {
        Some(Caption::Figure)
    } else {
        starts(&TABLE).then_some(Caption::Table)
    }
}

/// `text`が`word`で始まれば、その続き。大文字と小文字、字の間の空白の違いは気にしない。
fn after<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    word.chars().try_fold(text, |rest, char| {
        let rest = rest.trim_start();
        let first = rest.chars().next()?;
        let same = first.to_lowercase().eq([char]);
        same.then(|| &rest[first.len_utf8()..])
    })
}

/// 「3」「A.1」「S2」「IV」のような番号で始まるか。
fn is_numbered(text: &str) -> bool {
    let text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '.');
    let rest = text.trim_start_matches(|c: char| c.is_ascii_uppercase());
    let letters = &text[..text.len() - rest.len()];
    let digit = |text: &str| text.starts_with(char::is_numeric);
    let roman = letters.chars().all(|c| "IVXLC".contains(c));
    digit(rest)
        || (letters.len() == 1 && digit(rest.trim_start_matches(['.', '-'])))
        || (!letters.is_empty() && roman && !rest.starts_with(char::is_alphanumeric))
}

/// 脚注の記号で始まるか。
fn is_footnote(text: &str) -> bool {
    let text = text.trim_start();
    let rest = text.trim_start_matches(|c: char| c.is_ascii_digit() || "*†‡§¶".contains(c));
    rest.len() < text.len() && !rest.starts_with(['.', ',', ')', ']', ':', '-'])
}

/// 題名のすぐ下か上にある、罫線や枠のある表。
fn table(caption: Area, texts: &[Area], shapes: &[Area]) -> Option<Area> {
    let flip = |area: Area| Area {
        top: -area.bottom,
        bottom: -area.top,
        ..area
    };
    let flipped = |areas: &[Area]| areas.iter().copied().map(flip).collect::<Vec<_>>();
    let below = table_below(caption, texts, shapes);
    let above = table_below(flip(caption), &flipped(texts), &flipped(shapes)).map(flip);
    // 続けて並んだ表では両方にあるので、近い方にする。
    let gap = |table: &Area| -caption.overlap(*table);
    let tables = [below, above].into_iter().flatten();
    tables.min_by(|a, b| gap(a).total_cmp(&gap(b)))
}

fn table_below(caption: Area, texts: &[Area], shapes: &[Area]) -> Option<Area> {
    // 題名より上から始まるものは、背景の色や、外側の枠。
    let below = |shape: &&Area| shape.top >= caption.bottom - 2.0;
    let shapes: Vec<_> = shapes.iter().filter(below).copied().collect();
    let near =
        |shape: &Area| shape.top < caption.bottom + FIGURE_GAP && shape.beside(caption) > 0.0;
    let starts = shapes.iter().copied().filter(near);
    let mut table = starts.min_by(|a, b| a.top.total_cmp(&b.top))?;
    loop {
        let own = |shape: &Area| {
            let touches = shape.beside(table) > -2.0 && shape.overlap(table) > -2.0;
            touches || (is_inside(*shape, table) && is_filled(table, shape.top, texts))
        };
        let next = shapes.iter().copied().filter(own).fold(table, Area::union);
        if next == table {
            break;
        }
        table = next;
    }
    (table.height() >= FIGURE_HEIGHT).then_some(table)
}

/// 左右の端が`table`からはみ出さないか。
fn is_inside(area: Area, table: Area) -> bool {
    area.left >= table.left - 3.0 && area.right <= table.right + 3.0
}

/// `table`の下端から`bottom`まで、大きな空きを挟まずに、表の行が続いているか。
fn is_filled(table: Area, bottom: f32, texts: &[Area]) -> bool {
    let between = |text: &&Area| {
        let middle = text.top.midpoint(text.bottom);
        (table.bottom..bottom).contains(&middle) && is_inside(**text, table)
    };
    let mut rows: Vec<_> = texts.iter().filter(between).copied().collect();
    rows.sort_by(|a, b| a.top.total_cmp(&b.top));
    let mut end = table.bottom;
    for row in rows {
        if row.top - end > ROW_GAP {
            return false;
        }
        end = end.max(row.bottom);
    }
    bottom - end <= ROW_GAP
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
fn with_labels(figure: Area, texts: &[Area], captions: &[Area]) -> Area {
    // 図の中の文字は、数が多いことがあり、範囲も変えないので除く。
    let lines = lines(texts, |text| {
        figure.union(text) != figure && text.overlap(figure) > -REACH
    });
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

/// 行にまとめている途中の文字。`first`と`last`は、PDFに書かれた順の番号。
#[derive(Clone, Copy)]
struct Part {
    area: Area,
    first: usize,
    last: usize,
}

/// `texts`のうち`near`が選んだものを、同じ行どうしでまとめる。2段組の、隣の段とはまとめない。
fn lines(texts: &[Area], near: impl Fn(Area) -> bool) -> Vec<Area> {
    let parts = texts.iter().enumerate().filter(|(_, area)| near(**area));
    let parts = parts.map(|(index, area)| Part {
        area: *area,
        first: index,
        last: index,
    });
    let joins = |left: Part, right: Part| {
        let gap = -left.area.beside(right.area);
        let large = left.area.height().max(right.area.height());
        // 見出しの番号と題名の間や、行をそろえるために広げた語の間は、10ポイントほどしかない
        // 段の間より広いことがある。続けて書かれていれば、同じ行とみなす。
        let follows = left.last + 1 == right.first;
        gap < (large * 0.6).min(8.0) || (follows && gap < large * 2.0)
    };
    let bands = bands(parts.collect()).into_iter();
    let mut lines: Vec<_> = bands.flat_map(|band| join(band, joins)).collect();
    lines.sort_by(|a, b| a.top.total_cmp(&b.top));
    lines
}

/// 縦に重ならないものどうしを比べなくて済むように、上から順に分ける。
fn bands(mut parts: Vec<Part>) -> Vec<Vec<Part>> {
    parts.sort_by(|a, b| a.area.top.total_cmp(&b.area.top));
    let mut bands = Vec::new();
    let mut band: Vec<Part> = Vec::new();
    let mut bottom = f32::MIN;
    for part in parts {
        if part.area.top >= bottom {
            bands.push(std::mem::take(&mut band));
        }
        bottom = bottom.max(part.area.bottom);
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
fn join(parts: Vec<Part>, near: impl Fn(Part, Part) -> bool) -> Vec<Area> {
    let joins = |a: Part, b: Part| {
        let small = a.area.height().min(b.area.height());
        let (left, right) = if a.area.left <= b.area.left {
            (a, b)
        } else {
            (b, a)
        };
        a.area.overlap(b.area) > small * 0.3 && near(left, right)
    };
    // どれもつながっていないものだけが入る。
    let mut lines: Vec<Part> = Vec::new();
    for mut part in parts {
        // まとめると広がるので、つながるものがなくなるまで探し直す。続きは最後の方に多い。
        while let Some(index) = lines.iter().rposition(|line| joins(part, *line)) {
            let line = lines.remove(index);
            part = Part {
                area: part.area.union(line.area),
                first: part.first.min(line.first),
                last: part.last.max(line.last),
            };
        }
        lines.push(part);
    }
    lines.into_iter().map(|line| line.area).collect()
}

/// 番号の付いた式なら、上下に続く行と、右の端にある番号も含めた範囲。番号を指していても同じ。
fn equation(line: Area, lines: &[Area], read: impl Fn(Area) -> String) -> Option<Area> {
    /// 式と番号の間の、横と縦の最大の長さ。
    const REACH: f32 = 250.0;
    const HEIGHT: f32 = 100.0;
    let is_number = |line: &Area| {
        is_short(*line) && {
            let text = read(*line);
            let text = text.trim();
            let ascii = text.starts_with('(') && text.ends_with(')');
            let wide = text.starts_with(['(', '（'])
                && text.ends_with([')', '）'])
                && text
                    .chars()
                    .any(|c| c.is_ascii_digit() || ('０'..='９').contains(&c));
            ascii || wide
        }
    };
    let nearest = |gap: &dyn Fn(Area) -> f32| {
        let row = lines.iter().copied();
        let row = row.filter(|other| line.overlap(*other) > 0.0);
        let row = row.filter(|other| (0.0..REACH).contains(&gap(*other)));
        row.min_by(|a, b| gap(*a).total_cmp(&gap(*b)))
    };
    let level = if is_number(&line) {
        nearest(&|formula| line.left - formula.right).map(|formula| (formula, line))
    } else {
        let number = nearest(&|number| number.left - line.right).filter(is_number);
        number.map(|number| (line, number))
    };
    if let Some((formula, number)) = level {
        let one = formula.union(number);
        let whole = rows(formula, number, lines, is_number).map(|rows| rows.union(number));
        return Some(whole.unwrap_or_else(|| entry(one, lines)));
    }
    // 番号が行と行の間の高さにあれば、続きの行を足すと届く。
    let near = |number: &Area| {
        is_short(*number)
            && (0.0..REACH).contains(&(number.left - line.right))
            && number.overlap(line) > -HEIGHT
    };
    let mut numbers: Vec<_> = lines.iter().copied().filter(near).collect();
    numbers.sort_by(|a, b| b.overlap(line).total_cmp(&a.overlap(line)));
    numbers.into_iter().find_map(|number| {
        let rows = rows(line, number, lines, is_number)?;
        (rows.overlap(number) > 0.0 && is_number(&number)).then(|| rows.union(number))
    })
}

/// `number`の付いた式の、`formula`の上下に続く行を足す。近くに本文がなければ、見分けられない。
fn rows(
    formula: Area,
    number: Area,
    lines: &[Area],
    is_number: impl Fn(&Area) -> bool,
) -> Option<Area> {
    /// 本文の左端から式までの、最小の長さ。段落の字下げより広い。
    const MARGIN: f32 = 15.0;
    /// 1つの行の中の、最大の空き。
    const SPACE: f32 = 20.0;
    // 番号は、本文の右端にそろえてある。
    let ends = lines.iter().copied();
    let ends = ends.filter(|line| (line.right - number.right).abs() < 5.0 && *line != number);
    let ends: Vec<_> = ends.collect();
    let lefts = ends.iter().map(|line| line.left + MARGIN);
    let margin = lefts.filter(|left| *left < formula.left);
    let margin = margin.max_by(f32::total_cmp)?;
    let inside = |line: &Area| line.left > margin && line.right < number.left;
    let inside: Vec<_> = lines.iter().copied().filter(inside).collect();
    // ほかの番号のある行は、別の式。
    let is_other = |row: Area| {
        let mut others = ends.iter().filter(|end| end.overlap(row) > 0.0);
        others.any(&is_number)
    };
    let mut whole = formula;
    loop {
        let next = inside.iter().copied().find(|row| {
            let near = row.overlap(whole) > -ROW_GAP && row.beside(whole) > -SPACE;
            near && whole.union(*row) != whole && !is_other(*row)
        });
        let Some(next) = next else {
            return Some(whole);
        };
        whole = whole.union(next);
    }
}

/// 2行目からを下げて書く文献なら、1件分の行をまとめる。そうでなければ1行だけ。
fn entry(first: Area, lines: &[Area]) -> Area {
    let indented = first.left + 5.0..first.left + 60.0;
    follow(first, lines, |line| {
        indented.contains(&line.left) && line.beside(first) > 0.0
    })
}

/// 脚注の2行目からも含める。2行目からは、1行目より左から始まる。
fn footnote(first: Area, lines: &[Area]) -> Area {
    let outdented = first.left - 30.0..first.left - 3.0;
    let whole = follow(first, lines, |line| {
        outdented.contains(&line.left) && line.beside(first) > 0.0
    });
    // 2行目からを下げて書く書式もある。
    if whole == first {
        entry(first, lines)
    } else {
        whole
    }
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

    /// 範囲だけを調べる。
    fn estimate(
        x: Option<f32>,
        y: f32,
        texts: &[Area],
        shapes: &[Area],
        read: impl Fn(Area) -> String,
    ) -> Option<Area> {
        super::estimate(x, y, texts, shapes, read).map(|found| found.area)
    }

    fn plain(_: Area) -> String {
        "本文".to_owned()
    }

    /// `at`にある文字だけを`text`と読む。
    fn only(at: Area, text: &str) -> impl Fn(Area) -> String {
        move |area| if area == at { text } else { "本文" }.to_owned()
    }

    fn caption(at: Area) -> impl Fn(Area) -> String {
        only(at, "Figure 1: 結果")
    }

    #[test]
    fn 章の見出しは飛び先より離れていても見つける() {
        // 章の始まりのページ。飛び先はページの上端にある。
        let texts = [
            area(87.0, 190.0, 260.0, 210.0),
            area(87.0, 260.0, 500.0, 270.0),
        ];
        let found = estimate(Some(86.0), 100.0, &texts, &[], plain);
        assert_eq!(found, Some(texts[0]));
        // 離れすぎていれば、関係のない文字とみなす。
        assert_eq!(estimate(Some(86.0), -30.0, &texts, &[], plain), None);
    }

    #[test]
    fn 段の中央に置いた狭い図と式も見つける() {
        let title = area(150.0, 220.0, 420.0, 230.0);
        let texts = [title, area(72.0, 260.0, 500.0, 270.0)];
        let shapes = [area(200.0, 100.0, 372.0, 210.0)];
        // 飛び先の横の位置は、図ではなく段の左端になる。
        let found = estimate(Some(72.0), 95.0, &texts, &shapes, caption(title));
        assert_eq!(found, Some(area(150.0, 100.0, 420.0, 230.0)));

        let texts = [
            area(72.0, 80.0, 500.0, 90.0),
            area(236.0, 100.0, 336.0, 115.0),
            area(72.0, 125.0, 500.0, 135.0),
        ];
        let found = estimate(Some(72.0), 96.0, &texts, &[], plain);
        assert_eq!(found, Some(texts[1]));
    }

    #[test]
    fn 上に題名のある図も図全体になる() {
        let texts = [
            // 図の題名と、図の後の本文。
            area(250.0, 102.0, 330.0, 112.0),
            area(72.0, 330.0, 520.0, 340.0),
        ];
        let shapes = [area(180.0, 117.0, 400.0, 300.0)];
        let whole = Some(area(180.0, 102.0, 400.0, 300.0));
        assert_eq!(estimate(Some(72.0), 97.0, &texts, &shapes, plain), whole);
        // 左端にあれば、図の前にある見出しとみなす。
        let texts = [area(72.0, 102.0, 130.0, 112.0), texts[1]];
        let shapes = [area(72.0, 117.0, 400.0, 300.0)];
        let found = estimate(Some(72.0), 97.0, &texts, &shapes, plain);
        assert_eq!(found, Some(texts[0]));
    }

    #[test]
    fn 飛び先より上の罫線や図は含めない() {
        // 脚注の上の線と、その上にある図。
        let texts = [area(72.0, 712.0, 400.0, 720.0)];
        let shapes = [
            area(72.0, 640.0, 520.0, 690.0),
            area(72.0, 706.0, 200.0, 706.4),
        ];
        let found = estimate(Some(82.0), 704.0, &texts, &shapes, plain);
        assert_eq!(found, Some(texts[0]));
    }

    /// 1行ごとに2つの値がある表の、`top`から`count`行分の文字。
    fn rows(top: f32, count: usize) -> Vec<Area> {
        let row = |index| {
            let top = top + index as f32 * 12.0;
            [
                area(220.0, top, 270.0, top + 7.0),
                area(400.0, top, 460.0, top + 7.0),
            ]
        };
        (0..count).flat_map(row).collect()
    }

    fn rule(top: f32) -> Area {
        area(206.0, top, 467.0, top + 1.0)
    }

    #[test]
    fn 表は題名と本体の両方を含める() {
        let title = area(264.0, 135.0, 407.0, 145.0);
        let body = area(72.0, 240.0, 520.0, 250.0);
        let mut texts = vec![title];
        texts.extend(rows(151.0, 1));
        texts.extend(rows(168.0, 4));
        // 本文を挟んだ下に、同じ幅の別の表がある。
        texts.push(body);
        texts.extend(rows(280.0, 2));
        let shapes = [146.0, 163.0, 216.0, 275.0, 305.0].map(rule);
        let read = only(title, "Table 23: Aligning the S column.");
        let whole = Some(area(206.0, 135.0, 467.0, 217.0));
        let found = estimate(Some(144.0), 120.0, &texts, &shapes, &read);
        assert_eq!(found, whole);
        // 飛び先が、題名と罫線の間にあるとき。
        let found = estimate(Some(206.0), 144.0, &texts, &shapes, &read);
        assert_eq!(found, whole);
        // 罫線がなければ、題名だけ。
        let found = estimate(Some(144.0), 120.0, &texts, &[], &read);
        assert_eq!(found, Some(title));
    }

    #[test]
    fn 題名が下にある表は上の本体を含める() {
        let title = area(264.0, 180.0, 407.0, 190.0);
        let mut texts = vec![area(72.0, 80.0, 520.0, 90.0)];
        texts.extend(rows(111.0, 5));
        texts.push(title);
        let shapes = [106.0, 121.0, 172.0].map(rule);
        let read = only(title, "表 1.2 手順の一覧");
        let whole = Some(area(206.0, 106.0, 467.0, 190.0));
        // 飛び先は、表の上端のことも、題名のこともある。
        let found = estimate(Some(72.0), 100.0, &texts, &shapes, &read);
        assert_eq!(found, whole);
        let found = estimate(Some(72.0), 176.0, &texts, &shapes, &read);
        assert_eq!(found, whole);
    }

    #[test]
    fn 手順の表は題名から下の罫線までを含める() {
        let title = area(206.0, 103.0, 330.0, 112.0);
        // 題名と同じ左端から、間を空けずに15行続く。
        let step = |index: usize| {
            let top = 118.0 + index as f32 * 12.0;
            area(206.0, top, 300.0, top + 9.0)
        };
        let mut texts = vec![title];
        texts.extend((0..15).map(step));
        texts.push(area(206.0, 320.0, 467.0, 330.0));
        let shapes = [100.0, 114.0, 298.0].map(rule);
        let read = only(title, "Algorithm 1 投げる手順");
        // 飛び先は、上の罫線のことも、題名の下のこともある。
        for y in [98.0, 116.0] {
            let found = estimate(Some(206.0), y, &texts, &shapes, &read);
            assert_eq!(found, Some(area(206.0, 100.0, 467.0, 299.0)), "{y}");
        }
    }

    /// 本文に挟まれた式。式番号は、本文の右端にそろえてある。
    fn between(formulas: &[Area]) -> Vec<Area> {
        let before = [area(72.0, 70.0, 520.0, 80.0), area(72.0, 85.0, 160.0, 95.0)];
        let after = [
            area(72.0, 176.0, 160.0, 186.0),
            area(82.0, 191.0, 520.0, 201.0),
        ];
        [&before, formulas, &after].concat()
    }

    #[test]
    fn 何行もある式は全部の行と番号を含める() {
        let read = |area: Area| if area.left == 505.0 { "(1)" } else { "a = b" }.to_owned();
        let texts = between(&[
            area(200.0, 108.0, 330.0, 118.0),
            area(215.0, 123.0, 340.0, 133.0),
            area(200.0, 138.0, 350.0, 148.0),
            area(505.0, 138.0, 520.0, 148.0),
            area(203.0, 153.0, 320.0, 163.0),
        ]);
        for y in [104.0, 134.0] {
            let found = estimate(Some(200.0), y, &texts, &[], read);
            assert_eq!(found, Some(area(200.0, 108.0, 520.0, 163.0)), "{y}");
        }
        // 番号が、行と行の間の高さにあるとき。
        let texts = between(&[
            area(200.0, 120.0, 330.0, 130.0),
            area(505.0, 131.0, 520.0, 139.0),
            area(215.0, 140.0, 340.0, 150.0),
        ]);
        let whole = Some(area(200.0, 120.0, 520.0, 150.0));
        assert_eq!(estimate(Some(200.0), 116.0, &texts, &[], read), whole);
        // 分数の横線を、図とみなさない。
        let bars = [
            area(220.0, 124.0, 230.0, 124.8),
            area(230.0, 145.0, 240.0, 145.8),
        ];
        let found = estimate(Some(200.0), 122.0, &texts, &bars, read);
        assert_eq!(found, whole);
    }

    #[test]
    fn 行ごとに番号のある式は1行だけにする() {
        let read = |area: Area| if area.left == 505.0 { "(1)" } else { "a = b" }.to_owned();
        let texts = between(&[
            area(200.0, 120.0, 330.0, 130.0),
            area(505.0, 120.0, 520.0, 130.0),
            area(200.0, 138.0, 340.0, 148.0),
            area(505.0, 138.0, 520.0, 148.0),
        ]);
        let found = estimate(Some(200.0), 116.0, &texts, &[], read);
        assert_eq!(found, Some(area(200.0, 120.0, 520.0, 130.0)));
        let found = estimate(Some(200.0), 134.0, &texts, &[], read);
        assert_eq!(found, Some(area(200.0, 138.0, 520.0, 148.0)));
    }

    #[test]
    fn 題名は番号があるものだけにする() {
        for text in [
            "Figure 3: 結果",
            "Figura 7: Menú",
            "FIG. 2.",
            "図 1.1 見本",
            "Fig. S2",
            "図３",
        ] {
            assert_eq!(caption_kind(text), Some(Caption::Figure), "{text}");
        }
        for text in [
            "Table 4",
            "T ABLE IV",
            "表1",
            "Table A.1",
            "Algorithm 1 手順",
        ] {
            assert_eq!(caption_kind(text), Some(Caption::Table), "{text}");
        }
        for text in [
            "表す。",
            "図のように",
            "figures are",
            "Table of Contents",
            "Tabs are",
        ] {
            assert_eq!(caption_kind(text), None, "{text}");
        }
    }

    #[test]
    fn 改行しない空白を挟んだ題名を見分ける() {
        for text in [
            "Figure\u{00A0}1: 結果",
            "Fig.\u{00A0}3",
            "図\u{00A0}1 見本",
            "図\u{00A0}３",
        ] {
            assert_eq!(caption_kind(text), Some(Caption::Figure), "{text}");
        }
        for text in ["Table\u{00A0}4", "Table\u{00A0}IV", "表\u{00A0}1"] {
            assert_eq!(caption_kind(text), Some(Caption::Table), "{text}");
        }
        for text in [
            "図\u{00A0}に示す",
            "表\u{00A0}す",
            "Figure\u{00A0}shows",
            "Table\u{00A0}of\u{00A0}Contents",
        ] {
            assert_eq!(caption_kind(text), None, "{text}");
        }
    }

    #[test]
    fn 長い脚注は2行目からも含め次の脚注は含めない() {
        let texts = [
            area(82.0, 700.0, 520.0, 708.0),
            area(72.0, 709.5, 520.0, 717.5),
            area(72.0, 719.0, 200.0, 727.0),
            area(82.0, 728.5, 400.0, 736.5),
        ];
        let read = only(texts[0], "8 Please note that");
        let found = estimate(Some(82.0), 698.0, &texts, &[], read);
        assert_eq!(found, Some(area(72.0, 700.0, 520.0, 727.0)));
        // 脚注でなければ、字下げした段落の1行目だけにする。
        let found = estimate(Some(82.0), 698.0, &texts, &[], plain);
        assert_eq!(found, Some(texts[0]));
    }

    #[test]
    fn 見出しの右に並んだ図は選ばない() {
        let texts = [
            area(72.0, 100.0, 252.0, 112.0),
            area(87.0, 122.0, 540.0, 132.0),
        ];
        let shapes = [area(273.0, 100.0, 375.0, 200.0)];
        let found = estimate(Some(72.0), 98.0, &texts, &shapes, plain);
        assert_eq!(found, Some(texts[0]));
    }

    #[test]
    fn 右の段の少し左を指していても左の段の行を選ばない() {
        // ACMの書式で組んだ文献の値。飛び先は、左の段の行末に重なる。
        let texts = [
            area(51.6, 456.0, 293.9, 464.4),
            area(51.6, 502.8, 293.9, 511.5),
            area(308.0, 446.0, 552.0, 454.0),
            area(308.0, 465.0, 552.0, 473.0),
            area(317.0, 475.0, 552.0, 483.0),
            area(308.0, 486.0, 552.0, 494.0),
        ];
        let found = estimate(Some(294.5), 463.3, &texts, &[], plain);
        assert_eq!(found, Some(area(308.0, 465.0, 552.0, 483.0)));
    }

    #[test]
    fn 飛び先が語の右端にあっても次の行を選ばない() {
        let texts = [
            area(72.0, 105.0, 106.0, 114.0),
            area(72.0, 124.0, 400.0, 133.0),
        ];
        let found = estimate(Some(107.0), 96.0, &texts, &[], plain);
        assert_eq!(found, Some(texts[0]));
    }

    #[test]
    fn 長い番号や書体の変わる行でも途中で切れない() {
        // 「2.11.2　右寄せ，左寄せ，センタリング」の値。
        let texts = [
            area(144.4, 375.5, 177.4, 383.3),
            area(192.0, 373.4, 352.2, 384.3),
            area(144.0, 397.8, 500.0, 407.7),
        ];
        let found = estimate(Some(143.7), 373.0, &texts, &[], plain);
        assert_eq!(found, Some(area(144.4, 373.4, 352.2, 384.3)));
        // 脚注の値。語の間が、行をそろえるために広がっている。
        let texts = [
            area(104.7, 730.7, 292.5, 739.5),
            area(299.5, 731.4, 430.9, 739.4),
        ];
        let found = estimate(Some(108.5), 727.5, &texts, &[], plain);
        assert_eq!(found, Some(area(104.7, 730.7, 430.9, 739.5)));
    }

    #[test]
    fn 文字のかたまりが何千もあっても比べる回数は増えすぎない() {
        let part = |index: usize| {
            let (column, row) = ((index % 100) as f32, (index / 100) as f32);
            let (left, top) = (column * 6.0, row * 12.0);
            area(left, top, left + 4.0, top + 10.0)
        };
        let parts: Vec<_> = (0..5000).map(part).collect();
        let parts = parts.into_iter().enumerate().map(|(index, area)| Part {
            area,
            first: index,
            last: index,
        });
        let count = std::cell::Cell::new(0);
        let near = |left: Part, right: Part| {
            count.set(count.get() + 1);
            right.area.left - left.area.right < 3.0
        };
        let lines = join(parts.collect(), near);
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
            area(48.0, 114.0, 300.0, 124.0),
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
            // 左の段の式番号。
            area(288.0, 201.0, 299.0, 211.0),
            // 右の段。
            area(307.0, 101.0, 540.0, 111.0),
            area(307.0, 200.0, 540.0, 210.0),
        ];
        let read = |area: Area| {
            let number = area.top == 201.0;
            (if number { "(1)" } else { "2 方法" }).to_owned()
        };
        let heading = estimate(Some(72.0), 95.0, &texts, &[], read);
        assert_eq!(heading, Some(area(72.0, 100.0, 299.0, 112.0)));
        let number = estimate(Some(288.0), 195.0, &texts, &[], read);
        assert_eq!(number, Some(texts[2]));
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
        let whole = Some(area(380.0, 95.0, 538.0, 118.0));
        assert_eq!(estimate(Some(526.0), 95.0, &texts, &[], read), whole);
        // 式を指していたら、番号も含める。
        assert_eq!(estimate(Some(380.0), 93.0, &texts, &[], read), whole);
    }

    #[test]
    fn 全角かっこで囲まれた式番号も式とまとめて範囲にする() {
        let formula = area(200.0, 95.0, 330.0, 118.0);
        let number = area(490.0, 101.0, 520.0, 111.0);
        let texts = [
            area(72.0, 70.0, 520.0, 80.0),
            formula,
            number,
            area(72.0, 130.0, 520.0, 140.0),
        ];
        let whole = Some(formula.union(number));
        for label in ["（１）", "（４．１）", "（1）", "(１）", "（１)"] {
            let read = only(number, label);
            // 式を指していたら、右端の全角かっこ式番号も含める。
            assert_eq!(
                estimate(Some(200.0), 93.0, &texts, &[], &read),
                whole,
                "{label}"
            );
            // 式番号を指していたら、式も含める。
            assert_eq!(
                estimate(Some(489.0), 95.0, &texts, &[], &read),
                whole,
                "{label}"
            );
        }
        // 何行もある式でも、右端の全角かっこ式番号と全部の行を含める。
        let read = |area: Area| {
            if area.left == 490.0 {
                "（１）"
            } else {
                "a = b"
            }
            .to_owned()
        };
        let multi = between(&[
            area(200.0, 108.0, 330.0, 118.0),
            area(215.0, 123.0, 340.0, 133.0),
            area(200.0, 138.0, 350.0, 148.0),
            area(490.0, 138.0, 520.0, 148.0),
            area(203.0, 153.0, 320.0, 163.0),
        ]);
        let found = estimate(Some(200.0), 104.0, &multi, &[], read);
        assert_eq!(found, Some(area(200.0, 108.0, 520.0, 163.0)));
    }

    #[test]
    fn 数字を含まない全角かっこの注記は式番号とみなさない() {
        let line = area(200.0, 100.0, 350.0, 110.0);
        // `is_short`を通る幅（高さ10に対して幅30）にして、文字の判定を確かめる。
        let note = area(490.0, 100.0, 520.0, 110.0);
        let texts = [
            area(72.0, 70.0, 520.0, 80.0),
            line,
            note,
            area(72.0, 130.0, 520.0, 140.0),
        ];
        for label in ["（注）", "（つづく）", "（あ）", "（）"] {
            let read = only(note, label);
            assert_eq!(
                estimate(Some(200.0), 98.0, &texts, &[], &read),
                Some(line),
                "{label}"
            );
            assert_eq!(
                estimate(Some(490.0), 98.0, &texts, &[], &read),
                Some(note),
                "{label}"
            );
        }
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
    fn 並んだ画像の真ん中の下にある短い題名も含める() {
        // 4枚の画像と、それぞれの下の小さい題名。画像の上端は少しずつ違う。
        let image = |index: usize, top| {
            let left = 72.0 + index as f32 * 116.0;
            area(left, top, left + 105.0, 480.0)
        };
        let shapes = [(0, 330.0), (1, 334.0), (2, 327.0), (3, 332.0)];
        let shapes = shapes.map(|(index, top)| image(index, top));
        let body = area(72.0, 550.0, 524.0, 560.0);
        // 小さい題名は、画像から少し離れていることもある。
        for top in [485.0, 492.0] {
            let part = |image: Area| area(image.left + 20.0, top, image.right - 20.0, top + 10.0);
            let title = area(216.0, top + 21.0, 384.0, top + 31.0);
            let mut texts = shapes.map(part).to_vec();
            texts.extend([title, body]);
            let found = estimate(Some(71.0), 318.0, &texts, &shapes, caption(title));
            assert_eq!(found, Some(area(72.0, 327.0, 525.0, top + 31.0)));
        }

        // 右の画像にだけ題名があるなら、別の図。
        let shapes = [image(0, 330.0), image(1, 330.0)];
        let title = area(195.0, 485.0, 290.0, 495.0);
        let texts = [title, body];
        let found = estimate(Some(71.0), 318.0, &texts, &shapes, caption(title));
        assert_eq!(found, Some(shapes[0]));
    }

    #[test]
    fn 縦に長い図の下にある題名も含める() {
        let title = area(200.0, 720.0, 390.0, 730.0);
        let texts = [title, area(72.0, 750.0, 524.0, 760.0)];
        let shapes = [area(90.0, 80.0, 500.0, 710.0)];
        let found = estimate(Some(71.0), 70.0, &texts, &shapes, caption(title));
        assert_eq!(found, Some(area(90.0, 80.0, 500.0, 730.0)));
    }

    #[test]
    fn ページの一番上の図に見出しと罫線は含めない() {
        let title = area(206.0, 519.0, 389.0, 529.0);
        let header = [
            area(71.0, 44.0, 202.0, 55.0),
            area(451.0, 44.0, 524.0, 55.0),
        ];
        let texts = [header[0], header[1], title, area(71.0, 550.0, 524.0, 560.0)];
        let rule = area(71.0, 57.0, 524.0, 57.4);
        let figure = area(140.0, 72.0, 460.0, 510.0);
        let whole = Some(area(140.0, 72.0, 460.0, 529.0));
        // 図の上端を指すときと、題名を指すとき。
        for y in [62.0, 515.0] {
            let found = estimate(Some(71.0), y, &texts, &[rule, figure], caption(title));
            assert_eq!(found, whole, "{y}");
        }
        // 枠で囲んだ図の、上の線は除かない。すぐ上に名前があっても同じ。
        let sides = [71.0, 523.6].map(|left| area(left, 57.0, left + 0.4, 510.0));
        let shapes = [rule, sides[0], sides[1], figure];
        let found = estimate(Some(71.0), 62.0, &texts, &shapes, caption(title));
        assert_eq!(found, Some(area(71.0, 44.0, 524.0, 529.0)));
    }

    #[test]
    fn 図の中に別の図の番号があっても題名は下の行にする() {
        let title = area(204.0, 410.0, 392.0, 420.0);
        let inner = area(344.0, 183.0, 396.0, 191.0);
        let texts = [inner, title, area(71.0, 440.0, 524.0, 450.0)];
        let shapes = [area(126.0, 142.0, 469.0, 401.0)];
        let read = |line: Area| {
            let own = line == inner || line == title;
            if own { "図14 の処理で" } else { "本文" }.to_owned()
        };
        let found = super::estimate(Some(71.0), 133.0, &texts, &shapes, read);
        let area = shapes[0].union(title);
        let title = Some(title);
        assert_eq!(found, Some(Found { area, title }));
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
    fn 線は隣の段の行の間に着ける() {
        // 左の段に、12ポイントごとに高さ9の行がある。
        let left: Vec<_> = (0..20)
            .map(|row| 100.0 + row as f32 * 12.0)
            .map(|top| area(50.0, top, 290.0, top + 9.0))
            .collect();
        let clear = |y: f32| {
            !left
                .iter()
                .any(|line| (line.top..=line.bottom).contains(&y))
        };
        // 真ん中が行に重なるなら、近い間に着ける。
        let entry = area(310.0, 148.0, 550.0, 181.0);
        let y = gap(entry, &left);
        assert!(clear(y) && (y - 164.5).abs() < 7.0, "{y}");
        // 1行だけの式なら、すぐ上か下の間に着ける。
        let formula = area(310.0, 149.0, 550.0, 156.0);
        let y = gap(formula, &left);
        assert!(clear(y) && (146.0..159.0).contains(&y), "{y}");
        // 横に何もなければ真ん中。横がすべて文字のときも真ん中。
        assert_eq!(gap(entry, &[]), 164.5);
        assert_eq!(gap(entry, &[area(50.0, 0.0, 290.0, 700.0)]), 164.5);
    }

    #[test]
    fn 近くに何もなければ推定しない() {
        let texts = [area(72.0, 500.0, 520.0, 510.0)];
        assert_eq!(estimate(Some(72.0), 100.0, &texts, &[], plain), None);
        assert_eq!(estimate(None, 100.0, &[], &[], plain), None);
    }
}
