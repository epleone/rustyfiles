//! The bookmarks bar (`crate::bookmarks`, issue 694), under the address bar, as browsers have it: a button per bookmark (a folder of
//! bookmarks opens as a menu), folders and tags dropped on it become bookmarks, and its right-click menu opens, renames, moves and removes
//! them, adds the current folder, and imports or exports the bar as a browser's bookmark file.

use crate::bookmarks::{self, Bookmark, MAX_FOLDER_DEPTH};
use crate::fluent_menu::{Item, Menu, MenuIcon};
use rf_ui::size::{RenameSize, rename_frame};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use super::*;
use rf_ui::tokens::icon;

/// The bar's measures: its height, its buttons' and its text's.
#[derive(Clone, Copy)]
pub(super) struct Measures {
    bar: Pixels,
    button: Pixels,
    text: Pixels,
}

impl Measures {
    /// As high as the tab row, with buttons and text as the tabs' (Settings), or as high as the bar's text needs.
    fn now(window: &Window, cx: &App) -> Self {
        if cx.global::<crate::settings::Settings>().bookmarks_bar_tab_height {
            Measures { bar: theme::titlebar_h(), button: px(28.), text: rems(0.875).to_pixels(window.rem_size()) }
        } else {
            let text = rems(0.875).to_pixels(window.rem_size());
            let button = (text + px(12.)).round();
            Measures { bar: button + px(6.), button, text }
        }
    }
}

/// What is carried while a bookmark is dragged: to another place on the bar, or onto the sidebar's pinned folders (it is pinned).
/// It is drawn as the bookmark's own button, following the pointer.
#[derive(Clone)]
pub(super) struct BookmarkDrag {
    source: BookmarkAt,
    name: SharedString,
    target: Option<String>,
    picture: Option<Arc<RenderImage>>,
    folder: bool,
    m: Measures,
}

impl Render for BookmarkDrag {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let tag = self.target.as_deref().and_then(bookmarks::tag_id);
        let icon: AnyElement = match (&self.picture, self.folder, &self.target) {
            _ if tag.is_some() => tag_dot(tag, &p, cx),
            (Some(picture), _, _) => img(picture.clone()).size(px(16.)).flex_shrink_0().into_any_element(),
            (None, true, _) => Icon::new(L::Folder).size(icon::MD).text_color(theme::kind_color(crate::icons::Category::Folder, p.dark)).into_any_element(),
            (None, false, Some(t)) if bookmarks::local_path(t).is_none() => Icon::new(L::Globe).size(icon::MD).text_color(p.text_secondary).into_any_element(),
            _ => div().size(px(16.)).into_any_element(),
        };
        h_flex()
            .h(self.m.button)
            .px_2()
            .gap_1p5()
            .items_center()
            .rounded(theme::RADIUS_SM)
            .bg(p.card_bg)
            .border_1()
            .border_color(p.accent)
            .shadow_md()
            .text_size(self.m.text)
            .text_color(p.text)
            .child(icon)
            .child(div().max_w(px(180.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(self.name.clone()))
    }
}

/// A bookmarked tag's colour, as big as the other bookmarks' icons (grey: the tag is not there any more).
fn tag_dot(id: Option<u32>, p: &Palette, cx: &App) -> AnyElement {
    let color = id.and_then(|id| cx.global::<crate::tags::Tags>().0.def(id)).map_or(p.text_tertiary, |d| crate::tags::color(d.color));
    h_flex().size(px(16.)).flex_shrink_0().justify_center().child(div().size(px(10.)).rounded_full().bg(color)).into_any_element()
}

/// The tag a bookmark leads to, while there is one.
fn tag_of<'a>(b: &Bookmark, cx: &'a App) -> Option<&'a rf_core::tags::TagDef> {
    let Bookmark::Link { target, .. } = b else { return None };
    cx.global::<crate::tags::Tags>().0.def(bookmarks::tag_id(target)?)
}

/// A bookmark's name as it is shown: a tag's own name in the interface's language, as in the sidebar.
fn shown_name(b: &Bookmark, cx: &App) -> String {
    match tag_of(b, cx) {
        Some(tag) if tag.name == b.name() => crate::i18n::td(&tag.name),
        _ => b.name().to_string(),
    }
}

/// The place in a tab a link leads to: a tag's list or a folder (or file), and `None` for a web address.
fn place_of(target: &str) -> Option<Location> {
    bookmarks::tag_id(target).map(Location::Tag).or_else(|| bookmarks::local_path(target).map(Location::Path))
}

/// The width kept at the bar's end for the » button that lists the bookmarks that do not fit.
const OVERFLOW_W: Pixels = px(28.);

/// With "live" dragging (Settings): what is being dragged over the bar and the place it would take there.
#[derive(Clone)]
pub(super) struct DropPreview {
    /// The bookmark being moved, by its place on the bar; `None`: something new is being put on the bar.
    from: Option<usize>,
    /// Its place among the other bookmarks (the bar without the one being moved).
    to: usize,
    /// What a new one would be (one folder or file; several make a count).
    new: Option<Bookmark>,
    count: usize,
}

// A menu can outlive an edit in another window. Never apply an old row number to a different tree.
#[derive(Clone)]
struct BookmarkAt {
    tree: Arc<Vec<Bookmark>>,
    path: Vec<usize>,
}

fn children_at<'a>(mut list: &'a mut Vec<Bookmark>, path: &[usize]) -> Option<&'a mut Vec<Bookmark>> {
    for &i in path {
        let Bookmark::Folder { children, .. } = list.get_mut(i)? else { return None };
        list = children;
    }
    Some(list)
}

fn folder_at<'a>(mut list: &'a [Bookmark], path: &[usize]) -> Option<&'a [Bookmark]> {
    for &i in path {
        let Bookmark::Folder { children, .. } = list.get(i)? else { return None };
        list = children;
    }
    Some(list)
}

fn folder_depth(item: &Bookmark) -> usize {
    match item {
        Bookmark::Link { .. } => 0,
        Bookmark::Folder { children, .. } => 1 + children.iter().map(folder_depth).max().unwrap_or(0),
    }
}

fn import_fits(items: &[Bookmark], wrap: bool) -> bool {
    items.iter().all(|b| folder_depth(b) + usize::from(wrap) <= MAX_FOLDER_DEPTH)
}

// The source and destination paths both refer to the tree before the move. The slot is
// counted without the moving item, just like the gap the bar shows during a drag.
fn move_index(list: &[Bookmark], source: &[usize], dest: &[usize], slot: Option<usize>, wrap: bool) -> Option<usize> {
    let (&i, parent) = source.split_last()?;
    let item = folder_at(list, parent)?.get(i)?;
    let target = folder_at(list, dest)?;
    let same = parent == dest;
    if same && !wrap {
        return slot.filter(|&to| to != i);
    }
    if dest.starts_with(source) || dest.len() + folder_depth(item) + usize::from(wrap) > MAX_FOLDER_DEPTH {
        return None;
    }
    if !wrap && bookmarks::contains(target, item) {
        return None;
    }
    Some(if same && wrap { i } else { slot.unwrap_or(target.len()) })
}

fn move_bookmark(list: &mut Vec<Bookmark>, source: &[usize], mut dest: Vec<usize>, slot: Option<usize>, new_folder: Option<String>) {
    let Some(index) = move_index(list, source, &dest, slot, new_folder.is_some()) else { return };
    let Some((&i, parent)) = source.split_last() else { return };
    let Some(items) = children_at(list, parent) else { return };
    let mut moved = items.remove(i);
    if let Some(name) = new_folder {
        moved = Bookmark::Folder { name, children: vec![moved] };
    }
    // Removing a sibling before the destination shifts the whole branch one place.
    if dest.starts_with(parent) && let Some(j) = dest.get_mut(parent.len()) && *j > i {
        *j -= 1;
    }
    let target = children_at(list, &dest).expect("the destination is outside the moved branch");
    target.insert(index.min(target.len()), moved);
}

impl BookmarkAt {
    fn row(&self, row: &[usize], from: usize) -> Option<Self> {
        let (&first, rest) = row.split_first()?;
        let mut at = self.clone();
        at.path.push(first.checked_add(from)?);
        at.path.extend_from_slice(rest);
        Some(at)
    }

    fn item(&self) -> Option<&Bookmark> {
        let (&last, parents) = self.path.split_last()?;
        folder_at(&self.tree, parents)?.get(last)
    }

    fn edit(&self, cx: &mut App, change: impl FnOnce(&mut Vec<Bookmark>, &[usize]) + 'static) {
        if Arc::ptr_eq(&self.tree, &bookmarks::items(cx)) {
            let path = self.path.clone();
            bookmarks::update(cx, move |list| change(list, &path));
        }
    }

    fn add(&self, b: Bookmark, cx: &mut App) {
        self.edit(cx, move |list, path| {
            if let Some(folder) = children_at(list, path) {
                bookmarks::insert(folder, None, b);
            }
        });
    }

    fn name_prompt(&self, create: bool, move_to: Option<Vec<usize>>, window: &mut Window, cx: &mut App) {
        use crate::prompt::{Button, Kind};
        let title = if create { t!("Yeni klasör") } else { t!("Yeniden adlandır") };
        let initial = if create { String::new() } else { self.item().map(|b| shown_name(b, cx)).unwrap_or_default() };
        let at = self.clone();
        crate::prompt::show(title, None, Some((initial.clone(), title.to_string())), vec![
            Button::new(t!("Kaydet"), Kind::Primary, move |text, _, cx| {
                let name = text.unwrap_or_default().trim().to_string();
                if name.is_empty() {
                    return Err(t!("Ad boş olamaz").to_string());
                }
                if !Arc::ptr_eq(&at.tree, &bookmarks::items(cx)) {
                    return Err(t!("Liste değişti. Öğeleri yeniden seçin.").to_string());
                }
                if let Some(dest) = move_to.clone() {
                    at.edit(cx, move |tree, from| move_bookmark(tree, from, dest, None, Some(name)));
                } else if create {
                    at.add(Bookmark::Folder { name, children: Vec::new() }, cx);
                } else if name != initial {
                    at.edit(cx, move |list, path| {
                        if let Some((&i, parent)) = path.split_last()
                            && let Some(Bookmark::Link { name: n, .. } | Bookmark::Folder { name: n, .. }) = children_at(list, parent).and_then(|v| v.get_mut(i))
                        {
                            *n = name;
                        }
                    });
                }
                Ok(())
            }),
            Button::cancel(),
        ], window, cx);
    }

    fn move_menu(&self, list: &[Bookmark], path: &[usize], depth: usize) -> Vec<Item> {
        let icon = |l| MenuIcon::Lucide(l);
        let parent = &self.path[..self.path.len() - 1];
        let root = path.is_empty();
        let label = if root { t!("Yer imleri çubuğu") } else { t!("Buraya taşı") };
        let can_move = path != parent && path.len() + depth <= MAX_FOLDER_DEPTH
            && self.item().is_some_and(|item| !bookmarks::contains(list, item));
        let (source, dest) = (self.clone(), path.to_vec());
        let mut rows = vec![Item::action(label, icon(if root { L::Bookmark } else { L::FolderInput }), move |_, cx| {
            let to = dest.clone();
            source.edit(cx, move |tree, from| move_bookmark(tree, from, to, None, None));
        }).enabled(can_move)];
        for (i, b) in list.iter().enumerate() {
            let Bookmark::Folder { name, children } = b else { continue };
            let mut child = path.to_vec();
            child.push(i);
            if child != self.path {
                rows.push(Item::sub(name.clone(), icon(L::Folder), self.move_menu(children, &child, depth)));
            }
        }
        // The first New folder wraps the selection in place, even for a deeply nested bookmark.
        let dest = if root { parent } else { path };
        let enabled = dest.len() + depth < MAX_FOLDER_DEPTH;
        let (source, dest) = (self.clone(), dest.to_vec());
        rows.push(Item::Separator);
        rows.push(Item::action(t!("Yeni klasör"), icon(L::FolderPlus), move |w, cx| {
            source.name_prompt(true, Some(dest.clone()), w, cx);
        }).enabled(enabled));
        rows
    }

    fn remove(&self, cx: &mut App) {
        self.edit(cx, |list, path| {
            if let Some((&i, parent)) = path.split_last()
                && let Some(folder) = children_at(list, parent)
                && i < folder.len()
            {
                folder.remove(i);
            }
        });
    }

    fn ask_remove(&self, window: &mut Window, cx: &mut App) {
        use crate::prompt::{Button, Kind};
        if let Some(Bookmark::Folder { name, children }) = self.item()
            && !children.is_empty()
        {
            let at = self.clone();
            let message = format!("{} — {}\n{} ({})", t!("Yer imleri"), t!("Kaldır"), name, crate::i18n::items(bookmark_count(children)));
            crate::prompt::show(t!("Emin misiniz?"), Some(message), None, vec![
                Button::new(t!("Kaldır"), Kind::Danger, move |_, _, cx| {
                    at.remove(cx);
                    Ok(())
                }),
                Button::cancel(),
            ], window, cx);
        } else {
            self.remove(cx);
        }
    }
}

fn bookmark_count(items: &[Bookmark]) -> usize {
    items.iter().map(|item| match item {
        Bookmark::Link { .. } => 1,
        Bookmark::Folder { children, .. } => 1 + bookmark_count(children),
    }).sum()
}

pub(super) fn direct_links(children: &[Bookmark]) -> impl Iterator<Item = &str> {
    children.iter().filter_map(|b| match b {
        Bookmark::Link { target, .. } => Some(target.as_str()),
        Bookmark::Folder { .. } => None,
    })
}

fn show_bookmarks(me: WeakEntity<Workspace>, tree: Arc<Vec<Bookmark>>, parent: Vec<usize>, from: usize,
    pos: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let root = BookmarkAt { tree, path: parent };
    let list = match root.item() {
        Some(Bookmark::Folder { children, .. }) => children,
        None if root.path.is_empty() => root.tree.as_ref(),
        _ => return,
    };
    let Some(rows) = list.get(from..) else { return };
    let menu = Menu { quick: Vec::new(), items: bookmark_items(me.clone(), rows, cx) };
    let m = Measures::now(window, cx);
    crate::fluent_menu::show_inline(menu, pos, Rc::new(move |mut row, indices, p, cx| {
        let Some(at) = root.row(indices, from) else { return row };
        let Some(b) = at.item() else { return row };
        for button in [MouseButton::Right, MouseButton::Middle] {
            let (me, at) = (me.clone(), at.clone());
            row = row.on_mouse_down(button, move |ev, window, cx| {
                cx.stop_propagation();
                crate::fluent_menu::close(window, cx);
                if !Arc::ptr_eq(&at.tree, &bookmarks::items(cx)) {
                    return;
                }
                let _ = me.update(cx, |ws, cx| {
                    if button == MouseButton::Middle {
                        if let Some(item) = at.item() {
                            ws.middle_bookmark(item, ev.modifiers.shift, window, cx);
                        }
                    } else {
                        ws.bookmark_menu(at.clone(), false, ev.position, window, cx);
                    }
                });
            });
        }
        let drag = BookmarkDrag {
            source: at.clone(),
            name: shown_name(b, cx).into(),
            target: if let Bookmark::Link { target, .. } = b { Some(target.clone()) } else { None },
            picture: None,
            folder: matches!(b, Bookmark::Folder { .. }),
            m,
        };
        let row = row.on_drag(drag, |d: &BookmarkDrag, _, _, cx| cx.new(|_| d.clone()));
        drop_row(row, at, true, p)
    }), window, cx);
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DropZone {
    Before,
    Inside,
    After,
}

fn drop_zone(offset: f32, extent: f32, folder: bool) -> DropZone {
    if folder && offset >= extent * 0.25 && offset < extent * 0.75 {
        DropZone::Inside
    } else if offset < extent * 0.5 {
        DropZone::Before
    } else {
        DropZone::After
    }
}

// The bar runs horizontally and menu rows vertically. Both use the same insertion rules.
fn destination(path: &[usize], zone: DropZone, source: Option<&[usize]>) -> (Vec<usize>, Option<usize>) {
    if zone == DropZone::Inside {
        return (path.to_vec(), None);
    }
    let (&i, parent) = path.split_last().expect("a bookmark row has an index");
    let mut slot = i + usize::from(zone == DropZone::After);
    if let Some((&from, old_parent)) = source.and_then(|s| s.split_last())
        && parent == old_parent && from < slot
    {
        slot -= 1;
    }
    (parent.to_vec(), Some(slot))
}

impl BookmarkDrag {
    fn drop_at(&self, dest: Vec<usize>, slot: Option<usize>, window: &mut Window, cx: &mut App) {
        self.source.edit(cx, move |tree, from| move_bookmark(tree, from, dest, slot, None));
        crate::fluent_menu::close(window, cx);
    }
}

fn drop_row(row: Stateful<Div>, at: BookmarkAt, vertical: bool, p: &Palette) -> Stateful<Div> {
    let bounds = Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let measured = bounds.clone();
    let row = row.relative().child(canvas(move |b, _, _| measured.set(b), |_, _, _, _| {}).absolute().inset_0().size_full());
    let rtl = !vertical && gpui::layout_rtl();
    let folder = matches!(at.item(), Some(Bookmark::Folder { .. }));
    let zone = move |w: &Window| {
        let b = bounds.get();
        let pos = w.mouse_position();
        let (offset, extent) = if vertical {
            (pos.y - b.top(), b.size.height)
        } else {
            (if rtl { b.right() - pos.x } else { pos.x - b.left() }, b.size.width)
        };
        drop_zone(offset.into(), extent.into(), folder)
    };
    let (accent, selected) = (p.accent, p.selection);
    let highlight = {
        let zone = zone.clone();
        move |st: StyleRefinement, w: &Window| match zone(w) {
            DropZone::Inside => st.bg(selected),
            DropZone::Before if vertical => st.border_t_2().border_color(accent),
            DropZone::After if vertical => st.border_b_2().border_color(accent),
            edge if (edge == DropZone::Before) != rtl => st.border_l_2().border_color(accent),
            _ => st.border_r_2().border_color(accent),
        }
    };
    let path = at.path.clone();
    let target_tree = at.tree.clone();
    let mark = highlight.clone();
    let hit = zone.clone();
    let over = at.clone();
    let hover = zone.clone();
    let row = row.drag_over::<BookmarkDrag>(move |st, drag, w, _| {
        let from = &drag.source.path;
        let (dest, slot) = destination(&over.path, hover(w), Some(from));
        if Arc::ptr_eq(&over.tree, &drag.source.tree) && move_index(&over.tree, from, &dest, slot, false).is_some() {
            mark(st, w)
        } else {
            st
        }
    })
        .on_drop(move |drag: &BookmarkDrag, w, cx| {
            if Arc::ptr_eq(&target_tree, &drag.source.tree) {
                let (dest, slot) = destination(&path, hit(w), Some(&drag.source.path));
                drag.drop_at(dest, slot, w, cx);
            }
        });
    if vertical {
        return row;
    }
    let insert = move |items: Vec<Bookmark>, w: &Window, cx: &mut App| {
        let (dest, slot) = destination(&at.path, zone(w), None);
        at.edit(cx, move |tree, _| {
            if let Some(list) = children_at(tree, &dest) {
                let index = slot.unwrap_or(list.len());
                for item in items.into_iter().rev() {
                    bookmarks::insert(list, Some(index), item);
                }
            }
        });
    };
    let (pin, tag) = (insert.clone(), insert.clone());
    let (pin_mark, tag_mark) = (highlight.clone(), highlight.clone());
    row.drag_over::<PinDrag>(move |st, _, w, _| pin_mark(st, w))
        .on_drop(move |d: &PinDrag, w, cx| pin(vec![Bookmark::for_path(&d.path)], w, cx))
        .drag_over::<TagDrag>(move |st, _, w, _| tag_mark(st, w))
        .on_drop(move |d: &TagDrag, w, cx| tag(vec![d.bookmark.clone()], w, cx))
        .drag_over::<ExternalPaths>(move |st, _, w, _| highlight(st, w))
        .on_drop(move |d: &ExternalPaths, w, cx| insert(d.paths().iter().map(|p| Bookmark::for_path(p)).collect(), w, cx))
}

impl Workspace {
    /// Whether this window has the bar: the setting is on, and in the Open / Save dialog its own setting too.
    pub(super) fn has_bookmarks_bar(&self, cx: &App) -> bool {
        let s = cx.global::<crate::settings::Settings>();
        s.bookmarks_bar && (self.picker.is_none() || s.bookmarks_bar_in_dialogs)
    }

    /// The bar, when `has_bookmarks_bar`.
    pub(super) fn render_bookmarks_bar(&mut self, p: &Palette, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.has_bookmarks_bar(cx) {
            return None;
        }
        let s = cx.global::<crate::settings::Settings>();
        let explorer_look = s.windows_file_explorer_theme;
        let live = s.bookmarks_live_drag;
        let m = Measures::now(window, cx);
        let items = bookmarks::items(cx);
        // (a drag that ended anywhere but on the bar leaves nothing behind)
        if !live || !cx.has_active_drag() || self.bookmark_drop.as_ref().is_some_and(|pv| pv.from.is_some_and(|f| f >= items.len())) {
            self.bookmark_drop = None;
        }
        let drop_bg = p.selection;
        let mut bar = h_flex()
            .id("bookmarks-bar")
            .relative()
            .w_full()
            .h(m.bar)
            .flex_shrink_0()
            .px_2()
            .gap_0p5()
            .items_center()
            .overflow_hidden()
            .text_size(m.text)
            .text_color(p.text)
            .when(explorer_look, |d| d.bg(p.toolbar_bg))
            .border_b_1()
            // (the command bar's top edge when it comes right under: the same grey as its other edges)
            .border_color(self.bar_border(p, explorer_look))
            // (without live dragging: the whole bar tinted, and a line by the bookmark it goes next to)
            .when(!live, |d| {
                d.drag_over::<ExternalPaths>(move |st, _, _, _| st.bg(drop_bg))
                    .drag_over::<BookmarkDrag>(move |st, _, _, _| st.bg(drop_bg))
                    .drag_over::<PinDrag>(move |st, _, _, _| st.bg(drop_bg))
                    .drag_over::<TagDrag>(move |st, _, _, _| st.bg(drop_bg))
            })
            // live: what comes over the bar gets a place on it, which follows the pointer (`bookmark_drop_over`)
            .when(live, |d| {
                d.on_drag_move::<BookmarkDrag>(cx.listener(|this, ev: &DragMoveEvent<BookmarkDrag>, _, cx| {
                    let inside = ev.bounds.contains(&ev.event.position);
                    let source = ev.drag(cx).source.clone();
                    let from = (source.path.len() == 1).then(|| source.path[0]);
                    this.bookmark_drop_track(inside, from, || {
                        let preview = source.item().map(|item| match item {
                            Bookmark::Folder { name, .. } => Bookmark::Folder { name: name.clone(), children: Vec::new() },
                            link => link.clone(),
                        });
                        (preview, 1)
                    }, cx);
                }))
                .on_drag_move::<PinDrag>(cx.listener(|this, ev: &DragMoveEvent<PinDrag>, _, cx| {
                    let inside = ev.bounds.contains(&ev.event.position);
                    let path = ev.drag(cx).path.clone();
                    this.bookmark_drop_track(inside, None, || (Some(Bookmark::for_path(&path)), 1), cx);
                }))
                .on_drag_move::<TagDrag>(cx.listener(|this, ev: &DragMoveEvent<TagDrag>, _, cx| {
                    let inside = ev.bounds.contains(&ev.event.position);
                    let tag = ev.drag(cx).bookmark.clone();
                    this.bookmark_drop_track(inside, None, || (Some(tag), 1), cx);
                }))
                .on_drag_move::<ExternalPaths>(cx.listener(|this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                    let inside = ev.bounds.contains(&ev.event.position);
                    let paths = ev.drag(cx).paths().to_vec();
                    this.bookmark_drop_track(inside, None, || (paths.first().map(|p| Bookmark::for_path(p)), paths.len()), cx);
                }))
            })
            // Let go of on the bar: folders and files (from the list, the desktop, Explorer), the sidebar's pinned folders and tags become
            // bookmarks, a bookmark changes place. Where: the place shown while dragging, else the bar's end (without live dragging, a
            // bookmark takes what is let go of on it).
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                let at = this.bookmark_drop.take().filter(|pv| pv.from.is_none()).map(|pv| pv.to);
                let list: Vec<Bookmark> = paths.paths().iter().map(|p| Bookmark::for_path(p)).collect();
                bookmarks::update(cx, move |b| {
                    let at = at.unwrap_or(b.len()).min(b.len());
                    for item in list.into_iter().rev() {
                        bookmarks::insert(b, Some(at), item);
                    }
                });
            }))
            .on_drop(cx.listener(|this, d: &BookmarkDrag, window, cx| {
                let at = this.bookmark_drop.take().map(|pv| pv.to).unwrap_or(d.source.tree.len());
                d.drop_at(Vec::new(), Some(at), window, cx);
            }))
            .on_drop(cx.listener(|this, d: &PinDrag, _, cx| {
                let at = this.bookmark_drop.take().filter(|pv| pv.from.is_none()).map(|pv| pv.to);
                let b = Bookmark::for_path(&d.path);
                bookmarks::update(cx, move |list| bookmarks::insert(list, at, b));
            }))
            .on_drop(cx.listener(|this, d: &TagDrag, _, cx| {
                let at = this.bookmark_drop.take().filter(|pv| pv.from.is_none()).map(|pv| pv.to);
                let b = d.bookmark.clone();
                bookmarks::update(cx, move |list| bookmarks::insert(list, at, b));
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, ev: &MouseDownEvent, window, cx| this.bookmarks_bar_menu(None, ev.position, window, cx)));
        let preview = self.bookmark_drop.clone();
        if items.is_empty() && preview.is_none() && !bookmarks::is_loading(cx) {
            bar = bar.child(
                div()
                    .px_1()
                    .text_xs()
                    .text_color(p.text_tertiary)
                    .whitespace_nowrap()
                    .child(t!("Klasörleri saklamak için buraya sürükleyin ya da yer imlerini içe aktarmak için sağ tıklayın")),
            );
        }
        // the bookmarks in their order; while something is dragged over the bar (live), without the one being moved and with a
        // place left for what is dragged
        let others: Vec<usize> = (0..items.len()).filter(|&i| preview.as_ref().is_none_or(|pv| pv.from != Some(i))).collect();
        let n = others.len();
        // Bookmarks that do not fit, as in a browser: those from `fit` on are left out of sight and listed by a » button at the
        // bar's end. Which ones is measured after each painting (where every button ends against the bar's end); while something is
        // dragged over the bar every one is shown, as the places shown while dragging are counted among all of them.
        let fit = if preview.is_some() { None } else { self.bookmarks_fit.filter(|&f| f < items.len()) };
        let edges: Rc<RefCell<Vec<Option<Pixels>>>> = Rc::new(RefCell::new(vec![None; items.len()]));
        let rtl = gpui::layout_rtl();
        for k in 0..=n {
            if let Some(pv) = &preview
                && pv.to.min(n) == k
            {
                let hole = self.bookmark_hole(pv, &items, m, p, cx);
                bar = bar.child(hole);
            }
            if let Some(&i) = others.get(k) {
                let slot = live.then_some((k, k + 1 == n));
                let edge = edges.clone();
                let button = div()
                    .relative()
                    .flex_shrink_0()
                    .when(fit.is_some_and(|f| i >= f), |d| d.invisible())
                    .child(self.bookmark_button(i, &items[i], slot, m, p, cx))
                    .child(canvas(move |b, _, _| edge.borrow_mut()[i] = Some(end_along(b, rtl)), |_, _, _, _| {}).absolute().top_0().left_0().size_full());
                bar = bar.child(button);
            }
        }
        // (last, so the buttons have been placed: what fits is worked out from where they are)
        let me = cx.entity().downgrade();
        let measuring = preview.is_none();
        bar = bar.child(
            canvas(
                move |bounds, window, cx| {
                    if !measuring {
                        return;
                    }
                    let end = end_along(bounds, rtl) - px(8.);
                    let fits = bookmarks_that_fit(&edges.borrow(), end, OVERFLOW_W);
                    let _ = me.update(cx, |ws, cx| {
                        if ws.bookmarks_fit != fits {
                            ws.bookmarks_fit = fits;
                            cx.notify();
                            window.request_animation_frame();
                        }
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );
        if let Some(f) = fit {
            bar = bar.child(self.bookmarks_overflow_button(f, m, p, cx));
        }
        Some(bar.into_any_element())
    }

    /// The » button at the bar's end, when bookmarks from `from` on do not fit: a click lists them (their folders as submenus).
    fn bookmarks_overflow_button(&mut self, from: usize, m: Measures, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        rf_ui::a11y::menu_button(h_flex().id("bookmarks-overflow"), t!("Daha fazla yer imi"), true)
            .absolute()
            // (an absolute element with a side of its own is not mirrored: it would lie on the first bookmark)
            .map(|d| if gpui::layout_rtl() { d.left(px(4.)) } else { d.right(px(4.)) })
            .top((m.bar - m.button) / 2.)
            .h(m.button)
            .w(OVERFLOW_W - px(4.))
            .justify_center()
            .items_center()
            .rounded(theme::RADIUS_SM)
            .cursor_pointer()
            .hover(|st| st.bg(p.hover))
            .active(|st| st.bg(p.pressed))
            .text_color(p.text_secondary)
            // two chevrons, one over the other, as big as a bookmark's icon (browsers draw it so): a "»" in the bar's text was a speck,
            // and a bigger one sat low, as the glyph does in its line
            .child(Icon::new(L::ChevronRight).size(icon::MD).text_color(p.text_secondary))
            .child(div().ml(px(-10.)).child(Icon::new(L::ChevronRight).size(icon::MD).text_color(p.text_secondary)))
            .tooltip(|_, cx| rf_ui::tooltip::label(t!("Daha fazla yer imi"), cx))
            .on_click(cx.listener(move |_, ev: &ClickEvent, window, cx| {
                let items = bookmarks::items(cx);
                let pos = point(ev.position().x - px(8.), ev.position().y + px(16.));
                show_bookmarks(cx.entity().downgrade(), items, Vec::new(), from, pos, window, cx);
            }))
            .into_any_element()
    }

    /// A bookmark's icon: a folder of bookmarks', the folder's (or file's) own as Windows draws it, a tag's colour, a web address's.
    fn bookmark_icon(&mut self, b: &Bookmark, p: &Palette, cx: &mut Context<Self>) -> (AnyElement, Option<Arc<RenderImage>>) {
        let folder_color = theme::kind_color(crate::icons::Category::Folder, p.dark);
        match b {
            // (the theme's picture for folders, when it has one, as in the file list)
            Bookmark::Folder { .. } => {
                let file = crate::themes::folder_icon_file(false);
                match file.and_then(|f| self.images.update(cx, |im, cx| im.theme_icon(f, crate::image_cache::ui_px(16), cx))) {
                    Some(picture) => (img(picture.clone()).size(px(16.)).flex_shrink_0().into_any_element(), Some(picture)),
                    None => (Icon::new(L::Folder).size(icon::MD).text_color(folder_color).into_any_element(), None),
                }
            }
            Bookmark::Link { target, .. } => match bookmarks::local_path(target) {
                Some(path) => match self.images.update(cx, |im, cx| im.shell_icon_ui(&path.to_string_lossy(), 16, cx)) {
                    Some(picture) => (img(picture.clone()).size(px(16.)).flex_shrink_0().into_any_element(), Some(picture)),
                    None => (Icon::new(L::Folder).size(icon::MD).text_color(folder_color).into_any_element(), None),
                },
                None => match bookmarks::tag_id(target) {
                    tag @ Some(_) => (tag_dot(tag, p, cx), None),
                    None => (Icon::new(L::Globe).size(icon::MD).text_color(p.text_secondary).into_any_element(), None),
                },
            },
        }
    }

    /// The place what is dragged would take (live dragging): the moved bookmark, or the new one, faded on a tinted ground.
    fn bookmark_hole(&mut self, pv: &DropPreview, items: &[Bookmark], m: Measures, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let shown = match pv.from {
            Some(f) => items.get(f),
            None => pv.new.as_ref(),
        };
        let (icon, name): (AnyElement, SharedString) = match (shown, pv.count) {
            (Some(b), 1) => (self.bookmark_icon(b, p, cx).0, shown_name(b, cx).into()),
            (_, count) => (Icon::new(L::Bookmark).size(icon::MD).text_color(p.accent).into_any_element(), crate::i18n::items(count).into()),
        };
        h_flex()
            .id("bookmark-hole")
            .h(m.button)
            .px_2()
            .gap_1p5()
            .items_center()
            .flex_shrink_0()
            .rounded(theme::RADIUS_SM)
            .bg(p.selection)
            .border_1()
            .border_color(p.selection_border)
            .child(div().opacity(0.45).child(icon))
            .child(div().opacity(0.45).max_w(px(180.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
            .into_any_element()
    }

    /// Something dragged came onto the bar (its place is shown: the moved bookmark's own, or the bar's end until it is over a
    /// bookmark) or left it (a new one's place goes away, a moved bookmark's goes back where it was).
    fn bookmark_drop_track(&mut self, inside: bool, from: Option<usize>, new: impl FnOnce() -> (Option<Bookmark>, usize), cx: &mut Context<Self>) {
        match (&mut self.bookmark_drop, inside) {
            (None, true) => {
                let n = bookmarks::items(cx).len();
                let (new, count) = new();
                self.bookmark_drop = Some(DropPreview { from, to: from.unwrap_or(n), new, count });
                cx.notify();
            }
            (Some(pv), false) => match pv.from {
                Some(f) if pv.to != f => {
                    pv.to = f;
                    cx.notify();
                }
                Some(_) => {}
                None => {
                    self.bookmark_drop = None;
                    cx.notify();
                }
            },
            _ => {}
        }
    }

    /// The pointer, dragging something, is over the bookmark at place `k` among the others (`last`: the one at the bar's end, which takes
    /// the rest of the bar): once past its middle, what is dragged takes the place on its other side. (Past its middle, not just over
    /// it: bookmarks of different widths would otherwise trade places back and forth under a pointer that stands still.)
    fn bookmark_drop_over(&mut self, k: usize, last: bool, folder: bool, bounds: Bounds<Pixels>, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(pv) = self.bookmark_drop.as_mut() else { return };
        if pos.y < bounds.top() - px(2.) || pos.y > bounds.bottom() + px(2.) {
            return;
        }
        if folder && drop_zone((pos.x - bounds.left()).into(), bounds.size.width.into(), true) == DropZone::Inside {
            return;
        }
        let Some(to) = place_over(k, last, pv.to, bounds, pos.x, gpui::layout_rtl()) else { return };
        if to != pv.to {
            pv.to = to;
            cx.notify();
        }
    }

    /// Bookmark `i`'s button; `slot`, with live dragging: its place among the others and whether it is the last.
    fn bookmark_button(&mut self, i: usize, b: &Bookmark, slot: Option<(usize, bool)>, m: Measures, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let (icon, picture) = self.bookmark_icon(b, p, cx);
        let is_folder = matches!(b, Bookmark::Folder { .. });
        let name = shown_name(b, cx);
        let tip: SharedString = match b {
            Bookmark::Link { target, .. } => tag_of(b, cx).map_or_else(|| target.clone(), |tag| crate::i18n::td(&tag.name)).into(),
            Bookmark::Folder { children, .. } => crate::organizer::plural(children.len(), t!("1 yer imi"), t!("{n} yer imi")).into(),
        };
        let at = BookmarkAt { tree: bookmarks::items(cx), path: vec![i] };
        let drag = BookmarkDrag {
            source: at.clone(),
            name: name.clone().into(),
            target: if let Bookmark::Link { target, .. } = b { Some(target.clone()) } else { None },
            picture,
            folder: is_folder,
            m,
        };
        // (the name being edited: a text field in its place, with the bar's text, in a box that shows it, as a name edited in the list)
        let renaming = self.bookmark_rename.as_ref().is_some_and(|(at, _, _)| *at == i);
        let label: AnyElement = match &self.bookmark_rename {
            Some((at, input, _)) if *at == i => rename_frame(p.card_bg, p.accent)
                .w(px(180.))
                .h(m.button - px(4.))
                .flex()
                .items_center()
                .px(rf_ui::tokens::space::XS)
                .text_size(m.text)
                .text_color(p.text)
                // (a press in it is for the text: it neither drags nor opens the bookmark)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                // Escape leaves the name as it was
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.bookmark_rename = None;
                        cx.notify();
                    }
                }))
                .child(RenameSize::label(m.text).single(crate::text_menu::input(input).appearance(false)))
                .into_any_element(),
            _ => div().max_w(px(180.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(name.clone()).into_any_element(),
        };
        let mut button = rf_ui::a11y::button(h_flex().id(("bookmark", i)), name.clone())
            .h(m.button)
            .px(if renaming { px(4.) } else { px(8.) })
            .gap_1p5()
            .items_center()
            .flex_shrink_0()
            .rounded(theme::RADIUS_SM)
            .cursor_pointer()
            .hover(|st| st.bg(p.hover))
            .active(|st| st.bg(p.pressed))
            .tooltip(move |_, cx| rf_ui::tooltip::text(&tip, cx))
            .child(icon)
            .child(label)
            // dragged along the bar it changes place; onto the sidebar's pinned folders it is pinned
            .on_drag(drag, |d: &BookmarkDrag, _, _, cx| cx.new(|_| d.clone()));
        if let Some((k, last)) = slot {
            button = button
                .on_drag_move::<BookmarkDrag>(cx.listener(move |this, ev: &DragMoveEvent<BookmarkDrag>, _, cx| this.bookmark_drop_over(k, last, is_folder, ev.bounds, ev.event.position, cx)))
                .on_drag_move::<PinDrag>(cx.listener(move |this, ev: &DragMoveEvent<PinDrag>, _, cx| this.bookmark_drop_over(k, last, is_folder, ev.bounds, ev.event.position, cx)))
                .on_drag_move::<TagDrag>(cx.listener(move |this, ev: &DragMoveEvent<TagDrag>, _, cx| this.bookmark_drop_over(k, last, is_folder, ev.bounds, ev.event.position, cx)))
                .on_drag_move::<ExternalPaths>(cx.listener(move |this, ev: &DragMoveEvent<ExternalPaths>, _, cx| this.bookmark_drop_over(k, last, is_folder, ev.bounds, ev.event.position, cx)));
        }
        drop_row(button, at, false, p)
            .when(is_folder, |d| d.child(Icon::new(L::ChevronDown).size(icon::XS).text_color(p.text_secondary)))
            // a click opens it here (Ctrl, or the setting: in a new tab), a folder of bookmarks drops its menu
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                // (a click into its own name being edited is for the text field)
                if this.bookmark_rename.as_ref().is_some_and(|(at, _, _)| *at == i) {
                    return;
                }
                let items = bookmarks::items(cx);
                let Some(clicked) = items.get(i) else { return };
                match clicked {
                    Bookmark::Link { target, .. } if ev.modifiers().control => this.open_bookmark(target, Some(ev.modifiers().shift), window, cx),
                    Bookmark::Link { target, .. } => this.click_bookmark(target, ev.modifiers().shift, ev.click_count(), window, cx),
                    Bookmark::Folder { .. } => {
                        let pos = point(ev.position().x - px(8.), ev.position().y + px(16.));
                        show_bookmarks(cx.entity().downgrade(), items, vec![i], 0, pos, window, cx);
                    }
                }
            }))
            // the middle button: in a new tab, as in a browser
            .on_mouse_down(MouseButton::Middle, cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                let items = bookmarks::items(cx);
                if let Some(b) = items.get(i) {
                    this.middle_bookmark(b, ev.modifiers.shift, window, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.bookmarks_bar_menu(Some(i), ev.position, window, cx);
            }))
            .into_any_element()
    }

    fn middle_bookmark(&mut self, b: &Bookmark, shift: bool, window: &mut Window, cx: &mut Context<Self>) {
        use crate::prompt::{Button, Kind};
        let children = match b {
            Bookmark::Link { target, .. } => return self.open_bookmark(target, Some(shift), window, cx),
            Bookmark::Folder { children, .. } if self.picker.is_none() => children,
            _ => return,
        };
        let targets: Vec<_> = direct_links(children).map(str::to_owned).collect();
        if targets.is_empty() {
            return;
        }
        // Check paths off the UI thread. Open tabs in bookmark order even when a network drive is slow.
        let probe = cx.background_spawn(async move {
            targets.into_iter().map(|target| match place_of(&target) {
                Some(Location::Path(path)) if path.is_file() => Err(target),
                Some(loc) => Ok(loc),
                None => Err(target),
            }).collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let places = probe.await;
            let count = places.len();
            let external = places.iter().filter(|place| place.is_err()).count();
            let confirm = (count > 15 || external > 0).then(|| {
                let mut what = format!("{} {}", crate::i18n::items(count), t!("aynı anda açılacak."));
                if external > 0 {
                    what.push_str(&format!("\n{} — {} ({})", t!("Şununla aç"), t!("Varsayılan uygulamalar"), crate::i18n::items(external)));
                    for target in places.iter().filter_map(|place| place.as_ref().err()).take(3) {
                        what.push_str(&format!("\n{target}"));
                    }
                    if external > 3 {
                        what.push_str("\n…");
                    }
                }
                what
            });
            let _ = this.update_in(cx, |ws, window, cx| {
                let me = cx.entity().downgrade();
                let open = move |ws: &mut Workspace, w: &mut Window, cx: &mut Context<Workspace>| {
                    for place in &places {
                        match place {
                            Ok(loc) => ws.open_tab_as_set(loc.clone(), shift, w, cx),
                            Err(target) => ws.open_bookmark(target, Some(shift), w, cx),
                        }
                    }
                };
                let Some(what) = confirm else { return open(ws, window, cx) };
                crate::prompt::show(t!("Öğeler açılsın mı?"), Some(what), None, vec![
                    Button::new(t!("Aç"), Kind::Primary, move |_, w, cx| {
                        let _ = me.update(cx, |ws, cx| open(ws, w, cx));
                        Ok(())
                    }),
                    Button::cancel(),
                ], window, cx);
            });
        }).detach();
    }

    /// A plain click on a bookmark: in this tab, or in a new one with Settings → "Open bookmarks in a new tab" on (issue 4478).
    fn click_bookmark(&mut self, target: &str, shift: bool, clicks: usize, window: &mut Window, cx: &mut Context<Self>) {
        let on = cx.global::<crate::settings::Settings>().bookmarks_in_new_tab;
        let in_tab = place_of(target).is_some_and(|loc| self.click_opens_tab(on, &loc, cx));
        // (the second click of a double click: its tab was left behind by the first, and one is enough)
        if in_tab && clicks > 1 {
            return;
        }
        self.open_bookmark(target, in_tab.then_some(shift), window, cx);
    }

    /// Opens a bookmark: a folder or a tag in this tab (or a new one), a file with its program, a web address in the browser.
    /// `new_tab`: `None` opens it in the active tab, `Some(shift)` in a new tab placed as the setting says (see `open_tab_as_set`).
    pub(super) fn open_bookmark(&mut self, target: &str, new_tab: Option<bool>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = bookmarks::tag_id(target) {
            // (the Open / Save dialog has no tabs to add)
            match new_tab.filter(|_| self.picker.is_none()) {
                Some(shift) => self.open_tab_as_set(Location::Tag(id), shift, window, cx),
                None => self.active_tab().update(cx, |tab, cx| tab.open_place(Location::Tag(id), cx)),
            }
            return;
        }
        match bookmarks::local_path(target) {
            Some(path) => {
                // The Open / Save dialog has no tabs to add, and a file there is what is being chosen, not something to start.
                let dialog = self.picker.is_some();
                let new_tab = new_tab.filter(|_| !dialog);
                // Probe and shell-open off the UI thread so unreachable shares or slow disks never freeze the window.
                let target_tab = new_tab.is_none().then(|| {
                    let tab = self.active_tab();
                    (tab.downgrade(), tab.read(cx).location().clone())
                });
                let probe = path.clone();
                let is_file = cx.background_spawn(async move {
                    let is_file = probe.is_file();
                    if is_file && !dialog {
                        if let Err(e) = rf_win::shell::open(&probe) {
                            log::warn!("bookmark: {e:#}");
                        }
                    }
                    is_file
                });
                cx.spawn_in(window, async move |this, cx| {
                    let is_file = is_file.await;
                    if is_file && !dialog {
                        return;
                    }
                    let _ = this.update_in(cx, |ws, window, cx| {
                        if is_file {
                            if let Some((tab, start_loc)) = target_tab
                                && let Some(tab) = tab.upgrade()
                                && tab.read(cx).location() == &start_loc
                            {
                                crate::picker::pick_address_file(ws, tab, path, window, cx);
                            }
                            return;
                        }
                        let loc = Location::Path(path);
                        if let Some(shift) = new_tab {
                            ws.open_tab_as_set(loc, shift, window, cx);
                        } else if let Some((tab, start_loc)) = target_tab
                            && let Some(tab) = tab.upgrade()
                            && tab.read(cx).location() == &start_loc
                        {
                            tab.update(cx, |v, cx| v.open_place(loc, cx));
                        }
                    });
                })
                .detach();
            }
            None => {
                let url = PathBuf::from(target);
                cx.background_spawn(async move {
                    if let Err(e) = rf_win::shell::open(&url) {
                        log::warn!("bookmark: {e:#}");
                    }
                })
                .detach();
            }
        }
    }

    /// The right-click menu of the bar, or of its bookmark `ix`; also the command bar's, which shows the bar again when it is hidden.
    pub(super) fn bookmarks_bar_menu(&mut self, ix: Option<usize>, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let at = BookmarkAt { tree: bookmarks::items(cx), path: ix.into_iter().collect() };
        self.bookmark_menu(at, true, pos, window, cx);
    }

    fn bookmark_menu(&mut self, at: BookmarkAt, on_bar: bool, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity().downgrade();
        let icon = |l: L| MenuIcon::Lucide(l);
        let mut v: Vec<Item> = Vec::new();
        let shown = cx.global::<crate::settings::Settings>().bookmarks_bar;
        if !shown {
            v.push(Item::action(t!("Yer imleri çubuğunu göster"), icon(L::Bookmark), |_, cx| crate::settings::update(cx, |s| s.bookmarks_bar = true)));
            v.push(Item::Separator);
        }
        let here = self.active_tab().read(cx).location().path().map(Path::to_path_buf);
        if let Some(b) = at.item() {
            if let Bookmark::Link { target, .. } = b {
                let (m, t) = (me.clone(), target.clone());
                v.push(Item::action(t!("Aç"), icon(L::SquareArrowOutUpRight), move |w, cx| {
                    let _ = m.update(cx, |ws, cx| ws.open_bookmark(&t, None, w, cx));
                }));
                if place_of(target).is_some() {
                    let (m, t) = (me.clone(), target.clone());
                    v.push(Item::action(t!("Yeni sekmede aç"), icon(L::Plus), move |w, cx| {
                        let _ = m.update(cx, |ws, cx| ws.open_bookmark(&t, Some(false), w, cx));
                    }));
                }
            }
            if let Bookmark::Folder { name, children } = b {
                if self.picker.is_none() {
                    let (m, folder) = (me.clone(), at.clone());
                    let count = direct_links(children).count();
                    let label = format!("{} ({})", t!("Aç"), count);
                    v.push(Item::action(label, icon(L::SquarePlus), move |w, cx| {
                        if let Some(b) = folder.item() {
                            let _ = m.update(cx, |ws, cx| ws.middle_bookmark(b, false, w, cx));
                        }
                    }).enabled(count > 0));
                    if cx.global::<crate::settings::Settings>().tab_groups {
                        v.push(self.bookmark_group_item(name, children, cx));
                    }
                }
                let folder = at.clone();
                v.push(Item::action(t!("Yeni klasör"), icon(L::FolderPlus), move |w, cx| folder.name_prompt(true, None, w, cx))
                    .enabled(at.path.len() < MAX_FOLDER_DEPTH));
                if let Some(path) = here.clone() {
                    let folder = at.clone();
                    let item = Bookmark::for_path(&path);
                    let enabled = !bookmarks::contains(children, &item);
                    v.push(Item::action(t!("Açık klasörü bu gruba ekle"), icon(L::Bookmark), move |_, cx| {
                        folder.add(item.clone(), cx);
                    }).enabled(enabled));
                }
                v.push(Item::Separator);
            }
            v.push(Item::sub(t!("Klasöre taşı"), icon(L::FolderInput), at.move_menu(&at.tree, &[], folder_depth(b))));
            let target = at.clone();
            let m = me.clone();
            v.push(Item::action(t!("Yeniden adlandır"), icon(L::PencilLine), move |w, cx| {
                if on_bar && Arc::ptr_eq(&target.tree, &bookmarks::items(cx)) {
                    let _ = m.update(cx, |ws, cx| ws.start_bookmark_rename(target.path[0], w, cx));
                } else if !on_bar {
                    target.name_prompt(false, None, w, cx);
                }
            }));
            if let Some((&i, parent)) = at.path.split_last() && let Some(siblings) = folder_at(&at.tree, parent) {
                let (before, after) = if !parent.is_empty() {
                    ((t!("Yukarı taşı"), L::ArrowUp), (t!("Aşağı taşı"), L::ArrowDown))
                } else if gpui::layout_rtl() {
                    ((t!("Sağa taşı"), L::ArrowRight), (t!("Sola taşı"), L::ArrowLeft))
                } else {
                    ((t!("Sola taşı"), L::ArrowLeft), (t!("Sağa taşı"), L::ArrowRight))
                };
                for ((label, arrow), to) in [(before, i.checked_sub(1)), (after, Some(i + 1))] {
                    if let Some(to) = to.filter(|&to| to < siblings.len()) {
                        let (target, dest) = (at.clone(), parent.to_vec());
                        v.push(Item::action(label, icon(arrow), move |_, cx| {
                            let dest = dest.clone();
                            target.edit(cx, move |tree, from| move_bookmark(tree, from, dest, Some(to), None));
                        }));
                    }
                }
            }
            let target = at.clone();
            let remove = if on_bar { t!("Çubuktan kaldır") } else { t!("Kaldır") };
            v.push(Item::action(remove, icon(L::Trash), move |w, cx| target.ask_remove(w, cx)));
            crate::fluent_menu::show(Menu { quick: Vec::new(), items: v }, pos, window, cx);
            return;
        }
        if let Some(here) = here {
            let b = Bookmark::for_path(&here);
            let enabled = !bookmarks::contains(&at.tree, &b);
            v.push(Item::action(t!("Bu klasörü çubuğa ekle"), icon(L::Bookmark), move |_, cx| {
                let b = b.clone();
                bookmarks::update(cx, move |list| bookmarks::insert(list, None, b));
            }).enabled(enabled));
        }
        if !bookmarks::is_loading(cx) {
            v.push(Item::action(t!("Yeni klasör"), icon(L::FolderPlus), move |w, cx| at.name_prompt(true, None, w, cx)));
        }
        let m = me.clone();
        v.push(Item::action(t!("Yer imlerini içe aktar…"), icon(L::Download), move |w, cx| {
            let _ = m.update(cx, |ws, cx| ws.import_bookmarks(w, cx));
        }).enabled(!bookmarks::is_loading(cx)));
        let m = me.clone();
        v.push(
            Item::action(t!("Yer imlerini dışa aktar…"), icon(L::Upload), move |_, cx| {
                let _ = m.update(cx, |ws, cx| ws.export_bookmarks(cx));
            })
            .enabled(!bookmarks::is_loading(cx)),
        );
        if shown {
            let tall = cx.global::<crate::settings::Settings>().bookmarks_bar_tab_height;
            v.push(Item::Separator);
            v.push(Item::sub(
                t!("Çubuğun yüksekliği"),
                icon(L::MoveVertical),
                vec![
                    Item::action(t!("Otomatik, yazıya göre"), MenuIcon::None, |_, cx| crate::settings::update(cx, |s| s.bookmarks_bar_tab_height = false)).checked(!tall),
                    Item::action(t!("Sekme satırı kadar"), MenuIcon::None, |_, cx| crate::settings::update(cx, |s| s.bookmarks_bar_tab_height = true)).checked(tall),
                ],
            ));
            v.push(Item::action(t!("Yer imleri çubuğunu gizle"), icon(L::EyeOff), |_, cx| crate::settings::update(cx, |s| s.bookmarks_bar = false)));
        }
        crate::fluent_menu::show(Menu { quick: Vec::new(), items: v }, pos, window, cx);
    }

    /// A bookmark dropped on the sidebar's pinned folders: its folder is pinned (the bookmark stays on the bar).
    pub(super) fn pin_bookmark(&mut self, d: &BookmarkDrag, cx: &mut Context<Self>) {
        let Some(path) = d.target.as_deref().and_then(bookmarks::local_path) else { return };
        let probe = path.clone();
        let is_dir = cx.background_spawn(async move { probe.is_dir() });
        cx.spawn(async move |this, cx| {
            if is_dir.await {
                let _ = this.update(cx, |ws, cx| ws.set_pinned(path, true, cx));
            }
        })
        .detach();
    }

    /// Puts a text field in the place of bookmark `i`'s name: Enter, or a click elsewhere, keeps what was typed.
    fn start_bookmark_rename(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tree = bookmarks::items(cx);
        let name = tree.get(i).map(|b| shown_name(b, cx)).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |st, cx| st.set_value(name, window, cx));
        let sub = cx.subscribe_in(&input, window, move |_, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) || matches!(ev, InputEvent::Blur) && !crate::fluent_menu::is_open(cx) {
                let typed = input.read(cx).value().to_string();
                let tree = tree.clone();
                let id = input.entity_id();
                // (after this event: the field and its subscription go away with the edit)
                cx.spawn(async move |this, cx| {
                    let _ = this.update(cx, |ws, cx| {
                        if ws.bookmark_rename.as_ref().is_some_and(|(_, field, _)| field.entity_id() == id) {
                            ws.finish_bookmark_rename(typed, &tree, cx);
                        }
                    });
                })
                .detach();
            }
        });
        input.update(cx, |st, cx| st.focus(window, cx));
        self.bookmark_rename = Some((i, input, sub));
        cx.notify();
    }

    fn finish_bookmark_rename(&mut self, typed: String, tree: &Arc<Vec<Bookmark>>, cx: &mut Context<Self>) {
        let Some((i, _, _)) = self.bookmark_rename.take() else { return };
        let name = typed.trim().to_string();
        // (left as it was: a tag's bookmark keeps the tag's own name, and with it follows a rename)
        let as_shown = tree.get(i).is_some_and(|b| shown_name(b, cx) == name);
        if !name.is_empty() && !as_shown && Arc::ptr_eq(tree, &bookmarks::items(cx)) {
            bookmarks::update(cx, move |b| match b.get_mut(i) {
                Some(Bookmark::Link { name: n, .. } | Bookmark::Folder { name: n, .. }) => *n = name,
                None => {}
            });
        }
        cx.notify();
    }

    /// Reads a browser's bookmark file into the bar: its bookmarks become the bar when the bar is empty, else a folder of it.
    fn import_bookmarks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (tx, rx) = futures::channel::oneshot::channel::<Option<PathBuf>>();
        rf_win::sta::run(move |owner| {
            let filters = [(t!("Yer imleri (HTML)"), "*.html;*.htm")];
            let _ = tx.send(rf_win::dialogs::pick(owner, t!("Yer imlerini içe aktar"), rf_win::dialogs::Pick::File { filters: &filters }));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some(path)) = rx.await else { return };
            let parsed = cx
                .background_executor()
                .spawn(async move {
                    let text = match std::fs::read_to_string(&path) {
                        Ok(text) => text,
                        Err(e) => {
                            log::warn!("bookmarks import: {e}");
                            return None;
                        }
                    };
                    let found = bookmarks::parse_html(text.trim_start_matches('\u{feff}'));
                    if let Some(items) = &found {
                        log::info!("bookmarks: {} read from {}", items.len(), path.display());
                    }
                    Some((path, found))
                })
                .await;
            let Some((path, found)) = parsed else { return };
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| t!("İçe aktarılanlar").into());
            let _ = this.update_in(cx, |_, window, cx| {
                let wrap = !bookmarks::items(cx).is_empty();
                let Some(found) = found.filter(|items| import_fits(items, wrap)) else {
                    crate::prompt::notice(t!("Yer imlerini içe aktar"),
                        t!("Yer imi klasörleri en fazla {n} düzey iç içe olabilir.").replace("{n}", &MAX_FOLDER_DEPTH.to_string()), window, cx);
                    return;
                };
                if found.is_empty() {
                    return;
                }
                bookmarks::update(cx, move |b| {
                    if b.is_empty() {
                        *b = found;
                    } else {
                        b.push(Bookmark::Folder { name, children: found });
                    }
                })
            });
        })
        .detach();
    }

    /// Writes the bar as a browser's bookmark file.
    fn export_bookmarks(&mut self, cx: &mut Context<Self>) {
        let html = bookmarks::to_html(&bookmarks::items(cx));
        rf_win::sta::run(move |owner| {
            let filters = [(t!("Yer imleri (HTML)"), "*.html")];
            let picked = rf_win::dialogs::pick(
                owner,
                t!("Yer imlerini dışa aktar"),
                rf_win::dialogs::Pick::Save { filters: &filters, default_name: "rustyfiles-bookmarks.html" },
            );
            if let Some(path) = picked
                && let Err(e) = std::fs::write(&path, html)
            {
                log::warn!("bookmarks: {e:#}");
            }
        });
    }
}

/// Where `b` ends along the bar, a number that grows the way the bar runs: its right edge, or in a right-to-left window its left one
/// counted backwards. There the bookmarks run out at the left, and no right edge ever passed the bar's.
fn end_along(b: Bounds<Pixels>, rtl: bool) -> Pixels {
    if rtl { -b.left() } else { b.right() }
}

/// How many bookmarks fit, from where their buttons end (`end_along`, in order; `None`: not placed), against `end`, the last place a
/// button may reach: `None` when every one fits, else how many fit with `overflow` kept at the end for the » button.
fn bookmarks_that_fit(edges: &[Option<Pixels>], end: Pixels, overflow: Pixels) -> Option<usize> {
    if edges.iter().any(Option::is_none) || edges.iter().flatten().all(|&e| e <= end) {
        return None;
    }
    Some(edges.iter().flatten().take_while(|&&e| e <= end - overflow).count())
}

/// A folder of bookmarks as the rows of its menu (its folders as submenus).
fn bookmark_items(me: WeakEntity<Workspace>, list: &[Bookmark], cx: &App) -> Vec<Item> {
    if list.is_empty() {
        return vec![Item::action(t!("Boş"), MenuIcon::None, |_, _| {}).enabled(false)];
    }
    list.iter()
        .map(|b| match b {
            Bookmark::Link { target, .. } => {
                let (m, t) = (me.clone(), target.clone());
                let icon = match tag_of(b, cx) {
                    Some(tag) => MenuIcon::Dot(crate::tags::color(tag.color)),
                    // (a tag that is not there any more)
                    None if bookmarks::tag_id(target).is_some() => MenuIcon::Lucide(L::Tag),
                    None if bookmarks::local_path(target).is_some() => MenuIcon::Lucide(L::Folder),
                    None => MenuIcon::Lucide(L::Globe),
                };
                Item::action(shown_name(b, cx), icon, move |w, cx| {
                    let _ = m.update(cx, |ws, cx| ws.click_bookmark(&t, false, 1, w, cx));
                })
            }
            Bookmark::Folder { name, children } => Item::sub(name.clone(), MenuIcon::Lucide(L::Folder), bookmark_items(me.clone(), children, cx)),
        })
        .collect()
}

/// The place what is dragged takes with the pointer at `x` over the bookmark at place `k` (`bounds`; `last`: nothing stands after it),
/// when it has the place `to` now. `None`: it keeps it. The pointer's place is never mirrored, and right to left the bar runs to the
/// left: measured from the left there, a bookmark moved on by one went to the bar's end and could not be brought back.
fn place_over(k: usize, last: bool, to: usize, bounds: Bounds<Pixels>, x: Pixels, rtl: bool) -> Option<usize> {
    let x = if rtl { bounds.left() + bounds.right() - x } else { x };
    if (k > 0 && x < bounds.left()) || (!last && x >= bounds.right()) {
        return None;
    }
    let middle = bounds.center().x;
    if k >= to && x > middle {
        Some(k + 1)
    } else if k < to && x < middle {
        Some(k)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{Bookmark, BookmarkAt, bookmarks, bookmarks_that_fit, children_at, direct_links, end_along, move_bookmark};
    use gpui::{Bounds, point, px, size};

    fn link(target: &str) -> Bookmark {
        Bookmark::Link { name: "Docs".into(), target: target.into() }
    }

    fn group(children: Vec<Bookmark>) -> Bookmark {
        Bookmark::Folder { name: "Work".into(), children }
    }

    #[test]
    fn only_the_middle_half_of_a_folder_takes_a_drop_inside() {
        use super::{DropZone::*, drop_zone};
        assert_eq!(drop_zone(24., 100., true), Before);
        assert_eq!(drop_zone(25., 100., true), Inside);
        assert_eq!(drop_zone(74., 100., true), Inside);
        assert_eq!(drop_zone(75., 100., true), After);
        assert_eq!(drop_zone(49., 100., false), Before);
        assert_eq!(drop_zone(50., 100., false), After);
    }

    #[test]
    fn a_drop_counts_the_gap_without_the_bookmark_being_moved() {
        use super::{DropZone::*, destination};
        assert_eq!(destination(&[3, 2], After, Some(&[3, 0])), (vec![3], Some(2)));
        assert_eq!(destination(&[3, 2], Before, Some(&[3, 0])), (vec![3], Some(1)));
        assert_eq!(destination(&[3, 0], Before, Some(&[3, 2])), (vec![3], Some(0)));
        assert_eq!(destination(&[3, 2], After, Some(&[1, 0])), (vec![3], Some(3)));
        assert_eq!(destination(&[3], After, None), (vec![], Some(4)));
        assert_eq!(destination(&[3], Inside, Some(&[0])), (vec![3], None));
    }

    #[test]
    fn a_menu_row_can_drop_into_a_subfolder_then_back_on_the_bar() {
        use super::{DropZone::*, destination};
        let mut tree = vec![group(vec![link("tag:1"), group(vec![])]), link("tag:2")];
        let (dest, slot) = destination(&[0, 1], Inside, Some(&[0, 0]));
        move_bookmark(&mut tree, &[0, 0], dest, slot, None);
        assert_eq!(tree[0], group(vec![group(vec![link("tag:1")])]));
        let (dest, slot) = destination(&[1], Before, Some(&[0, 0, 0]));
        move_bookmark(&mut tree, &[0, 0, 0], dest, slot, None);
        assert_eq!(tree, [group(vec![group(vec![])]), link("tag:1"), link("tag:2")]);
    }

    #[test]
    fn a_move_follows_the_destination_when_its_index_changes() {
        let mut tree = vec![link("tag:1"), group(vec![group(vec![])])];
        move_bookmark(&mut tree, &[0], vec![1, 0], None, None);
        assert_eq!(tree, [group(vec![group(vec![link("tag:1")])])]);
        move_bookmark(&mut tree, &[0, 0, 0], vec![], None, None);
        assert_eq!(tree, [group(vec![group(vec![])]), link("tag:1")]);
        move_bookmark(&mut tree, &[1], vec![], Some(0), None);
        assert_eq!(tree, [link("tag:1"), group(vec![group(vec![])])]);
    }

    #[test]
    fn a_new_folder_takes_the_selected_rows_place_or_goes_in_the_chosen_folder() {
        let mut tree = vec![group(vec![link("tag:1"), link("tag:2")]), group(vec![])];
        move_bookmark(&mut tree, &[0, 0], vec![0], None, Some("Work".into()));
        assert_eq!(tree[0], group(vec![group(vec![link("tag:1")]), link("tag:2")]));
        move_bookmark(&mut tree, &[0, 0], vec![0], Some(1), None);
        assert_eq!(tree[0], group(vec![link("tag:2"), group(vec![link("tag:1")])]));
        let branch = tree[0].clone();
        move_bookmark(&mut tree, &[0], vec![1], None, Some("Work".into()));
        assert_eq!(tree, [group(vec![group(vec![branch])])]);
    }

    #[test]
    fn an_invalid_move_or_a_duplicate_leaves_the_tree_alone() {
        let mut tree = vec![group(vec![group(vec![]), link("tag:1")]), link("tag:1")];
        let original = tree.clone();
        for (from, to) in [(0, vec![0]), (0, vec![0, 0]), (1, vec![0]), (0, vec![9]), (0, vec![1])] {
            move_bookmark(&mut tree, &[from], to, None, None);
            assert_eq!(tree, original);
        }
        let renamed = Bookmark::Link { name: "Other".into(), target: "tag:1".into() };
        bookmarks::insert(&mut tree, None, renamed);
        assert_eq!(tree, original);
        bookmarks::insert(&mut tree, None, link("tag:2"));
        assert_eq!(tree.len(), 3);
    }

    #[test]
    fn a_move_checks_the_depth_of_the_whole_branch() {
        let mut deep = group(vec![]);
        for _ in 1..super::MAX_FOLDER_DEPTH {
            deep = group(vec![deep]);
        }
        let mut tree = vec![deep, group(vec![group(vec![])])];
        let original = tree.clone();
        move_bookmark(&mut tree, &[1], vec![0; super::MAX_FOLDER_DEPTH - 1], None, None);
        assert_eq!(tree, original);
        move_bookmark(&mut tree, &[0], vec![], None, Some("Work".into()));
        assert_eq!(tree, original);
    }

    #[test]
    fn removing_a_folder_counts_everything_in_its_subfolders() {
        assert_eq!(super::bookmark_count(&[group(vec![link("tag:1"), group(vec![])]), link("tag:2")]), 4);
    }

    #[test]
    fn the_deepest_folder_can_still_be_read_with_a_bookmark_in_it() {
        let mut items = vec![Bookmark::Link { name: "Docs".into(), target: "tag:3".into() }];
        for _ in 0..super::MAX_FOLDER_DEPTH {
            items = vec![Bookmark::Folder { name: "Work".into(), children: items }];
        }
        let imported = bookmarks::parse_html(&bookmarks::to_html(&items)).unwrap();
        assert_eq!(imported, items);
        assert!(super::import_fits(&imported, false));
        assert!(!super::import_fits(&imported, true));
        assert!(bookmarks::parse_html(&bookmarks::to_html(&[group(imported)])).is_none());
        let saved = serde_json::to_vec(&items).unwrap();
        assert_eq!(serde_json::from_slice::<Vec<Bookmark>>(&saved).unwrap(), items);
    }

    #[test]
    fn a_submenu_and_the_overflow_button_reach_the_same_bookmark() {
        let leaf = Bookmark::Link { name: "Docs".into(), target: "tag:3".into() };
        let inner = Bookmark::Folder { name: "Work".into(), children: vec![leaf.clone()] };
        let outer = Bookmark::Folder { name: "Work".into(), children: vec![inner] };
        let root = BookmarkAt { tree: std::sync::Arc::new(vec![leaf.clone(), outer]), path: vec![] };
        let overflow = root.row(&[0, 0, 0], 1).unwrap();
        let menu = root.row(&[1], 0).unwrap().row(&[0, 0], 0).unwrap();
        assert_eq!(overflow.path, menu.path);
        assert_eq!(menu.item(), Some(&leaf));
        let mut tree = (*root.tree).clone();
        assert!(children_at(&mut tree, &[0]).is_none());
        assert!(children_at(&mut tree, &[1, 2]).is_none());
        assert_eq!(children_at(&mut tree, &[1, 0]).unwrap().remove(0), leaf);
        assert_eq!(tree[0], leaf);
        assert!(children_at(&mut tree, &[1, 0]).unwrap().is_empty());
    }

    #[test]
    fn opening_a_folder_keeps_the_order_and_leaves_subfolders_closed() {
        let link = |s: &str| Bookmark::Link { name: s.into(), target: s.into() };
        let items = [link("tag:2"), Bookmark::Folder { name: "More".into(), children: vec![link("tag:3")] }, link("tag:1")];
        assert_eq!(direct_links(&items).collect::<Vec<_>>(), ["tag:2", "tag:1"]);
        assert_eq!(direct_links(&[]).count(), 0);
    }


    #[test]
    fn a_dragged_bookmark_follows_the_pointer_in_both_directions() {
        use super::place_over;
        use gpui::{Bounds, point, size};
        // three other bookmarks, 100 wide, on a bar 300 wide; `at`: how far along the bar the pointer is
        let over = |k: usize, to: usize, at: f32, rtl: bool| {
            let left = if rtl { 200. - 100. * k as f32 } else { 100. * k as f32 };
            let bounds = Bounds::new(point(px(left), px(0.)), size(px(100.), px(26.)));
            place_over(k, k == 2, to, bounds, px(if rtl { 300. - at } else { at }), rtl)
        };
        for rtl in [false, true] {
            // on past the first one's middle: after it, and not before that
            assert_eq!(over(0, 0, 40., rtl), None, "{rtl}");
            assert_eq!(over(0, 0, 60., rtl), Some(1), "{rtl}");
            // the ones it is not over leave it where it is
            assert_eq!(over(1, 0, 60., rtl), None, "{rtl}");
            assert_eq!(over(2, 0, 60., rtl), None, "{rtl}");
            // past the end of the last: the bar's end; and back again
            assert_eq!(over(2, 1, 340., rtl), Some(3), "{rtl}");
            assert_eq!(over(2, 3, 240., rtl), Some(2), "{rtl}");
            assert_eq!(over(0, 1, 40., rtl), Some(0), "{rtl}");
        }
    }

    #[test]
    fn the_bookmarks_past_the_bars_end_go_behind_the_overflow_button() {
        let edges = |v: &[f32]| v.iter().map(|&e| Some(px(e))).collect::<Vec<_>>();
        // all inside: no button
        assert_eq!(bookmarks_that_fit(&edges(&[100., 200., 300.]), px(300.), px(28.)), None);
        // the last one out: the button takes its room, and the one it covers goes too
        assert_eq!(bookmarks_that_fit(&edges(&[100., 200., 290., 380.]), px(300.), px(28.)), Some(2));
        assert_eq!(bookmarks_that_fit(&edges(&[100., 200., 260., 380.]), px(300.), px(28.)), Some(3));
        // none fits beside the button
        assert_eq!(bookmarks_that_fit(&edges(&[400.]), px(300.), px(28.)), Some(0));
        // not placed yet: nothing decided
        assert_eq!(bookmarks_that_fit(&[Some(px(100.)), None], px(300.), px(28.)), None);
    }

    #[test]
    fn as_many_bookmarks_fit_right_to_left_as_left_to_right() {
        // the same three buttons, 100 wide, in a bar from 50 to `50 + bar`, from its left and from its right
        let fits = |bar: f32, rtl: bool| {
            let at = |x: f32, w: f32| Bounds::new(point(px(x), px(0.)), size(px(w), px(26.)));
            let edges: Vec<_> = (0..3).map(|i| 100. * i as f32).map(|x| Some(end_along(at(if rtl { 50. + bar - x - 100. } else { 50. + x }, 100.), rtl))).collect();
            bookmarks_that_fit(&edges, end_along(at(50., bar), rtl), px(28.))
        };
        for (bar, expected) in [(300., None), (299., Some(2)), (227., Some(1)), (90., Some(0))] {
            assert_eq!(fits(bar, false), expected, "{bar}");
            assert_eq!(fits(bar, true), expected, "{bar} right to left");
        }
    }
}
