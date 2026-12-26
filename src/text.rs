//! ページの文字の並び。選んだ範囲を決め、コピーする文章に直す。
//!
//! 座標はポイントで、ページの左上を原点とし、下へ向かって増える。文字はPDFに書かれた順に並べる。
//! LaTeXなどの2段組では段ごとに書かれているので、選んだ段だけが続いた範囲になる。

use std::ops::Range;

use crate::target::Area;

/// PDFiumが、行末で語を分けたハイフンの代わりに返す文字。
const HYPHEN: char = '\u{2}';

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
        for glyph in raw {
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
        let mut copied = String::new();
        let mut last = None;
        for (index, part) in self.parts(range) {
            let glyphs = self.glyphs[part].iter().map(|glyph| glyph.char);
            // 文字に直せなかったものを除く。
            let line: String = glyphs.filter(|c| *c == HYPHEN || !c.is_control()).collect();
            if let Some(last) = last {
                copied.truncate(copied.trim_end_matches(' ').len());
                self.join(&mut copied, last, index, line.trim_start_matches(' '));
            } else {
                copied += &line;
            }
            last = Some(index);
        }
        copied.replace(HYPHEN, "-")
    }

    /// `last`行までの文章に、次の行`line`をつなぐ。
    fn join(&self, copied: &mut String, last: usize, index: usize, line: &str) {
        if self.breaks(last, index) {
            copied.push('\n');
        } else if copied.ends_with(HYPHEN) {
            let word = copied.split([' ', '\n']).next_back().unwrap_or("");
            // `state-of-the-art`のような語なら、元からあったハイフンとみなす。
            let split = !word.contains('-') && line.starts_with(char::is_lowercase);
            if split {
                copied.pop();
            }
        } else {
            let dense = |c: Option<char>| c.is_none_or(is_dense);
            if !dense(copied.chars().next_back()) && !dense(line.chars().next()) {
                copied.push(' ');
            }
        }
        *copied += line;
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

    #[test]
    fn 文字のないページでも落ちない() {
        let text = PageText::new([]);
        assert_eq!(text.caret(10.0, 10.0), 0);
        assert!(text.word(10.0, 10.0).is_empty() && text.line(10.0, 10.0).is_empty());
        assert_eq!(text.copy(0..usize::MAX), "");
    }
}
