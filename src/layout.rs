//! ページの縦並び。にじまないように、すべて物理ピクセルの整数で計算する。

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::pdfium::PageSize;

pub const GAP: usize = 12;
/// 縦長ページの高さと幅の比の上限。壊れた値でもレイアウトと描画の整数に収まるようにする。
pub const MAX_ASPECT: f64 = 100_000.0;

/// 大きさを変えても動かない、文書の中の場所。`part`はページの上端が0、下端が1。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    pub page: usize,
    pub part: f32,
    /// ページの下端からはみ出したピクセル数。隙間は拡大しないので、割合に含めない。
    pub gap: f32,
}

/// ページの中の四角い範囲。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: Span,
    pub y: Span,
}

/// `Copy`できる範囲。`start`を含み、`end`を含まない。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn len(self) -> usize {
        self.end - self.start
    }

    fn grow(self, by: usize, limit: usize) -> Self {
        Self {
            start: self.start.saturating_sub(by),
            end: self.end.saturating_add(by).min(limit),
        }
    }

    fn contains(self, other: Self) -> bool {
        self.start <= other.start && other.end <= self.end
    }
}

impl Region {
    /// 上下左右に`by`ずつ広げる。ページの外には出ない。
    pub fn grow(self, by: usize, width: usize, height: usize) -> Self {
        Self {
            x: self.x.grow(by, width),
            y: self.y.grow(by, height),
        }
    }

    pub fn contains(self, other: Self) -> bool {
        self.x.contains(other.x) && self.y.contains(other.y)
    }
}

#[derive(Clone, Default)]
pub struct Layout {
    pub width: usize,
    /// 最後のページの下の余白。
    tail: usize,
    /// 各ページの上端と高さ。
    pages: Vec<(usize, usize)>,
}

impl Layout {
    /// すべてのページを`width`に合わせて並べる。
    pub fn new(sizes: &[PageSize], width: usize) -> Self {
        let mut top = 0usize;
        let pages = sizes
            .iter()
            .map(|size| {
                let page = (top, page_height(*size, width));
                top = top.saturating_add(page.1).saturating_add(GAP);
                page
            })
            .collect();
        Self {
            width,
            tail: 0,
            pages,
        }
    }

    /// 最初と最後のページも高さ`pane`の中央に出せるように、上下に余白を足す。
    pub fn centered(mut self, pane: usize) -> Self {
        let spare = |page: Option<&(usize, usize)>| {
            page.map_or(0, |(_, height)| pane.saturating_sub(*height) / 2)
        };
        let lead = spare(self.pages.first());
        self.tail = spare(self.pages.last());
        self.pages
            .iter_mut()
            .for_each(|(top, _)| *top = top.saturating_add(lead));
        self
    }

    /// 一番高いページの高さ。
    pub fn tallest(&self) -> usize {
        let heights = self.pages.iter().map(|(_, height)| *height);
        heights.max().unwrap_or(0)
    }

    /// 縦の位置`y`に、中央が一番近いページ。
    pub fn nearest(&self, y: f32) -> usize {
        let middle = |(top, height): &(usize, usize)| *top as f32 + *height as f32 / 2.0;
        let next = self.pages.partition_point(|page| middle(page) < y);
        let far = |page: &usize| (middle(&self.pages[*page]) - y).abs();
        let near = next.saturating_sub(1)..(next + 1).min(self.pages.len());
        near.min_by(|a, b| far(a).total_cmp(&far(b))).unwrap_or(0)
    }

    pub fn len(&self) -> usize {
        self.pages.len()
    }

    pub fn page(&self, page: usize) -> Range<usize> {
        let (top, height) = self.pages[page];
        top..top.saturating_add(height)
    }

    pub fn total_height(&self) -> usize {
        self.pages.last().map_or(0, |(top, height)| {
            top.saturating_add(*height).saturating_add(self.tail)
        })
    }

    /// 縦の位置`y`が、どのページのどのあたりか。
    pub fn anchor(&self, y: f32) -> Anchor {
        let next = self.pages.partition_point(|(top, _)| *top as f32 <= y);
        let page = next.saturating_sub(1);
        let (top, height) = self.pages.get(page).copied().unwrap_or((0, 1));
        let below = y - top as f32;
        Anchor {
            page,
            part: (below / height as f32).clamp(0.0, 1.0),
            gap: (below - height as f32).max(0.0),
        }
    }

    /// `anchor`の逆。幅を変えた後の並びで、同じ場所の縦の位置を返す。
    pub fn position(&self, anchor: Anchor) -> f32 {
        // ページが減ってなくなった場所は、末尾にする。
        let Some((top, height)) = self.pages.get(anchor.page) else {
            return self.total_height() as f32;
        };
        *top as f32 + anchor.part * *height as f32 + anchor.gap
    }

    /// 縦の範囲`view`に少しでも入るページ。
    pub fn visible(&self, view: Range<usize>) -> Range<usize> {
        let start = self
            .pages
            .partition_point(|(top, h)| top.saturating_add(*h) <= view.start);
        let end = self.pages.partition_point(|(top, _)| *top < view.end);
        start..end.max(start)
    }

    /// 縦の範囲`view`に丸ごと入るページ。なければ、一番大きく見えている1枚。
    pub fn main(&self, view: Range<usize>) -> Range<usize> {
        let visible = self.visible(view.clone());
        // 端数の分は、はみ出しても丸ごと見えているとみなす。
        let whole = |page: &usize| {
            let own = self.page(*page);
            view.start <= own.start.saturating_add(1) && own.end <= view.end.saturating_add(1)
        };
        if let Some(first) = visible.clone().find(whole) {
            return first..visible.rev().find(whole).unwrap_or(first) + 1;
        }
        let seen = |page: &usize| {
            let own = self.page(*page);
            own.end
                .min(view.end)
                .saturating_sub(own.start.max(view.start))
        };
        let page = visible.clone().max_by_key(seen);
        page.map_or(visible, |page| page..page + 1)
    }
}

/// 幅に対する高さの比。壊れた値や極端な縦長で計算が壊れないようにする。
pub fn aspect_ratio(size: PageSize) -> f64 {
    if !size.width.is_finite()
        || !size.height.is_finite()
        || size.width <= 0.0
        || size.height <= 0.0
    {
        return 1.0;
    }
    (f64::from(size.height) / f64::from(size.width)).min(MAX_ASPECT)
}

pub fn page_height(size: PageSize, width: usize) -> usize {
    ((width as f64 * aspect_ratio(size)).round() as usize).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> Layout {
        // 幅100なら、高さは200、50、200。上端は0、212、274。
        let size = |width, height| PageSize { width, height };
        Layout::new(&[size(1.0, 2.0), size(2.0, 1.0), size(1.0, 2.0)], 100)
    }

    #[test]
    fn 幅に合わせて間を空けて並べる() {
        let layout = layout();
        assert_eq!(layout.page(1), 212..262);
        assert_eq!(layout.total_height(), 474);
    }

    #[test]
    fn 余白を足すと両端のページも中央に出せる() {
        let layout = layout().centered(300);
        assert_eq!((layout.page(0), layout.page(1)), (50..250, 262..312));
        assert_eq!(layout.total_height(), 574);
        // ページの方が高ければ、余白はいらない。
        let tight = self::layout().centered(100);
        assert_eq!((tight.page(0), tight.total_height()), (0..200, 474));
        // 中央は150、287、424。
        let near = [0.0, 218.0, 219.0, 355.0, 356.0, 900.0].map(|y| layout.nearest(y));
        assert_eq!(near, [0, 0, 1, 1, 2, 2]);
        assert_eq!(Layout::default().nearest(10.0), 0);
    }

    #[test]
    fn 見えているページだけを返す() {
        let layout = layout();
        assert_eq!(layout.visible(0..200), 0..1);
        assert_eq!(layout.visible(199..213), 0..2);
        assert_eq!(layout.visible(0..1000), 0..3);
    }

    #[test]
    fn 番号を出すページは丸ごと見えているものか一番大きいもの() {
        let layout = layout();
        assert_eq!(layout.main(0..200), 0..1);
        assert_eq!(layout.main(1..201), 0..1);
        assert_eq!(layout.main(150..300), 1..2);
        assert_eq!(layout.main(200..480), 1..3);
        // どちらも一部しか見えていなければ、大きい方。
        assert_eq!(layout.main(20..240), 0..1);
        assert_eq!(layout.main(230..400), 2..3);
        assert_eq!(Layout::default().main(0..100), 0..0);
    }

    #[test]
    fn 幅を変えても同じ場所に戻れる() {
        let size = |width, height| PageSize { width, height };
        let wide = Layout::new(&[size(1.0, 2.0), size(2.0, 1.0), size(1.0, 2.0)], 200);
        // 2ページ目の真ん中。隙間は拡大されないので、単純な掛け算ではずれる。
        let anchor = layout().anchor(237.0);
        let expected = Anchor {
            page: 1,
            part: 0.5,
            gap: 0.0,
        };
        assert_eq!(anchor, expected);
        // 隙間の中の位置も戻せる。
        assert_eq!(layout().position(layout().anchor(205.0)), 205.0);
        assert_eq!(wide.position(anchor), 462.0);
    }

    #[test]
    fn 範囲はページの外に広がらない() {
        let range = |start, end| Span { start, end };
        let region = Region {
            x: range(10, 90),
            y: range(50, 60),
        };
        let grown = region.grow(20, 100, 200);
        assert_eq!(
            grown,
            Region {
                x: range(0, 100),
                y: range(30, 80)
            }
        );
        assert!(grown.contains(region) && !region.contains(grown));
    }

    #[test]
    fn 隙間だけが見えるときは空になる() {
        assert!(layout().visible(201..210).is_empty());
    }

    #[test]
    fn 大きさが有限でないか0以下のページでも落ちない() {
        let bad = [
            PageSize {
                width: 595.0,
                height: f32::INFINITY,
            },
            PageSize {
                width: f32::INFINITY,
                height: 842.0,
            },
            PageSize {
                width: f32::NEG_INFINITY,
                height: 842.0,
            },
            PageSize {
                width: f32::NAN,
                height: 842.0,
            },
            PageSize {
                width: 0.0,
                height: 842.0,
            },
            PageSize {
                width: -10.0,
                height: 842.0,
            },
            PageSize {
                width: 1.0,
                height: f32::MAX,
            },
        ];
        for size in bad {
            let height = page_height(size, 800);
            assert!(
                height >= 1 && height < i32::MAX as usize,
                "{size:?}: {height}"
            );
        }
        let layout = Layout::new(&bad, 800);
        assert!(layout.total_height() > 0);
        let anchor = layout.anchor(100.0);
        assert!(layout.position(anchor).is_finite());
    }

    #[test]
    fn 極端に縦長でも高さが抑えられる() {
        let tall = PageSize {
            width: 3.0,
            height: 14_400.0,
        };
        assert_eq!(page_height(tall, 50), 240_000);
        let absurd = PageSize {
            width: 1.0,
            height: 1e9,
        };
        assert!(page_height(absurd, 1) <= 100_000);
        assert!(page_height(absurd, 16_000) < i32::MAX as usize);
    }

    #[test]
    fn 範囲の端が大きくてもvisibleとmainで落ちない() {
        let mut layout = layout();
        layout.pages.push((usize::MAX - 5, 10));
        let view = (usize::MAX - 10)..usize::MAX;
        assert_eq!(layout.visible(view.clone()), 3..4);
        assert_eq!(layout.main(view), 3..4);
    }
}
