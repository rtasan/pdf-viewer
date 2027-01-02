//! 区画とタブの並び。画面の部品には触れず、並びの操作だけを受け持つ。
//!
//! 動きはVSCodeに合わせる。理由は`docs/decisions/0002-tabs.md`。

use std::collections::HashMap;

use eframe::egui::{Pos2, Rect, Vec2};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub type TabId = u64;
pub type GroupId = u64;

/// 端からこの割合までに落とすと分割になる。内側ならその区画への移動。
const EDGE: f32 = 0.1;
/// 境目を動かすときの、区画の最小の大きさ（ポイント）。
const MIN_SIZE: f32 = 120.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Up,
    Down,
}

/// 1つの区画。タブを1枚だけ表に出す。
#[derive(Default)]
pub struct Group {
    /// 左からの並び。
    pub tabs: Vec<TabId>,
    /// 最近使った順。先頭が表に出ているタブ。
    recent: Vec<TabId>,
}

impl Group {
    pub fn active(&self) -> Option<TabId> {
        self.recent.first().copied()
    }

    fn activate(&mut self, tab: TabId) {
        self.recent.retain(|other| *other != tab);
        self.recent.insert(0, tab);
    }

    fn insert(&mut self, tab: TabId, index: usize) {
        self.tabs.insert(index.min(self.tabs.len()), tab);
        self.activate(tab);
    }

    fn remove(&mut self, tab: TabId) {
        self.tabs.retain(|other| *other != tab);
        self.recent.retain(|other| *other != tab);
    }
}

enum Node {
    Group(GroupId),
    Split(Split),
}

struct Split {
    /// 上下に積むか。`false`なら左右に並べる。
    stacked: bool,
    children: Vec<Node>,
    /// 各区画が占める割合。合計は1。
    shares: Vec<f32>,
}

impl Split {
    fn is_even(&self) -> bool {
        let even = 1.0 / self.shares.len() as f32;
        self.shares.iter().all(|share| (share - even).abs() < 0.01)
    }

    fn make_even(&mut self) {
        self.shares = vec![1.0 / self.children.len() as f32; self.children.len()];
    }
}

/// 次の起動で戻すための並び。区画とタブは、番号の代わりに並び順で指す。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved<T> {
    root: SavedNode<T>,
    /// 最近使った順の、左上から数えた区画。
    recent: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SavedNode<T> {
    Group {
        tabs: Vec<T>,
        /// 最近使った順の、左から数えたタブ。
        recent: Vec<usize>,
    },
    Split {
        stacked: bool,
        children: Vec<SavedNode<T>>,
        shares: Vec<f32>,
    },
}

impl<T> Saved<T> {
    /// JSONの値から並びを読む。読めないタブや区画だけを捨て、何か捨てたら`true`も返す。
    pub fn from_value(
        value: &Value,
        mut tab: impl FnMut(&Value, &mut bool) -> Option<T>,
    ) -> (Option<Self>, bool) {
        let mut dropped = false;
        let Some(map) = value.as_object() else {
            return (None, true);
        };
        let mut group_indices = Vec::new();
        let mut kept_groups = 0;
        let Some(root) = map.get("root").and_then(|node| {
            SavedNode::from_value(
                node,
                &mut tab,
                &mut group_indices,
                &mut kept_groups,
                &mut dropped,
            )
        }) else {
            return (None, true);
        };
        let raw_recent = read_recent(map.get("recent"), &mut dropped);
        let recent = if group_indices.iter().any(Option::is_none) {
            raw_recent
                .into_iter()
                .filter_map(|old| group_indices.get(old).copied().flatten())
                .collect()
        } else {
            raw_recent
        };
        (Some(Self { root, recent }), dropped)
    }

    /// 書き出す前に、有限でない比率やタブの中の不正な値を直す。
    pub fn sanitize(&mut self, mut tab: impl FnMut(&mut T)) {
        self.root.sanitize(&mut tab);
    }
}

impl<T> SavedNode<T> {
    fn from_value(
        value: &Value,
        tab: &mut impl FnMut(&Value, &mut bool) -> Option<T>,
        group_indices: &mut Vec<Option<usize>>,
        kept_groups: &mut usize,
        dropped: &mut bool,
    ) -> Option<Self> {
        let Some(map) = value.as_object().filter(|map| map.len() == 1) else {
            group_indices.push(None);
            return None;
        };
        if let Some(group) = map.get("group") {
            let Some(group) = group.as_object() else {
                group_indices.push(None);
                return None;
            };
            let Some(raw_tabs) = group.get("tabs").and_then(Value::as_array) else {
                group_indices.push(None);
                return None;
            };
            let mut tabs = Vec::with_capacity(raw_tabs.len());
            let mut indices = Vec::with_capacity(raw_tabs.len());
            for item in raw_tabs {
                if let Some(parsed) = tab(item, dropped) {
                    indices.push(Some(tabs.len()));
                    tabs.push(parsed);
                } else {
                    *dropped = true;
                    indices.push(None);
                }
            }
            let raw_recent = read_recent(group.get("recent"), dropped);
            let recent = if tabs.len() == raw_tabs.len() {
                raw_recent
            } else {
                raw_recent
                    .into_iter()
                    .filter_map(|old| indices.get(old).copied().flatten())
                    .collect()
            };
            group_indices.push(Some(*kept_groups));
            *kept_groups += 1;
            return Some(Self::Group { tabs, recent });
        }
        if let Some(split) = map.get("split") {
            let Some(split) = split.as_object() else {
                group_indices.push(None);
                return None;
            };
            let Some(stacked) = split.get("stacked").and_then(Value::as_bool) else {
                group_indices.push(None);
                return None;
            };
            let Some(raw_children) = split.get("children").and_then(Value::as_array) else {
                group_indices.push(None);
                return None;
            };
            let raw_shares = match split.get("shares").and_then(Value::as_array) {
                Some(values) => {
                    let parsed: Option<Vec<f32>> = values
                        .iter()
                        .map(|value| {
                            let number = value.as_f64()? as f32;
                            number.is_finite().then_some(number)
                        })
                        .collect();
                    match parsed {
                        Some(shares) => shares,
                        None => {
                            *dropped = true;
                            Vec::new()
                        }
                    }
                }
                None => {
                    *dropped = true;
                    Vec::new()
                }
            };
            let keep_shares = raw_shares.len() == raw_children.len();
            if !keep_shares {
                *dropped = true;
            }
            let mut children = Vec::with_capacity(raw_children.len());
            let mut shares = Vec::new();
            for (index, item) in raw_children.iter().enumerate() {
                if let Some(child) =
                    Self::from_value(item, tab, group_indices, kept_groups, dropped)
                {
                    children.push(child);
                    if keep_shares {
                        shares.push(raw_shares[index]);
                    }
                } else {
                    *dropped = true;
                }
            }
            if !raw_children.is_empty() && children.is_empty() {
                return None;
            }
            return Some(Self::Split {
                stacked,
                children,
                shares,
            });
        }
        group_indices.push(None);
        None
    }

    fn sanitize(&mut self, tab: &mut impl FnMut(&mut T)) {
        match self {
            Self::Group { tabs, .. } => tabs.iter_mut().for_each(tab),
            Self::Split {
                children, shares, ..
            } => {
                children.iter_mut().for_each(|child| child.sanitize(tab));
                if !shares.iter().all(|share| share.is_finite()) {
                    let count = children.len();
                    *shares = if count == 0 {
                        Vec::new()
                    } else {
                        vec![1.0 / count as f32; count]
                    };
                }
            }
        }
    }
}

fn read_recent(value: Option<&Value>, dropped: &mut bool) -> Vec<usize> {
    let Some(items) = value.and_then(Value::as_array) else {
        *dropped = true;
        return Vec::new();
    };
    let mut recent = Vec::with_capacity(items.len());
    for item in items {
        if let Some(index) = item.as_u64().and_then(|n| usize::try_from(n).ok()) {
            recent.push(index);
        } else {
            *dropped = true;
        }
    }
    recent
}

/// 区画の境目。
#[derive(Clone, Debug)]
pub struct Sash {
    pub rect: Rect,
    pub stacked: bool,
    /// 木の根からたどる道順と、何番目の境目か。
    path: Vec<usize>,
    index: usize,
    /// 境目が動ける方向の、全体の長さ。
    length: f32,
}

pub struct Panes {
    root: Node,
    groups: HashMap<GroupId, Group>,
    /// 最近使った順。先頭が今使っている区画。
    recent: Vec<GroupId>,
    next_id: u64,
}

impl Panes {
    pub fn new() -> Self {
        Self {
            root: Node::Group(0),
            groups: HashMap::from([(0, Group::default())]),
            recent: vec![0],
            next_id: 1,
        }
    }

    /// 並びを書き出す。`tab`は、タブの中身を作る。`None`なら、そのタブは書き出さない。
    pub fn save<T>(&self, mut tab: impl FnMut(TabId) -> Option<T>) -> Saved<T> {
        let mut groups = Vec::new();
        let root = self.save_node(&self.root, &mut tab, &mut groups);
        Saved {
            root,
            recent: positions(&self.recent, &groups),
        }
    }

    fn save_node<T>(
        &self,
        node: &Node,
        tab: &mut impl FnMut(TabId) -> Option<T>,
        groups: &mut Vec<GroupId>,
    ) -> SavedNode<T> {
        match node {
            Node::Group(id) => {
                groups.push(*id);
                let group = &self.groups[id];
                let saved = group.tabs.iter().filter_map(|id| Some((*id, tab(*id)?)));
                let (ids, tabs): (Vec<_>, _) = saved.unzip();
                SavedNode::Group {
                    tabs,
                    recent: positions(&group.recent, &ids),
                }
            }
            Node::Split(split) => {
                let children = split.children.iter();
                SavedNode::Split {
                    stacked: split.stacked,
                    children: children
                        .map(|child| self.save_node(child, tab, groups))
                        .collect(),
                    shares: split.shares.clone(),
                }
            }
        }
    }

    /// 書き出した並びから作る。タブには新しい番号を付け、中身と一緒に返す。
    ///
    /// ファイルは手で書き換えられるので、おかしな値は無視して、使える並びにする。
    pub fn restore<T>(saved: Saved<T>) -> (Self, Vec<(TabId, T)>) {
        let mut panes = Self {
            groups: HashMap::new(),
            ..Self::new()
        };
        let (mut groups, mut tabs) = (Vec::new(), Vec::new());
        let Some(root) = panes.build(saved.root, &mut groups, &mut tabs) else {
            return (Self::new(), Vec::new());
        };
        panes.root = root;
        let recent = in_order(&saved.recent, groups.len());
        panes.recent = recent.filter_map(|index| groups[index]).collect();
        (panes, tabs)
    }

    /// 空の区画は作らない。`groups`には、作らなかった区画も`None`で数える。
    fn build<T>(
        &mut self,
        node: SavedNode<T>,
        groups: &mut Vec<Option<GroupId>>,
        tabs: &mut Vec<(TabId, T)>,
    ) -> Option<Node> {
        match node {
            SavedNode::Group { tabs: saved, .. } if saved.is_empty() => {
                groups.push(None);
                None
            }
            SavedNode::Group {
                tabs: saved,
                recent,
            } => {
                let ids: Vec<_> = saved.iter().map(|_| self.new_id()).collect();
                tabs.extend(ids.iter().copied().zip(saved));
                let recent = in_order(&recent, ids.len());
                let group = Group {
                    recent: recent.map(|index| ids[index]).collect(),
                    tabs: ids,
                };
                let id = self.new_id();
                self.groups.insert(id, group);
                groups.push(Some(id));
                Some(Node::Group(id))
            }
            SavedNode::Split {
                stacked,
                children,
                shares,
            } => {
                let valid = shares.len() == children.len()
                    && shares.iter().all(|share| *share > 0.0 && *share <= 1.0);
                let mut split = Split {
                    stacked,
                    children: Vec::new(),
                    shares: Vec::new(),
                };
                for (index, child) in children.into_iter().enumerate() {
                    if let Some(child) = self.build(child, groups, tabs) {
                        split.children.push(child);
                        split.shares.push(if valid { shares[index] } else { 1.0 });
                    }
                }
                let total: f32 = split.shares.iter().sum();
                split.shares.iter_mut().for_each(|share| *share /= total);
                if split.children.len() <= 1 {
                    return split.children.pop();
                }
                flatten(&mut split);
                Some(Node::Split(split))
            }
        }
    }

    /// タブと区画に共通の、重ならない番号。
    pub fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id - 1
    }

    pub fn focused(&self) -> GroupId {
        self.recent[0]
    }

    pub fn focus(&mut self, group: GroupId) {
        self.recent.retain(|other| *other != group);
        self.recent.insert(0, group);
    }

    pub fn group(&self, group: GroupId) -> &Group {
        &self.groups[&group]
    }

    pub fn group_of(&self, tab: TabId) -> Option<GroupId> {
        let mut groups = self.groups.iter();
        groups.find_map(|(id, group)| group.tabs.contains(&tab).then_some(*id))
    }

    /// 表に出ているタブ。最近使った区画から順に並べる。
    pub fn shown(&self) -> impl Iterator<Item = TabId> {
        let groups = self.recent.iter().map(|id| &self.groups[id]);
        groups.filter_map(Group::active)
    }

    pub fn activate(&mut self, tab: TabId) {
        if let Some(id) = self.group_of(tab) {
            self.groups.get_mut(&id).expect("区画がある").activate(tab);
            self.focus(id);
        }
    }

    /// 新しいタブを、表に出ているタブのすぐ右に足す。
    pub fn open(&mut self, tab: TabId, group: GroupId) {
        let target = &self.groups[&group];
        let active = target.active();
        let index = target.tabs.iter().position(|other| Some(*other) == active);
        self.insert(tab, group, index.map_or(0, |index| index + 1));
    }

    pub fn insert(&mut self, tab: TabId, group: GroupId, index: usize) {
        let target = self.groups.get_mut(&group).expect("区画がある");
        target.insert(tab, index);
        self.focus(group);
    }

    /// タブを閉じる。区画が空になったら、最後の1つでない限り区画も消す。
    pub fn close(&mut self, tab: TabId) {
        let Some(id) = self.group_of(tab) else {
            return;
        };
        let group = self.groups.get_mut(&id).expect("区画がある");
        group.remove(tab);
        if group.tabs.is_empty() && self.groups.len() > 1 {
            self.groups.remove(&id);
            self.recent.retain(|other| *other != id);
            remove(&mut self.root, id);
        }
    }

    /// タブを`group`の`index`番目に移す。`index`は、移す前の並びで数える。
    pub fn move_tab(&mut self, tab: TabId, group: GroupId, index: usize) {
        let mut index = index;
        if self.group_of(tab) == Some(group) {
            let target = self.groups.get_mut(&group).expect("区画がある");
            let old = target.tabs.iter().position(|other| *other == tab);
            if old.is_some_and(|old| old < index) {
                index -= 1;
            }
            target.remove(tab);
        } else {
            self.close(tab);
        }
        self.insert(tab, group, index);
    }

    /// `group`の隣に空の区画を作る。すぐにタブを入れること。
    pub fn split(&mut self, group: GroupId, side: Side) -> GroupId {
        let new = self.new_id();
        self.split_as(new, group, side)
    }

    fn split_as(&mut self, new: GroupId, group: GroupId, side: Side) -> GroupId {
        self.groups.insert(new, Group::default());
        insert_beside(&mut self.root, group, new, side);
        self.focus(new);
        new
    }

    /// `group`の隣の区画と、そこから見た`group`の向き。
    pub fn beside(&self, group: GroupId) -> Option<(GroupId, Side)> {
        beside(&self.root, group)
    }

    /// 消えた区画`group`を、`beside`で調べた場所に作り直す。残っていれば、そのまま返す。
    /// 隣の区画もなければ、今使っている区画を返す。すぐにタブを入れること。
    pub fn revive(&mut self, group: GroupId, beside: Option<(GroupId, Side)>) -> GroupId {
        if self.groups.contains_key(&group) {
            return group;
        }
        match beside.filter(|(other, _)| self.groups.contains_key(other)) {
            Some((other, side)) => self.split_as(group, other, side),
            None => self.focused(),
        }
    }

    /// タブを`group`の隣の新しい区画に移す。
    pub fn move_tab_beside(&mut self, tab: TabId, group: GroupId, side: Side) {
        // 1枚しかないタブで自分の区画を分割しても、元と同じになる。
        if self.groups[&group].tabs == [tab] {
            return;
        }
        let new = self.split(group, side);
        self.move_tab(tab, new, 0);
    }

    /// 各区画の場所と、境目の場所。
    pub fn layout(&self, rect: Rect, gap: f32) -> (Vec<(GroupId, Rect)>, Vec<Sash>) {
        let (mut groups, mut sashes) = (Vec::new(), Vec::new());
        place(
            &self.root,
            rect,
            gap,
            &mut Vec::new(),
            &mut groups,
            &mut sashes,
        );
        (groups, sashes)
    }

    /// 境目を`delta`ポイント動かす。
    pub fn drag_sash(&mut self, sash: &Sash, delta: f32) {
        let Some(split) = find_split(&mut self.root, &sash.path) else {
            return;
        };
        let Some([before, after]) = split.shares.get_mut(sash.index..sash.index + 2) else {
            return;
        };
        let total = *before + *after;
        let min = (MIN_SIZE / sash.length).min(total / 2.0);
        *before = (*before + delta / sash.length).clamp(min, total - min);
        *after = total - *before;
    }

    /// 境目の両側を含む並びを、等しい大きさにする。
    pub fn even_out(&mut self, sash: &Sash) {
        if let Some(split) = find_split(&mut self.root, &sash.path) {
            split.make_even();
        }
    }
}

/// `ids`のそれぞれが、`all`の何番目か。
fn positions(ids: &[u64], all: &[u64]) -> Vec<usize> {
    let position = |id: &u64| all.iter().position(|other| other == id);
    ids.iter().filter_map(position).collect()
}

/// `order`の順に0から`count`までを並べる。重なりと範囲の外は捨て、足りないものは後ろに足す。
fn in_order(order: &[usize], count: usize) -> impl Iterator<Item = usize> {
    let mut all: Vec<usize> = Vec::new();
    for index in order.iter().copied().chain(0..count) {
        if index < count && !all.contains(&index) {
            all.push(index);
        }
    }
    all.into_iter()
}

/// 区画`rect`の`pos`に落としたとき、どちら側に分割するか。`None`なら分割しない。
///
/// 端の近くだけが分割になり、左右は上下より広く取る。
pub fn drop_side(pos: Pos2, rect: Rect) -> Option<Side> {
    let part = (pos - rect.min) / rect.size();
    let inside = |value: f32| (EDGE..=1.0 - EDGE).contains(&value);
    if inside(part.x) && inside(part.y) {
        return None;
    }
    Some(match part {
        Vec2 { x, .. } if x < 1.0 / 3.0 => Side::Left,
        Vec2 { x, .. } if x > 2.0 / 3.0 => Side::Right,
        Vec2 { y, .. } if y < 0.5 => Side::Up,
        _ => Side::Down,
    })
}

/// 分割したときに新しい区画が占める、半分の場所。
pub fn half(rect: Rect, side: Side) -> Rect {
    let center = rect.center();
    match side {
        Side::Left => rect.with_max_x(center.x),
        Side::Right => rect.with_min_x(center.x),
        Side::Up => rect.with_max_y(center.y),
        Side::Down => rect.with_min_y(center.y),
    }
}

fn insert_beside(node: &mut Node, at: GroupId, new: GroupId, side: Side) -> bool {
    let stacked = matches!(side, Side::Up | Side::Down);
    let after = usize::from(matches!(side, Side::Right | Side::Down));
    let is_target = |node: &Node| matches!(node, Node::Group(id) if *id == at);
    if is_target(node) {
        let mut children = vec![Node::Group(at)];
        children.insert(after, Node::Group(new));
        *node = Node::Split(Split {
            stacked,
            children,
            shares: vec![0.5, 0.5],
        });
        return true;
    }
    let Node::Split(split) = node else {
        return false;
    };
    let index = split.children.iter().position(is_target);
    if let Some(index) = index.filter(|_| split.stacked == stacked) {
        // 均等に並んでいたら均等のまま、そうでなければ元の区画だけを半分にする。
        let even = split.is_even();
        split.shares[index] /= 2.0;
        split.shares.insert(index, split.shares[index]);
        split.children.insert(index + after, Node::Group(new));
        if even {
            split.make_even();
        }
        return true;
    }
    let mut children = split.children.iter_mut();
    children.any(|child| insert_beside(child, at, new, side))
}

fn beside(node: &Node, group: GroupId) -> Option<(GroupId, Side)> {
    let Node::Split(split) = node else {
        return None;
    };
    let is_target = |node: &Node| matches!(node, Node::Group(id) if *id == group);
    let Some(index) = split.children.iter().position(is_target) else {
        return split.children.iter().find_map(|child| beside(child, group));
    };
    let (other, side) = match (index, split.stacked) {
        (0, false) => (1, Side::Left),
        (0, true) => (1, Side::Up),
        (_, false) => (index - 1, Side::Right),
        (_, true) => (index - 1, Side::Down),
    };
    edge_group(&split.children[other], side).map(|id| (id, side))
}

/// `side`の端に触れる区画を選ぶ。その端に沿って並ぶ場合は、上か左を選ぶ。
fn edge_group(node: &Node, side: Side) -> Option<GroupId> {
    match node {
        Node::Group(id) => Some(*id),
        Node::Split(split) => {
            let child = match (split.stacked, side) {
                (false, Side::Right) | (true, Side::Down) => split.children.last(),
                _ => split.children.first(),
            }?;
            edge_group(child, side)
        }
    }
}

fn remove(node: &mut Node, group: GroupId) {
    let Node::Split(split) = node else {
        return;
    };
    let is_target = |node: &Node| matches!(node, Node::Group(id) if *id == group);
    if let Some(index) = split.children.iter().position(is_target) {
        let even = split.is_even();
        split.children.remove(index);
        let share = split.shares.remove(index);
        split.shares[index.saturating_sub(1)] += share;
        if even {
            split.make_even();
        }
    } else {
        for child in &mut split.children {
            remove(child, group);
        }
        flatten(split);
    }
    if split.children.len() == 1 {
        *node = split.children.remove(0);
    }
}

/// 同じ向きの並びが入れ子になったら、1段にまとめる。
fn flatten(split: &mut Split) {
    let children = std::mem::take(&mut split.children);
    let shares = std::mem::take(&mut split.shares);
    for (child, share) in children.into_iter().zip(shares) {
        match child {
            Node::Split(inner) if inner.stacked == split.stacked => {
                split.children.extend(inner.children);
                let shares = inner.shares.iter().map(|inner| inner * share);
                split.shares.extend(shares);
            }
            child => {
                split.children.push(child);
                split.shares.push(share);
            }
        }
    }
}

fn find_split<'a>(node: &'a mut Node, path: &[usize]) -> Option<&'a mut Split> {
    let Node::Split(split) = node else {
        return None;
    };
    match path {
        [] => Some(split),
        [first, rest @ ..] => find_split(split.children.get_mut(*first)?, rest),
    }
}

fn place(
    node: &Node,
    rect: Rect,
    gap: f32,
    path: &mut Vec<usize>,
    groups: &mut Vec<(GroupId, Rect)>,
    sashes: &mut Vec<Sash>,
) {
    let split = match node {
        Node::Group(id) => {
            groups.push((*id, rect));
            return;
        }
        Node::Split(split) => split,
    };
    let axis = usize::from(split.stacked);
    let length = (rect.size()[axis] - gap * (split.children.len() - 1) as f32).max(1.0);
    let mut start = rect.min[axis];
    for (index, (child, share)) in split.children.iter().zip(&split.shares).enumerate() {
        let mut part = rect;
        part.min[axis] = start;
        part.max[axis] = start + length * share;
        start = part.max[axis] + gap;
        path.push(index);
        place(child, part, gap, path, groups, sashes);
        path.pop();
        if index + 1 < split.children.len() {
            let mut line = rect;
            line.min[axis] = part.max[axis];
            line.max[axis] = start;
            sashes.push(Sash {
                rect: line,
                stacked: split.stacked,
                path: path.clone(),
                index,
                length,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 区画0にタブ10、11、12を開いた状態。
    fn panes() -> Panes {
        let mut panes = Panes::new();
        panes.next_id = 100;
        for tab in [10, 11, 12] {
            panes.open(tab, 0);
        }
        panes
    }

    /// 書き出してJSONにし、読み戻す。タブの中身は元の番号。
    fn reopen(json: &str) -> (Panes, HashMap<TabId, TabId>) {
        let saved: Saved<TabId> = serde_json::from_str(json).unwrap();
        let (panes, tabs) = Panes::restore(saved);
        (panes, tabs.into_iter().collect())
    }

    #[test]
    fn 書き出した並びを同じ形に戻せる() {
        let mut before = panes();
        before.activate(11);
        before.move_tab_beside(12, 0, Side::Right);
        before.open(13, before.group_of(12).unwrap());
        before.move_tab_beside(13, before.group_of(12).unwrap(), Side::Down);
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(1000.0));
        let sash = before.layout(rect, 0.0).1[0].clone();
        before.drag_sash(&sash, 150.0);
        before.focus(0);

        let json = serde_json::to_string(&before.save(Some)).unwrap();
        let (mut after, old) = reopen(&json);
        let mut places = places(&after);
        places.iter_mut().for_each(|(tab, _)| *tab = old[tab]);
        assert_eq!(places, super::tests::places(&before));
        assert_eq!(after.save(|tab| Some(old[&tab])), before.save(Some));
        // 閉じたときに戻る順番も残る。
        let active = after.group(after.focused()).active().unwrap();
        assert_eq!(old[&active], 11);
        after.close(active);
        let next = after.group(after.focused()).active().unwrap();
        assert_eq!(old[&next], 10);
        // 新しい番号は、戻したものと重ならない。
        let new = after.new_id();
        assert!(!old.contains_key(&new) && !after.groups.contains_key(&new));
    }

    #[test]
    fn おかしな記録でも使える並びになる() {
        let group = |tabs: &str, recent: &str| {
            format!(r#"{{"group":{{"tabs":[{tabs}],"recent":[{recent}]}}}}"#)
        };
        let split = |children: &[String], shares: &str| {
            let children = children.join(",");
            format!(
                r#"{{"split":{{"stacked":false,"children":[{children}],"shares":[{shares}]}}}}"#
            )
        };
        let whole =
            |root: String, recent: &str| format!(r#"{{"root":{root},"recent":[{recent}]}}"#);

        // 空の区画、範囲の外と重なった番号、合計が1でない比率。
        let children = [group("", ""), group("1,2", "7,1,1"), group("3", "")];
        let (panes, old) = reopen(&whole(split(&children, "0.5,0.6,0.2"), "9,2,2"));
        let places: Vec<_> = places(&panes)
            .into_iter()
            .map(|(t, r)| (old[&t], r))
            .collect();
        assert_eq!(
            places,
            [(2, [0.0, 0.0, 75.0, 100.0]), (3, [75.0, 0.0, 100.0, 100.0])]
        );
        assert_eq!(old[&panes.group(panes.focused()).active().unwrap()], 3);

        // 比率が足りなければ均等にする。
        let (panes, _) = reopen(&whole(split(&children[1..], "0.9"), ""));
        assert_eq!(super::tests::places(&panes)[0].1[2], 50.0);

        // 何も残らなければ、空の区画1つで始める。
        for root in [split(&children[..1], "1"), split(&[], ""), group("", "0")] {
            let (mut panes, old) = reopen(&whole(root, "0"));
            assert!(old.is_empty());
            let tab = panes.new_id();
            panes.open(tab, panes.focused());
            assert_eq!(panes.shown().count(), 1);
        }
    }

    /// 幅と高さが100のときの、各区画の表のタブと場所。
    fn places(panes: &Panes) -> Vec<(TabId, [f32; 4])> {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(100.0));
        let place = |(id, r): (GroupId, Rect)| {
            let tab = panes.group(id).active().unwrap();
            (tab, [r.min.x, r.min.y, r.max.x, r.max.y].map(f32::round))
        };
        panes.layout(rect, 0.0).0.into_iter().map(place).collect()
    }

    #[test]
    fn 新しいタブは表のタブの右に入る() {
        let mut panes = panes();
        panes.activate(10);
        panes.open(13, 0);
        assert_eq!(panes.group(0).tabs, [10, 13, 11, 12]);
        assert_eq!(panes.group(0).active(), Some(13));
    }

    #[test]
    fn 閉じると直前に使っていたタブが表に出る() {
        let mut panes = panes();
        panes.activate(10);
        panes.activate(12);
        panes.close(12);
        assert_eq!(panes.group(0).active(), Some(10));
        // 裏のタブを閉じても、表は変わらない。
        panes.close(11);
        assert_eq!(panes.group(0).active(), Some(10));
    }

    #[test]
    fn 同じ区画の中で並べ替えられる() {
        let mut panes = panes();
        panes.move_tab(10, 0, 2);
        assert_eq!(panes.group(0).tabs, [11, 10, 12]);
        panes.move_tab(12, 0, 0);
        assert_eq!(panes.group(0).tabs, [12, 11, 10]);
    }

    #[test]
    fn 上下左右に分割できる() {
        for (side, expected) in [
            (Side::Left, [0.0, 0.0, 50.0, 100.0]),
            (Side::Right, [50.0, 0.0, 100.0, 100.0]),
            (Side::Up, [0.0, 0.0, 100.0, 50.0]),
            (Side::Down, [0.0, 50.0, 100.0, 100.0]),
        ] {
            let mut panes = panes();
            panes.move_tab_beside(10, 0, side);
            assert!(places(&panes).contains(&(10, expected)), "{side:?}");
            assert_eq!(panes.group(panes.focused()).tabs, [10]);
        }
    }

    #[test]
    fn 同じ向きの分割は均等に並ぶ() {
        let mut panes = panes();
        panes.move_tab_beside(11, 0, Side::Right);
        panes.move_tab_beside(10, 0, Side::Right);
        let columns: Vec<_> = places(&panes).iter().map(|(tab, r)| (*tab, r[0])).collect();
        assert_eq!(columns, [(12, 0.0), (10, 33.0), (11, 67.0)]);
    }

    #[test]
    fn 空になった区画は消えて隣が広がる() {
        let mut panes = panes();
        panes.move_tab_beside(11, 0, Side::Right);
        panes.move_tab_beside(10, panes.group_of(11).unwrap(), Side::Down);
        panes.close(12);
        // 左がなくなり、上下の2つが全体に広がる。
        let expected = [
            (11, [0.0, 0.0, 100.0, 50.0]),
            (10, [0.0, 50.0, 100.0, 100.0]),
        ];
        assert_eq!(places(&panes), expected);
        panes.close(11);
        panes.close(10);
        // 最後の区画は、空でも残る。
        assert!(panes.group(panes.focused()).tabs.is_empty());
    }

    #[test]
    fn 区画を開き直すと分割された隣の近い側に戻る() {
        let mut panes = panes();
        panes.open(13, 0);
        // 右の11に面する左上の区画は、さらに左右に分かれている。
        panes.move_tab_beside(11, 0, Side::Right);
        panes.move_tab_beside(13, 0, Side::Down);
        panes.move_tab_beside(10, 0, Side::Right);

        let group = panes.group_of(11).unwrap();
        let beside = panes.beside(group);
        panes.close(11);
        panes.focus(panes.group_of(13).unwrap());
        let revived = panes.revive(group, beside);
        panes.open(11, revived);

        assert_eq!(revived, group);
        assert_eq!(
            places(&panes),
            [
                (12, [0.0, 0.0, 33.0, 50.0]),
                (10, [33.0, 0.0, 67.0, 50.0]),
                (11, [67.0, 0.0, 100.0, 50.0]),
                (13, [0.0, 50.0, 100.0, 100.0]),
            ]
        );
    }

    #[test]
    fn 区画を開き直すと隣が一つなら元の場所に戻る() {
        let mut panes = panes();
        panes.move_tab_beside(10, 0, Side::Up);
        let before = places(&panes);

        let group = panes.group_of(10).unwrap();
        let beside = panes.beside(group);
        panes.close(10);
        let revived = panes.revive(group, beside);
        panes.open(10, revived);

        assert_eq!(revived, group);
        assert_eq!(places(&panes), before);
    }

    #[test]
    fn 区画を開き直すと覚えた隣がなければ今使っている区画に入る() {
        let mut panes = panes();
        panes.open(13, 0);
        panes.move_tab_beside(11, 0, Side::Right);
        let neighbor = panes.group_of(11).unwrap();
        panes.move_tab_beside(10, neighbor, Side::Right);
        let group = panes.group_of(10).unwrap();
        panes.move_tab_beside(13, group, Side::Right);

        let beside = panes.beside(group);
        assert_eq!(beside, Some((neighbor, Side::Right)));
        panes.close(10);
        panes.close(11);
        panes.focus(0);
        let revived = panes.revive(group, beside);
        panes.open(10, revived);

        assert_eq!(panes.group_of(10), Some(0));
        assert_eq!(panes.groups.len(), 2);
    }

    #[test]
    fn 入れ子が解けたら同じ向きの並びにまとまる() {
        let mut panes = panes();
        panes.open(13, 0);
        // 左右に並べ、右を上下に、その下をさらに左右に分ける。
        panes.move_tab_beside(11, 0, Side::Right);
        panes.move_tab_beside(10, panes.group_of(11).unwrap(), Side::Down);
        panes.move_tab_beside(13, panes.group_of(10).unwrap(), Side::Right);
        panes.close(11);
        let Node::Split(root) = &panes.root else {
            panic!("分割されている")
        };
        assert_eq!(root.children.len(), 3);
        assert!((root.shares.iter().sum::<f32>() - 1.0).abs() < 1e-5);
    }

    #[test]
    fn 自分の1枚だけでは分割しない() {
        let mut panes = Panes::new();
        panes.open(10, 0);
        panes.move_tab_beside(10, 0, Side::Right);
        assert_eq!(panes.groups.len(), 1);
    }

    #[test]
    fn 境目を動かしても最小の大きさは残る() {
        let mut panes = panes();
        panes.move_tab_beside(10, 0, Side::Right);
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 500.0));
        let sash = panes.layout(rect, 0.0).1.remove(0);
        panes.drag_sash(&sash, 200.0);
        assert_eq!(panes.layout(rect, 0.0).0[0].1.width().round(), 700.0);
        panes.drag_sash(&sash, 5000.0);
        assert_eq!(panes.layout(rect, 0.0).0[1].1.width().round(), MIN_SIZE);
        panes.even_out(&sash);
        assert_eq!(panes.layout(rect, 0.0).0[0].1.width().round(), 500.0);
    }

    #[test]
    fn 端に落とすと分割し中央なら移動する() {
        let rect = Rect::from_min_size(Pos2::new(100.0, 0.0), Vec2::new(1000.0, 500.0));
        let side = |x, y| drop_side(Pos2::new(x, y), rect);
        assert_eq!(side(600.0, 250.0), None);
        assert_eq!(side(205.0, 250.0), None);
        assert_eq!(side(195.0, 250.0), Some(Side::Left));
        assert_eq!(side(1095.0, 250.0), Some(Side::Right));
        assert_eq!(side(600.0, 10.0), Some(Side::Up));
        assert_eq!(side(600.0, 490.0), Some(Side::Down));
        // 角は左右を優先する。
        assert_eq!(side(300.0, 10.0), Some(Side::Left));
    }

    #[test]
    fn 知らない区画や有限でない比率を直して読める() {
        // splitの子に知らない区画が混ざっていても、残りの区画と比率の釣り合いを残す。
        let value: Value = serde_json::from_str(
            r#"{
                "root": {
                    "split": {
                        "stacked": false,
                        "children": [
                            {"group": {"tabs": [1], "recent": [0]}},
                            {"future": {"tabs": [2]}},
                            {"group": {"tabs": [3], "recent": [0]}}
                        ],
                        "shares": [0.2, 0.5, 0.3]
                    }
                },
                "recent": [0, 1]
            }"#,
        )
        .unwrap();
        let (saved, dropped) = Saved::from_value(&value, |v, _| v.as_u64());
        assert!(dropped);
        let (panes, tabs) = Panes::restore(saved.expect("残りの区画が読める"));
        let old: HashMap<_, _> = tabs.into_iter().collect();
        let rects: Vec<_> = places(&panes)
            .into_iter()
            .map(|(tab, rect)| (old[&tab], rect))
            .collect();
        assert_eq!(
            rects,
            [(1, [0.0, 0.0, 40.0, 100.0]), (3, [40.0, 0.0, 100.0, 100.0])]
        );

        // sanitizeで非有限のsharesが均等な有限値に直り、JSONにnullを出さない。
        let mut saved = Saved {
            root: SavedNode::Split {
                stacked: false,
                children: vec![
                    SavedNode::Group {
                        tabs: vec![1u64],
                        recent: vec![0],
                    },
                    SavedNode::Group {
                        tabs: vec![2u64],
                        recent: vec![0],
                    },
                ],
                shares: vec![f32::NAN, f32::INFINITY],
            },
            recent: vec![0, 1],
        };
        saved.sanitize(|_| {});
        let json = serde_json::to_string(&saved).unwrap();
        assert!(!json.contains("null"), "{json}");
        let (reloaded, dropped) =
            Saved::from_value(&serde_json::from_str(&json).unwrap(), |v, _| v.as_u64());
        assert!(!dropped);
        assert_eq!(reloaded, Some(saved));
    }

    #[test]
    fn 壊れた区画を捨てても使っていた区画の順番がずれない() {
        // 真ん中の区画が落ちても、後ろの区画（元index=2）のフォーカスを保つ。
        let value: Value = serde_json::from_str(
            r#"{
                "root": {
                    "split": {
                        "stacked": false,
                        "children": [
                            {"group": {"tabs": [1], "recent": [0]}},
                            {"future": {"tabs": [2]}},
                            {"group": {"tabs": [3], "recent": [0]}}
                        ],
                        "shares": [0.2, 0.5, 0.3]
                    }
                },
                "recent": [2, 0]
            }"#,
        )
        .unwrap();
        let (saved, dropped) = Saved::from_value(&value, |v, _| v.as_u64());
        assert!(dropped);
        let (panes, tabs) = Panes::restore(saved.expect("残りの区画が読める"));
        let old: HashMap<_, _> = tabs.into_iter().collect();
        let active = panes.group(panes.focused()).active().unwrap();
        assert_eq!(old[&active], 3);

        // 先頭の区画が落ちても、元index=1（タブ2）をフォーカスし、次が元index=2（タブ3）になる。
        let value: Value = serde_json::from_str(
            r#"{
                "root": {
                    "split": {
                        "stacked": false,
                        "children": [
                            {"group": {"tabs": "bad", "recent": [0]}},
                            {"group": {"tabs": [2], "recent": [0]}},
                            {"group": {"tabs": [3], "recent": [0]}}
                        ],
                        "shares": [0.2, 0.4, 0.4]
                    }
                },
                "recent": [1, 2, 0]
            }"#,
        )
        .unwrap();
        let (saved, dropped) = Saved::from_value(&value, |v, _| v.as_u64());
        assert!(dropped);
        let (panes, tabs) = Panes::restore(saved.expect("残りの区画が読める"));
        let old: HashMap<_, _> = tabs.into_iter().collect();
        let shown: Vec<_> = panes.shown().map(|id| old[&id]).collect();
        assert_eq!(shown, [2, 3]);

        // 入れ子splitの子がすべて壊れて丸ごと落ちた場合も、後ろの区画のフォーカスを保つ。
        let value: Value = serde_json::from_str(
            r#"{
                "root": {
                    "split": {
                        "stacked": false,
                        "children": [
                            {
                                "split": {
                                    "stacked": true,
                                    "children": [
                                        {"group": {"tabs": "bad", "recent": []}},
                                        {"future": {}}
                                    ],
                                    "shares": [0.5, 0.5]
                                }
                            },
                            {"group": {"tabs": [4], "recent": [0]}},
                            {"group": {"tabs": [5], "recent": [0]}}
                        ],
                        "shares": [0.2, 0.4, 0.4]
                    }
                },
                "recent": [3, 2]
            }"#,
        )
        .unwrap();
        let (saved, dropped) = Saved::from_value(&value, |v, _| v.as_u64());
        assert!(dropped);
        let (panes, tabs) = Panes::restore(saved.expect("残りの区画が読める"));
        let old: HashMap<_, _> = tabs.into_iter().collect();
        let shown: Vec<_> = panes.shown().map(|id| old[&id]).collect();
        assert_eq!(shown, [5, 4]);
    }

    #[test]
    fn 数の合わない比率は区画を捨てた後に流用せず均等にする() {
        // 元の3区画に対して比率が2つしかない状態で1区画が落ちても、90:10を誤適用しない。
        let value: Value = serde_json::from_str(
            r#"{
                "root": {
                    "split": {
                        "stacked": false,
                        "children": [
                            {"group": {"tabs": [1], "recent": [0]}},
                            {"future": {}},
                            {"group": {"tabs": [3], "recent": [0]}}
                        ],
                        "shares": [0.9, 0.1]
                    }
                },
                "recent": [0, 2]
            }"#,
        )
        .unwrap();
        let (saved, dropped) = Saved::from_value(&value, |v, _| v.as_u64());
        assert!(dropped);
        let (panes, tabs) = Panes::restore(saved.expect("残りの区画が読める"));
        let old: HashMap<_, _> = tabs.into_iter().collect();
        let rects: Vec<_> = places(&panes)
            .into_iter()
            .map(|(tab, rect)| (old[&tab], rect))
            .collect();
        assert_eq!(
            rects,
            [(1, [0.0, 0.0, 50.0, 100.0]), (3, [50.0, 0.0, 100.0, 100.0])]
        );
    }
}
