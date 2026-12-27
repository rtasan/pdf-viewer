//! ページの文字の並び。選んだ範囲を決め、コピーする文章に直す。
//!
//! 座標はポイントで、ページの左上を原点とし、下へ向かって増える。文字はPDFに書かれた順に並べる。
//! LaTeXなどの2段組では段ごとに書かれているので、選んだ段だけが続いた範囲になる。

use std::ops::Range;

use crate::{
    origins::{self, Label},
    target::{Area, gap},
};

/// PDFiumが、行末で語を分けたハイフンの代わりに返す文字。
const HYPHEN: char = '\u{2}';

/// 大きなかっこや根号を組み立てる、縦に並んだ部品か。1つずつでは意味がない。
fn is_piece(char: char) -> bool {
    ('\u{F8E5}'..='\u{F8FE}').contains(&char)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub char: char,
    pub area: Area,
    /// PDFにはなく、PDFiumが補った空白や改行か。
    pub generated: bool,
}

#[derive(Debug)]
struct Line {
    glyphs: Range<usize>,
    area: Area,
    /// 文字の高さの中央値。数式の大きな記号などに左右されない。
    height: f32,
}

/// 縦に続いた行のまとまり。段や段落にあたる。
#[derive(Debug)]
struct Block {
    lines: Range<usize>,
    area: Area,
    /// 行の間隔の中央値。
    gap: f32,
}

#[derive(Debug, Default)]
pub struct PageText {
    glyphs: Vec<Glyph>,
    lines: Vec<Line>,
    blocks: Vec<Block>,
}

/// 点から範囲までの、横と縦の距離。中なら0。
/// 印の付いた所に出入りする線を、文字に重ねずに通す高さ。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Track {
    /// 印のある段の、行の間の高さ。
    pub y: f32,
    /// 途中で隣の段を通るなら、その段の端と、行の間の高さ。
    pub lane: Option<(f32, f32)>,
}

fn apart(area: Area, x: f32, y: f32) -> (f32, f32) {
    let outside = |from: f32, to: f32, at: f32| (from - at).max(at - to).max(0.0);
    (
        outside(area.left, area.right, x),
        outside(area.top, area.bottom, y),
    )
}

/// 縦に半分以上重なっているか。添字と本文も同じ行とみなす。
fn same_row(a: Area, b: Area) -> bool {
    a.overlap(b) >= a.height().min(b.height()) * 0.5
}

/// 中央値。空なら0。
fn median(values: impl Iterator<Item = f32>) -> f32 {
    let mut values: Vec<_> = values.collect();
    values.sort_by(f32::total_cmp);
    values.get(values.len() / 2).copied().unwrap_or(0.0)
}

impl PageText {
    pub fn new(raw: impl IntoIterator<Item = Glyph>) -> Self {
        let mut text = Self::default();
        let mut broken = false;
        for glyph in raw.into_iter().filter(|glyph| !is_piece(glyph.char)) {
            if matches!(glyph.char, '\r' | '\n') {
                broken = true;
            } else if glyph.generated {
                // 補われた空白には大きさがないので、行の右端に置く。
                text.push_space();
            } else {
                text.push(glyph, std::mem::take(&mut broken));
            }
        }
        text.group();
        text
    }

    fn push_space(&mut self) {
        let Some(line) = self.lines.last_mut() else {
            return;
        };
        let left = line.area.right;
        self.glyphs.push(Glyph {
            char: ' ',
            area: Area { left, ..line.area },
            generated: true,
        });
        line.glyphs.end += 1;
    }

    fn push(&mut self, glyph: Glyph, broken: bool) {
        let (area, height) = (glyph.area, glyph.area.height());
        let gap = self.lines.last().and_then(|line| {
            let gap = area.left - line.area.right;
            let near = -height < gap && gap < height * 2.0;
            (near && same_row(line.area, area)).then_some(gap)
        });
        match gap {
            // 上付きの文字などでPDFiumが改行しても、1行として扱う。
            Some(gap) if broken && gap > height.min(8.0) * 0.15 => self.push_space(),
            Some(_) => {}
            None => {
                let start = self.glyphs.len();
                self.lines.push(Line {
                    glyphs: start..start,
                    area,
                    height,
                });
            }
        }
        let line = self.lines.last_mut().expect("今作った");
        line.area = line.area.union(area);
        line.glyphs.end += 1;
        self.glyphs.push(glyph);
    }

    /// 行を、縦に続いたまとまりに分ける。
    fn group(&mut self) {
        for line in &mut self.lines {
            let glyphs = self.glyphs[line.glyphs.clone()].iter();
            line.height = median(glyphs.map(|glyph| glyph.area.height()));
        }
        for (index, line) in self.lines.iter().enumerate() {
            let area = line.area;
            let follows = index.checked_sub(1).is_some_and(|last| {
                let last = self.lines[last].area;
                let gap = area.top - last.bottom;
                let height = area.height().min(last.height());
                !same_row(last, area) && area.top > last.top && gap < height * 1.8
            });
            match self.blocks.last_mut() {
                Some(block) if follows && block.area.beside(area) > 0.0 => {
                    block.lines.end += 1;
                    block.area = block.area.union(area);
                }
                _ => self.blocks.push(Block {
                    lines: index..index + 1,
                    area,
                    gap: 0.0,
                }),
            }
        }
        for block in &mut self.blocks {
            let lines = &self.lines[block.lines.clone()];
            let gap = |pair: &[Line]| pair[1].area.top - pair[0].area.bottom;
            block.gap = median(lines.windows(2).map(gap));
        }
    }

    /// 点に一番近い行。先に段を選ぶので、短い行の右の余白でも隣の段に移らない。
    fn line_at(&self, x: f32, y: f32) -> Option<&Line> {
        let far = |area: Area| {
            let (across, down) = apart(area, x, y);
            across.hypot(down)
        };
        let nearest = |block: &Block| {
            let lines = self.lines[block.lines.clone()].iter();
            let nearest = lines.map(|line| far(line.area)).min_by(f32::total_cmp);
            (far(block.area), nearest.unwrap_or(f32::MAX))
        };
        let order = |a: (f32, f32), b: (f32, f32)| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1));
        let blocks = self.blocks.iter().map(|block| (block, nearest(block)));
        let (block, _) = blocks.min_by(|a, b| order(a.1, b.1))?;
        // まとまりの中では、横に離れていても同じ高さの行を選ぶ。
        let height_first = |line: &Line| {
            let (across, down) = apart(line.area, x, y);
            (down, across)
        };
        let lines = self.lines[block.lines.clone()].iter();
        lines.min_by(|a, b| order(height_first(a), height_first(b)))
    }

    /// 点に一番近い、文字と文字の間。
    pub fn caret(&self, x: f32, y: f32) -> usize {
        let Some(line) = self.line_at(x, y) else {
            return 0;
        };
        let glyphs = &self.glyphs[line.glyphs.clone()];
        let after = |glyph: &Glyph| (glyph.area.left + glyph.area.right) / 2.0 > x;
        line.glyphs.start + glyphs.iter().position(after).unwrap_or(glyphs.len())
    }

    /// 点に一番近い行の範囲。
    pub fn line(&self, x: f32, y: f32) -> Range<usize> {
        self.line_at(x, y).map_or(0..0, |line| line.glyphs.clone())
    }

    /// 点に一番近い単語の範囲。日本語は、同じ種類の文字が続く間を1語とみなす。
    pub fn word(&self, x: f32, y: f32) -> Range<usize> {
        let Some(line) = self.line_at(x, y) else {
            return 0..0;
        };
        let glyphs = &self.glyphs[line.glyphs.clone()];
        let right_of = |glyph: &Glyph| glyph.area.right > x;
        let at = glyphs.iter().position(right_of).unwrap_or(glyphs.len() - 1);
        let kind = Kind::of(glyphs[at].char);
        if kind == Kind::Other {
            return line.glyphs.start + at..line.glyphs.start + at + 1;
        }
        let differs = |glyph: &Glyph| Kind::of(glyph.char) != kind;
        let start = glyphs[..at].iter().rposition(differs).map_or(0, |i| i + 1);
        let end = glyphs[at..].iter().position(differs);
        let end = end.map_or(glyphs.len(), |length| at + length);
        line.glyphs.start + start..line.glyphs.start + end
    }

    /// 図、表、式、文献の番号。
    pub fn labels(&self) -> Vec<Label> {
        let of = |line: &Line| {
            let glyphs = &self.glyphs[line.glyphs.clone()];
            let chars: Vec<_> = glyphs.iter().map(|glyph| glyph.char).collect();
            let label = |(own, equation): (Range<usize>, bool)| {
                let start = line.glyphs.start;
                let range = (start + own.start, start + own.end);
                let areas = glyphs[own].iter().map(|glyph| glyph.area);
                let area = areas.reduce(Area::union)?;
                Some(Label {
                    area,
                    equation,
                    glyphs: range,
                })
            };
            origins::labels(&chars)
                .filter_map(label)
                .collect::<Vec<_>>()
        };
        self.lines.iter().flat_map(of).collect()
    }

    /// 文字の上か。カーソルの形を変えるのに使う。
    pub fn covers(&self, x: f32, y: f32) -> bool {
        self.lines.iter().any(|line| line.area.contains(x, y))
    }

    /// `range`が通る行と、その行の中の範囲。
    fn parts(&self, range: Range<usize>) -> impl Iterator<Item = (usize, Range<usize>)> {
        let lines = self.lines.iter().enumerate();
        lines.filter_map(move |(index, line)| {
            let start = line.glyphs.start.max(range.start);
            let end = line.glyphs.end.min(range.end);
            (start < end).then_some((index, start..end))
        })
    }

    /// 文字のある範囲の、左端と右端。
    pub fn sides(&self) -> Option<(f32, f32)> {
        let lines = self.lines.iter().map(|line| line.area);
        let whole = lines.reduce(Area::union)?;
        Some((whole.left, whole.right))
    }

    /// 行の中の`mark`から、すぐ下の行との間を、右か左へ進む線の高さ。
    pub fn track(&self, mark: Area, right: bool) -> Option<Track> {
        /// 隣の段で、線を上下にずらしてよい幅。
        const SHIFT: f32 = 4.0;
        let (x, y) = (
            mark.left.midpoint(mark.right),
            mark.top.midpoint(mark.bottom),
        );
        let lines = || self.lines.iter().map(|line| line.area);
        let own = lines().find(|line| line.contains(x, y))?;
        // 線の通る側にある、すぐ下の行。離れていれば、行のすぐ下を通る。
        let below = lines().filter(|line| {
            let ahead = if right {
                line.right > mark.right
            } else {
                line.left < mark.left
            };
            let near = line.top - own.bottom < own.height() * 0.5;
            ahead && near && line.top > y && line.beside(own) > 0.0
        });
        let below = below.map(|line| line.top).min_by(f32::total_cmp);
        let height = own.bottom.midpoint(below.unwrap_or(own.bottom + SHIFT));

        let near = Area {
            top: height - SHIFT,
            bottom: height + SHIFT,
            ..own
        };
        let aside = lines().filter(|line| {
            let beyond = if right {
                line.left >= own.right
            } else {
                line.right <= own.left
            };
            beyond && near.overlap(*line) > -SHIFT
        });
        let aside: Vec<_> = aside.collect();
        let edge = if right {
            aside.iter().map(|line| line.left).min_by(f32::total_cmp)
        } else {
            aside.iter().map(|line| line.right).max_by(f32::total_cmp)
        };
        Some(Track {
            y: height,
            lane: edge.map(|x| (x, gap(near, &aside))),
        })
    }

    /// `range`を塗る範囲。1行に1つ。
    pub fn areas(&self, range: Range<usize>) -> impl Iterator<Item = Area> {
        self.parts(range).map(|(line, part)| {
            let glyphs = self.glyphs[part].iter().map(|glyph| glyph.area);
            let across = glyphs.reduce(Area::union).expect("空ではない");
            let line = self.lines[line].area;
            Area {
                top: line.top,
                bottom: line.bottom,
                ..across
            }
        })
    }

    /// `range`の文章。段落の途中の改行は、日本語ならつなぎ、英語なら空白にする。
    pub fn copy(&self, range: Range<usize>) -> String {
        self.flow(range).into_iter().map(|(_, c)| c).collect()
    }

    /// ページ全体を、検索で比べる形に直したもの。
    pub fn plain(&self) -> Plain {
        fold(self.flow(0..self.glyphs.len()))
    }

    /// `query`（`fold`で直したもの）が見つかった所の、文字の番号の範囲。
    pub fn find(&self, query: &str) -> Vec<Range<usize>> {
        let plain = self.plain();
        let starts = &plain.starts;
        let found = plain.text.match_indices(query).map(|(start, found)| {
            let first = starts.partition_point(|at| at.0 <= start) - 1;
            let last = starts.partition_point(|at| at.0 < start + found.len()) - 1;
            starts[first].1..starts[last].1 + 1
        });
        found.collect()
    }

    /// `range`の文章の、文字の番号と文字。行はつないである。
    fn flow(&self, range: Range<usize>) -> Vec<(usize, char)> {
        let mut flow: Vec<(usize, char)> = Vec::new();
        let mut last = None;
        for (index, part) in self.parts(range) {
            let glyphs = part.map(|at| (at, self.glyphs[at].char));
            // 文字に直せなかったものを除く。
            let line = glyphs.filter(|(_, c)| *c == HYPHEN || !c.is_control());
            if let Some(last) = last {
                while flow.last().is_some_and(|(_, c)| *c == ' ') {
                    flow.pop();
                }
                let mut line = line.skip_while(|(_, c)| *c == ' ').peekable();
                self.join(&mut flow, last, index, line.peek().map(|(_, c)| *c));
                flow.extend(line);
            } else {
                flow.extend(line);
            }
            last = Some(index);
        }
        let hyphens = flow.iter_mut().filter(|(_, c)| *c == HYPHEN);
        hyphens.for_each(|(_, c)| *c = '-');
        flow
    }

    /// `last`行までの文章に、`first`で始まる次の行をつなぐ準備をする。
    fn join(&self, flow: &mut Vec<(usize, char)>, last: usize, next: usize, first: Option<char>) {
        let Some(&(at, end)) = flow.last() else {
            return;
        };
        if self.breaks(last, next) {
            flow.push((at, '\n'));
        } else if end == HYPHEN {
            let word = flow.iter().rev().map(|(_, c)| *c);
            let mut word = word.take_while(|c| !c.is_whitespace());
            // `state-of-the-art`のような語なら、元からあったハイフンとみなす。
            if !word.any(|c| c == '-') && first.is_some_and(char::is_lowercase) {
                flow.pop();
            }
        } else if !is_dense(end) && first.is_some_and(|first| !is_dense(first)) {
            flow.push((at, ' '));
        }
    }

    /// `last`行と`next`行の間で、段落などが変わるか。
    fn breaks(&self, last: usize, next: usize) -> bool {
        let (above, below) = (self.lines[last].area, self.lines[next].area);
        if same_row(above, below) && below.left >= above.right {
            // 表の隣の列など。
            return false;
        }
        let holds = |block: &&Block| block.lines.contains(&last) && block.lines.contains(&next);
        let Some(block) = self.blocks.iter().find(holds) else {
            return true;
        };
        let sizes = (self.lines[last].height, self.lines[next].height);
        let height = sizes.0.min(sizes.1);
        // 見出しと本文など。
        let resized = sizes.0.max(sizes.1) > height * 1.15;
        // 次の行の最初の語が入る余裕があるのに改行していれば、段落の終わり。
        let room = block.area.right - above.right;
        let short = room > self.first_word(next) + height * 2.0;
        let spaced = below.top - above.bottom > block.gap + height * 0.5;
        // 下げた行の次が戻っていれば、段落の始まり。戻らなければ、箇条書きの続き。
        let indented = |a: Area, b: Area| b.left > a.left + height * 0.8;
        let after = self.lines[block.lines.clone()].get(next + 1 - block.lines.start);
        let starts = indented(above, below)
            && after.is_some_and(|after| indented(after.area, below))
            && !self.is_item(last, below.left);
        // 箇条書きや文献の、次の項目。
        let item = indented(below, above) && self.is_item(next, above.left);
        resized || short || spaced || starts || item
    }

    /// 行の最初の語の幅。日本語なら1文字分。
    fn first_word(&self, line: usize) -> f32 {
        let line = &self.lines[line];
        let glyphs = &self.glyphs[line.glyphs.clone()];
        let ends = |glyph: &Glyph| glyph.char.is_whitespace() || is_dense(glyph.char);
        let end = glyphs.iter().position(ends).unwrap_or(glyphs.len());
        let last = &glyphs[end.max(1) - 1];
        last.area.right - line.area.left
    }

    /// 印や番号で始まり、続きの行が`left`にそろう箇条書きか。
    fn is_item(&self, line: usize, left: f32) -> bool {
        let glyphs = &self.glyphs[self.lines[line].glyphs.clone()];
        let marked = !glyphs[0].char.is_alphabetic();
        let aligned = |glyph: &Glyph| (glyph.area.left - left).abs() < 1.0;
        marked && glyphs.iter().any(aligned)
    }
}

/// 検索で比べる形に直した文章。
#[derive(Debug, Default)]
pub struct Plain {
    pub text: String,
    /// `text`の各文字の、先頭のバイトの位置と、元の文字の番号。
    starts: Vec<(usize, usize)>,
}

/// 大文字と小文字、全角と半角、記号の形、空白の数の違いをなくす。
///
/// 日本語の隣の空白は除く。和文と英文の間の空白は、PDFによって有無が違うため。
pub fn fold(flow: impl IntoIterator<Item = (usize, char)>) -> Plain {
    let mut plain = Plain::default();
    let mut last = None;
    let mut spaced = false;
    for (at, c) in flow {
        if c.is_whitespace() {
            spaced = true;
            continue;
        }
        let c = unify(c);
        let apart = std::mem::take(&mut spaced) && !is_dense(c);
        if apart && last.is_some_and(|last| !is_dense(last)) {
            plain.starts.push((plain.text.len(), at));
            plain.text.push(' ');
        }
        for c in c.to_lowercase() {
            plain.starts.push((plain.text.len(), at));
            plain.text.push(c);
        }
        last = Some(c);
    }
    plain
}

/// 部首の記号（U+2F00から順に）と、同じ形の漢字。
const RADICALS: &str = "\
    一丨丶丿乙亅二亠人儿入八冂冖冫几凵刀力勹匕匚匸十卜卩厂厶又口囗土士夂夊夕\
    大女子宀寸小尢尸屮山巛工己巾干幺广廴廾弋弓彐彡彳心戈戸手支攴文斗斤方无日\
    曰月木欠止歹殳毋比毛氏气水火爪父爻爿片牙牛犬玄玉瓜瓦甘生用田疋疒癶白皮皿\
    目矛矢石示禸禾穴立竹米糸缶网羊羽老而耒耳聿肉臣自至臼舌舛舟艮色艸虍虫血行\
    衣襾見角言谷豆豕豸貝赤走足身車辛辰辵邑酉釆里金長門阜隶隹雨靑非面革韋韭音\
    頁風飛食首香馬骨高髟鬥鬯鬲鬼魚鳥鹵鹿麥麻黃黍黒黹黽鼎鼓鼠鼻齊齒龍龜龠";

/// 部首の記号を、同じ形の漢字に直す。
///
/// フォントによっては、「文」が部首の「⽂」（U+2F42）としてPDFに入っていて、別の字とみなされる。
/// 対応は、Windowsの日本語フォントで同じ字形を使うものに合わせた。Unicodeの標準の対応とは、
/// 「戸」と「黒」だけが違う（旧字体の「戶」と「黑」になっている）。
pub fn kanji(c: char) -> char {
    match c {
        '\u{2F00}'..='\u{2FD5}' => {
            let index = c as usize - 0x2F00;
            RADICALS.chars().nth(index).unwrap_or(c)
        }
        '\u{2E92}' => '巳',
        '\u{2E9F}' => '母',
        '\u{2EA0}' => '民',
        '\u{2EC1}' => '虎',
        '\u{2EC4}' => '西',
        '\u{2ED1}' => '長',
        '\u{2ED8}' => '青',
        '\u{2EE4}' => '鬼',
        '\u{2EE8}' => '麦',
        '\u{2EE9}' => '黄',
        '\u{2EEB}' => '斉',
        '\u{2EED}' => '歯',
        '\u{2EEF}' => '竜',
        '\u{2EF2}' => '亀',
        _ => c,
    }
}

/// 全角の英数字と記号を半角に、いろいろなハイフンと引用符を1つの形にそろえる。
fn unify(c: char) -> char {
    match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        '\u{2018}' | '\u{2019}' => '\'',
        '\u{201C}' | '\u{201D}' => '"',
        '\u{2E80}'..='\u{2FD5}' => kanji(c),
        _ => c,
    }
}

/// 単語の区切りを決める、文字の種類。
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Space,
    Hiragana,
    Katakana,
    Kanji,
    Word,
    Other,
}

impl Kind {
    fn of(c: char) -> Self {
        match c {
            _ if c.is_whitespace() => Self::Space,
            '\u{3041}'..='\u{309F}' => Self::Hiragana,
            '\u{30A1}'..='\u{30FA}' | '\u{30FC}'..='\u{30FF}' => Self::Katakana,
            '々' | '\u{3400}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' => Self::Kanji,
            '\u{20000}'..='\u{3FFFF}' => Self::Kanji,
            _ if c.is_alphanumeric() || c == '_' => Self::Word,
            _ => Self::Other,
        }
    }
}

/// 行をつなぐときに空白を入れない、日本語や中国語の文字か。句読点と全角の記号も含む。
fn is_dense(c: char) -> bool {
    matches!(Kind::of(c), Kind::Hiragana | Kind::Katakana | Kind::Kanji)
        || matches!(c, '\u{3000}'..='\u{303F}' | '\u{30FB}' | '\u{FF00}'..='\u{FFEF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 幅5、高さ9の文字を並べる。改行は`\n`で、次の行は12下。行の頭の`>`は1文字分の字下げ。
    fn column(left: f32, top: f32, text: &str) -> Vec<Glyph> {
        let mut glyphs = Vec::new();
        for (row, line) in text.lines().enumerate() {
            let indent = line.len() - line.trim_start_matches('>').len();
            let (left, top) = (left + indent as f32 * 10.0, top + row as f32 * 12.0);
            for (index, char) in line.trim_start_matches('>').chars().enumerate() {
                let left = left + index as f32 * 5.0;
                let area = Area {
                    left,
                    top,
                    right: left + 5.0,
                    bottom: top + 9.0,
                };
                glyphs.push(Glyph {
                    char,
                    area,
                    generated: false,
                });
            }
            let end = glyphs.last().copied();
            glyphs.extend(end.map(|end| Glyph {
                char: '\n',
                generated: true,
                ..end
            }));
        }
        glyphs
    }

    fn copy(text: &PageText, from: (f32, f32), to: (f32, f32)) -> String {
        text.copy(text.caret(from.0, from.1)..text.caret(to.0, to.1))
    }

    fn whole(lines: &str) -> String {
        PageText::new(column(0.0, 0.0, lines)).copy(0..usize::MAX)
    }

    #[test]
    fn 段の中で選ぶと隣の段は入らない() {
        let left = column(0.0, 0.0, "left one a\nleft two a\nleft b\nleft four");
        let right = column(70.0, 0.0, "right one\nright two\nright 3\nright four");
        let text = PageText::new([left, right].concat());
        assert_eq!(copy(&text, (24.0, 5.0), (19.0, 17.0)), "one a left");
        // 短い行の右の余白まで動かしても、その行の終わりまで。
        assert_eq!(copy(&text, (0.0, 17.0), (58.0, 29.0)), "left two a left b");
        assert_eq!(
            copy(&text, (70.0, 5.0), (200.0, 17.0)),
            "right one right two"
        );
        // 塗るのも、選んだ段の行だけ。
        let areas: Vec<_> = text
            .areas(text.caret(24.0, 5.0)..text.caret(19.0, 17.0))
            .collect();
        let sides: Vec<_> = areas.iter().map(|area| (area.left, area.right)).collect();
        assert_eq!(sides, [(25.0, 50.0), (0.0, 20.0)]);
    }

    #[test]
    fn 全幅の見出しの下の2段でも段を取り違えない() {
        let title = column(0.0, 0.0, "a wide title over two columns");
        let left = column(0.0, 12.0, "left one a\nleft two a");
        let right = column(70.0, 18.0, "right one\nright two");
        let text = PageText::new([title, left, right].concat());
        // 右の段の行の間で、左の段の行と同じ高さ。
        assert_eq!(text.copy(text.line(80.0, 28.0)), "right one");
        assert_eq!(text.copy(text.line(20.0, 28.0)), "left two a");
    }

    #[test]
    fn 行の途中の改行は日本語ならつなぎ英語なら空白にする() {
        assert_eq!(
            whole("漢字とかな、\n次の行である"),
            "漢字とかな、次の行である"
        );
        assert_eq!(whole("some words\nand others"), "some words and others");
        assert_eq!(
            whole("ここにはPDF\nという文字列"),
            "ここにはPDFという文字列"
        );
    }

    #[test]
    fn 行末で分けた語は元に戻す() {
        assert_eq!(whole("a repre\u{2}\nsentation"), "a representation");
        assert_eq!(whole("of-the\u{2}\nart word"), "of-the-art word");
        assert_eq!(whole("the X\u{2}\nRay image"), "the X-Ray image");
    }

    #[test]
    fn 段落の変わり目は改行のまま残す() {
        assert_eq!(
            whole("a line of text\nend.\nnext paragraph"),
            "a line of text end.\nnext paragraph"
        );
        assert_eq!(
            whole("full line end.\n>new paragraph\ncontinues here"),
            "full line end.\nnew paragraph continues here"
        );
        // 箇条書きの続きの行の字下げは、段落の始まりではない。
        let items = "* item first\n>line of it\n* item other";
        assert_eq!(whole(items), "* item first line of it\n* item other");
        assert_eq!(
            whole("* item first li\n>ne of it goes\n>on and on it"),
            "* item first li ne of it goes on and on it"
        );
    }

    #[test]
    fn 文字の大きさが違う見出しはつながない() {
        let body = column(0.0, 0.0, "full line of text");
        let mut head = column(0.0, 14.0, "next heading text");
        head.iter_mut().for_each(|glyph| glyph.area.bottom += 3.0);
        let text = PageText::new([body, head].concat());
        assert_eq!(
            text.copy(0..usize::MAX),
            "full line of text\nnext heading text"
        );
    }

    #[test]
    fn 上付きの文字は同じ行に入る() {
        let mut glyphs = column(0.0, 0.0, "x");
        let small = |char, left, top| Glyph {
            char,
            area: Area {
                left,
                top,
                right: left + 3.0,
                bottom: top + 6.0,
            },
            generated: false,
        };
        glyphs.push(small('2', 5.0, -2.0));
        glyphs.push(small('i', 5.0, 5.0));
        glyphs.push(small('\n', 8.0, 5.0));
        glyphs.extend(column(10.0, 0.0, "+y"));
        let text = PageText::new(glyphs);
        assert_eq!(text.lines.len(), 1);
        assert_eq!(text.copy(0..usize::MAX), "x2i +y");
    }

    #[test]
    fn 大きなかっこの部品は行として数えない() {
        // 3行の式の左に、縦に5つの部品でできたかっこがある。
        let pieces = "\u{F8F1}\u{F8F4}\u{F8F2}\u{F8F4}\u{F8F3}".chars();
        let piece = |(row, char)| {
            let top = row as f32 * 7.0;
            Glyph {
                char,
                area: Area {
                    left: 0.0,
                    top,
                    right: 2.0,
                    bottom: top + 6.0,
                },
                generated: false,
            }
        };
        let rows = "x = 1\ny = 2\nz = 3";
        let mut glyphs: Vec<_> = pieces.enumerate().map(piece).collect();
        glyphs.extend(column(10.0, 0.0, rows));
        let text = PageText::new(glyphs);
        assert_eq!(text.copy(0..usize::MAX), whole(rows));
    }

    #[test]
    fn 線は隣の段の行の間を通る() {
        // 右の段は、左の段より5ポイント下にずれている。
        let left = column(0.0, 0.0, "left one [2]\nleft two\nleft three");
        let right = column(100.0, 5.0, "right one\nright two\nright three");
        let text = PageText::new([left, right].concat());
        let link = |left: f32, top: f32| Area {
            left,
            top,
            right: left + 5.0,
            bottom: top + 9.0,
        };
        // 1行目と2行目の下。右の段の行は、5から14、17から26、29から38にある。
        let (x, y) = text.track(link(50.0, 0.0), true).unwrap().lane.unwrap();
        assert_eq!(x, 100.0);
        assert!(y <= 5.0 || (14.0..=17.0).contains(&y), "{y}");
        let (_, y) = text.track(link(10.0, 12.0), true).unwrap().lane.unwrap();
        assert!(
            (14.0..=17.0).contains(&y) || (26.0..=29.0).contains(&y),
            "{y}"
        );
        // 右に段がなければ、ずらさない。
        assert_eq!(text.track(link(110.0, 5.0), true).unwrap().lane, None);
    }

    #[test]
    fn 単語と行を選べる() {
        let text = PageText::new(column(0.0, 0.0, "the word, 漢字とカナ"));
        let word = |x| text.copy(text.word(x, 5.0));
        assert_eq!(word(22.0), "word");
        assert_eq!(word(42.0), ",");
        assert_eq!(word(52.0), "漢字");
        assert_eq!(word(62.0), "と");
        assert_eq!(word(67.0), "カナ");
        assert_eq!(text.copy(text.line(500.0, 5.0)), "the word, 漢字とカナ");
    }

    /// `lines`の中で`query`が見つかった所の文章。
    fn find(lines: &str, query: &str) -> Vec<String> {
        let text = PageText::new(column(0.0, 0.0, lines));
        let query = fold(query.chars().map(|c| (0, c))).text;
        let found = text.find(&query).into_iter();
        found.map(|range| text.copy(range)).collect()
    }

    #[test]
    fn 行をまたぐ言葉が見つかる() {
        assert_eq!(find("ここで改\n行される", "改行"), ["改行"]);
        assert_eq!(find("some long\nword here", "long word"), ["long word"]);
        let split = "a repre\u{2}\nsentation";
        assert_eq!(find(split, "representation"), ["representation"]);
        // 塗る範囲は、行ごとに分かれる。
        let text = PageText::new(column(0.0, 0.0, "ここで改\n行される"));
        let range = text.find("改行").remove(0);
        let sides: Vec<_> = text.areas(range).map(|a| (a.left, a.top)).collect();
        assert_eq!(sides, [(15.0, 0.0), (0.0, 12.0)]);
    }

    #[test]
    fn 大文字と全角と空白の違いを気にせずに見つける() {
        assert_eq!(find("The THE the", "the"), ["The", "THE", "the"]);
        assert_eq!(find("ＡＢＣと１２", "abcと12"), ["ＡＢＣと１２"]);
        assert_eq!(find("図 7 を見る", "図7を"), ["図 7 を"]);
        assert_eq!(find("図7を見る", "図 7"), ["図7"]);
        assert_eq!(find("don\u{2019}t stop", "don't"), ["don\u{2019}t"]);
        // 英語の空白は区別する。
        assert_eq!(find("then umber", "number"), [""; 0]);
        assert_eq!(find("a  b", " a b "), ["a  b"]);
        assert_eq!(find("aaaa", "aa").len(), 2);
    }

    #[test]
    fn 部首の記号は番号の順に漢字と対応する() {
        assert_eq!(RADICALS.chars().count(), 0x2FD6 - 0x2F00);
        assert!(RADICALS.chars().all(|c| Kind::of(c) == Kind::Kanji));
        let pairs = [
            (0x2F00, '一'),
            (0x2F64, '用'),
            (0x2FD5, '龠'),
            (0x2EA0, '民'),
        ];
        assert!(
            pairs
                .iter()
                .all(|(code, to)| kanji(char::from_u32(*code).unwrap()) == *to)
        );
        // 部首の記号を貼って探しても見つかる。
        assert_eq!(find("文字を使う", "\u{2F42}字"), ["文字"]);
    }

    #[test]
    fn 文字のないページでも落ちない() {
        let text = PageText::new([]);
        assert_eq!(text.caret(10.0, 10.0), 0);
        assert!(text.plain().text.is_empty() && text.find("a").is_empty());
        assert!(text.word(10.0, 10.0).is_empty() && text.line(10.0, 10.0).is_empty());
        assert_eq!(text.copy(0..usize::MAX), "");
    }

    #[test]
    fn 参照に着く線は行の文字と隣の段の文字に重ならない() {
        let rows = "aaaaaaaaaaaaaaaaaaaa\n".repeat(4);
        // 右の段は、左の段と行の高さが4ずれている。
        let mut glyphs = column(0.0, 0.0, &rows);
        glyphs.extend(column(130.0, 4.0, &rows));
        let text = PageText::new(glyphs);
        // 右の段の2行目の、途中の1文字。
        let mark = Area {
            left: 180.0,
            top: 16.0,
            right: 185.0,
            bottom: 25.0,
        };
        let track = text.track(mark, false).unwrap();
        let clear = |y: f32, first: f32| {
            let row = |row: f32| first + row * 12.0..=first + row * 12.0 + 9.0;
            [0.0, 1.0, 2.0, 3.0].iter().all(|at| !row(*at).contains(&y))
        };
        assert!(clear(track.y, 4.0), "{track:?}");
        assert!((25.0..28.0).contains(&track.y), "{track:?}");
        let (x, y) = track.lane.unwrap();
        assert!(x == 100.0 && clear(y, 0.0), "{track:?}");
        // 最後の行なら、そのすぐ下を通る。
        let last = Area {
            top: 40.0,
            bottom: 49.0,
            ..mark
        };
        let track = text.track(last, false).unwrap();
        assert!((49.0..52.0).contains(&track.y), "{track:?}");
    }
}
