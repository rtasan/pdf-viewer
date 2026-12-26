//! ページの縦並び。にじまないように、すべて物理ピクセルの整数で計算する。

use std::ops::Range;

use crate::pdfium::PageSize;

pub const GAP: usize = 12;

#[derive(Default)]
pub struct Layout {
    pub width: usize,
    /// 各ページの上端と高さ。
    pages: Vec<(usize, usize)>,
}

impl Layout {
    /// すべてのページを`width`に合わせて並べる。
    pub fn new(sizes: &[PageSize], width: usize) -> Self {
        let mut top = 0;
        let pages = sizes
            .iter()
            .map(|size| {
                let page = (top, page_height(*size, width));
                top += page.1 + GAP;
                page
            })
            .collect();
        Self { width, pages }
    }

    pub fn len(&self) -> usize {
        self.pages.len()
    }

    pub fn page(&self, page: usize) -> Range<usize> {
        let (top, height) = self.pages[page];
        top..top + height
    }

    pub fn total_height(&self) -> usize {
        self.pages.last().map_or(0, |(top, height)| top + height)
    }

    /// 縦の範囲`view`に少しでも入るページ。
    pub fn visible(&self, view: Range<usize>) -> Range<usize> {
        let start = self.pages.partition_point(|(top, h)| top + h <= view.start);
        let end = self.pages.partition_point(|(top, _)| *top < view.end);
        start..end.max(start)
    }
}

pub fn page_height(size: PageSize, width: usize) -> usize {
    ((width as f32 * size.height / size.width).round() as usize).max(1)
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
    fn 見えているページだけを返す() {
        let layout = layout();
        assert_eq!(layout.visible(0..200), 0..1);
        assert_eq!(layout.visible(199..213), 0..2);
        assert_eq!(layout.visible(0..1000), 0..3);
    }

    #[test]
    fn 隙間だけが見えるときは空になる() {
        assert!(layout().visible(201..210).is_empty());
    }
}
