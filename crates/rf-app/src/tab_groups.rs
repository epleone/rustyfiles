//! Tab groups belong to a window. Members stay together in the ordinary tab list, so closing,
//! moving and restoring a tab carry its group along with its name and panes.
use super::*;
use crate::fluent_menu::{Item, Menu, MenuIcon};
use crate::settings::{OpenGroupTab, SidebarGroup, TabGroup};
use crate::tags::{COLORS, color};

#[path = "tab_group_bookmarks.rs"]
mod tab_group_bookmarks;

// Each window writes only its own tabs. The first ordinary launch can reclaim tabs from
// earlier windows. A picker, a requested path or a named session never opens them (#7202).
#[derive(Default)]
pub(super) struct Store {
    pub(super) window: usize,
    last: Vec<OpenGroupTab>,
}

fn matching_tab(tabs: &[Option<String>], saved: &OpenGroupTab) -> Option<usize> {
    let same = |t: &Option<String>| t.as_ref() == Some(&saved.location);
    if tabs.get(saved.tab).is_some_and(same) { Some(saved.tab) } else { tabs.iter().position(same) }
}

// A normal start may have only one window for several windows' groups. Keep the matching
// window's positions, then append the others in order. Names are unique within one window.
fn combine_windows(saved: &mut [OpenGroupTab], places: &[Option<String>]) {
    let Some(first) = saved.first() else { return };
    if saved.iter().all(|m| m.window == first.window) {
        return;
    }
    let mut hits = std::collections::BTreeMap::new();
    for m in saved.iter() {
        let same = places.get(m.tab).and_then(Option::as_ref) == Some(&m.location);
        *hits.entry(m.window).or_insert(0usize) += usize::from(same);
    }
    let main = *hits.iter().max_by_key(|&(&id, &count)| (count, std::cmp::Reverse(id))).unwrap().0;
    saved.sort_by_key(|m| (m.window != main, m.window, m.tab));
    let mut names = std::collections::HashMap::new();
    for m in saved {
        let key = (m.window, m.group.name.clone());
        if !names.contains_key(&key) {
            let name = tab_group_bookmarks::free_name(&m.group.name, names.values().map(String::as_str));
            names.insert(key.clone(), name);
        }
        m.group.name = names[&key].clone();
        if m.window != main {
            m.tab = usize::MAX;
        }
    }
}

impl Workspace {
    pub(super) fn disable_groups(&mut self, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            tab.group = None;
        }
        self.group_store.last.clear();
        if !cx.global::<crate::settings::Settings>().open_tab_groups.is_empty() {
            cx.update_global::<crate::settings::Settings, _>(|s, _| s.open_tab_groups.clear());
            cx.global::<crate::settings::Settings>().clone().save_in_background(|_| {});
        }
    }

    pub(super) fn start_groups(&mut self, restore: bool, restart: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        let prefs = cx.global::<crate::settings::Settings>();
        let highest = prefs.open_tab_groups.iter().map(|m| m.window).max().unwrap_or(0);
        NEXT.fetch_max(highest.saturating_add(1), std::sync::atomic::Ordering::Relaxed);
        self.group_store.window = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if !prefs.tab_groups {
            self.disable_groups(cx);
            return;
        }
        if let Some(id) = restart {
            // A restart already opened every tab. Never add a missing tab from an older snapshot.
            for m in prefs.open_tab_groups.iter().filter(|m| m.window == id) {
                if let Some(t) = self.tabs.get_mut(m.tab).filter(|t| !t.pinned)
                    && !m.group.name.trim().is_empty() && session_text(t.left.read(cx).location()) == m.location {
                    t.group = Some(m.group.clone());
                }
                self.group_store.last.push(m.clone());
            }
            self.active = self.reunite_groups(self.active);
            return;
        }
        if !restore || self.picker.is_some() || prefs.open_tab_groups.is_empty() {
            return;
        }
        let mut saved = prefs.open_tab_groups.clone();
        let mut places: Vec<_> = self.tabs.iter().map(|t|
            (!t.pinned).then(|| session_text(t.left.read(cx).location()))).collect();
        combine_windows(&mut saved, &places);
        let mut matched = Vec::new();
        for member in &saved {
            if member.group.name.trim().is_empty() {
                continue;
            }
            let ix = if let Some(i) = matching_tab(&places, member) {
                places[i] = None;
                i
            } else {
                self.add_quiet_tab(session_place(&member.location), window, cx);
                self.tabs.len() - 1
            };
            if let Some(right) = &member.right {
                self.open_second_pane(ix, session_place(right), member.right_active, window, cx);
            }
            self.tabs[ix].group = Some(member.group.clone());
            matched.push((ix, member.tab, matched.len()));
        }
        // Put members back in their saved order even when the startup pages were different.
        let front = self.tabs[self.active].left.clone();
        matched.sort_unstable_by_key(|&(ix, _, _)| std::cmp::Reverse(ix));
        let mut members: Vec<_> = matched.into_iter().map(|(ix, at, order)| ((at, order), self.tabs.remove(ix))).collect();
        members.sort_by_key(|(at, _)| *at);
        let pins = self.tabs.iter().take_while(|t| t.pinned).count();
        for ((at, _), tab) in members {
            self.tabs.insert(at.clamp(pins, self.tabs.len()), tab);
        }
        let active = self.tabs.iter().position(|t| t.left == front).unwrap_or(0);
        self.group_store.last = saved;
        self.activate_restored(active, window, cx);
    }

    // Reuse the paths already prepared for this frame. An unchanged group needs no copies
    // and a change to both tabs and groups needs only one settings write (#7202).
    pub(super) fn keep_groups<'a>(
        &mut self, paths: &[String], panes: impl Iterator<Item = (usize, &'a str, bool)> + Clone, cx: &mut Context<Self>,
    ) -> bool {
        if self.picker.is_some() || !cx.global::<crate::settings::Settings>().tab_groups {
            return false;
        }
        let window = self.group_store.window;
        let mut panes = panes.peekable();
        let current = self.tabs.iter().enumerate().filter_map(move |(tab, t)| {
            let pane = panes.next_if(|p| p.0 == tab);
            let group = t.group.as_ref()?;
            Some((window, tab, group, paths[tab].as_str(), pane.map(|p| p.1), pane.is_some_and(|p| p.2)))
        });
        let last = self.group_store.last.iter().map(|m|
            (m.window, m.tab, &m.group, m.location.as_str(), m.right.as_deref(), m.right_active));
        if last.eq(current.clone()) {
            return false;
        }
        let members = current.map(|(window, tab, group, path, right, right_active)| OpenGroupTab {
            window, tab, group: group.clone(), location: path.to_owned(), right: right.map(str::to_owned), right_active,
        }).collect();
        let previous = std::mem::replace(&mut self.group_store.last, members);
        cx.update_global::<crate::settings::Settings, _>(|s, _| {
            s.open_tab_groups.retain(|m| m.window != window && !previous.iter().any(|old| old.window == m.window));
            s.open_tab_groups.extend_from_slice(&self.group_store.last);
        });
        true
    }
}

// Moving tabs while groups are off can separate members. Keep the first member in place,
// collect the others in their current order and follow the active tab (#7202).
fn reunite<T>(tabs: &mut Vec<T>, active: usize, mark: impl Fn(&mut T) -> (bool, &mut Option<TabGroup>)) -> usize {
    let mut first = std::collections::HashMap::new();
    let mut ordered: Vec<_> = tabs.drain(..).enumerate().map(|(i, mut tab)| {
        let (pinned, group) = mark(&mut tab);
        if pinned {
            *group = None;
        }
        let at = match group {
            Some(g) => {
                let (at, saved) = first.entry(g.name.clone()).or_insert_with(|| (i, g.clone()));
                if g != saved {
                    *g = saved.clone();
                }
                *at
            }
            None => i,
        };
        (at, i, tab)
    }).collect();
    ordered.sort_unstable_by_key(|&(at, i, _)| (at, i));
    let current = ordered.iter().position(|&(_, i, _)| i == active).unwrap_or(0);
    tabs.extend(ordered.into_iter().map(|(_, _, tab)| tab));
    current
}

fn between(enabled: bool, left: Option<&TabGroup>, right: Option<&TabGroup>) -> Option<TabGroup> {
    left.filter(|g| enabled && Some(*g) == right).cloned()
}

// Where to put a tab after joining or leaving a group. Take it out before counting the slot.
// A new group in the middle of another starts just past that group.
fn slot<'a>(names: impl Iterator<Item = Option<&'a str>>, from: usize, old: Option<&str>, new: Option<&str>) -> usize {
    let mut end = from;
    let mut join = None;
    for (i, name) in names.enumerate().filter(|(i, _)| *i != from).map(|(_, n)| n).enumerate() {
        if old.is_some() && name == old {
            end = i + 1;
        }
        if new.is_some() && name == new {
            join = Some(i + 1);
        }
    }
    join.unwrap_or(end)
}

impl Workspace {
    pub(super) fn reunite_groups(&mut self, active: usize) -> usize {
        self.tab_scrolled_to = None;
        if !self.tabs.iter().any(|t| t.group.is_some()) {
            return active;
        }
        reunite(&mut self.tabs, active, |t| (t.pinned, &mut t.group))
    }

    pub(super) fn group_at_gap(&self, at: usize, cx: &App) -> Option<TabGroup> {
        between(cx.global::<crate::settings::Settings>().tab_groups,
            self.tabs.get(at.checked_sub(1)?)?.group.as_ref(), self.tabs.get(at)?.group.as_ref())
    }

    pub(super) fn reveal_group(&mut self, ix: usize, cx: &mut Context<Self>) {
        if cx.global::<crate::settings::Settings>().tab_groups
            && let Some(g) = self.tabs.get(ix).and_then(|t| t.group.as_ref()).filter(|g| g.folded).cloned()
        {
            self.change_group(&g.name, Some(TabGroup { folded: false, ..g.clone() }), cx);
        }
    }

    pub(super) fn set_group(&mut self, ix: usize, group: Option<TabGroup>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(ix).filter(|t| !t.pinned) else { return };
        fn name(g: &TabGroup) -> &str { &g.name }
        let to = slot(self.tabs.iter().map(|t| t.group.as_ref().map(name)), ix,
            tab.group.as_ref().map(name), group.as_ref().map(name));
        self.tabs[ix].group = group;
        self.move_tab(ix, to, w, cx);
        self.tab_scrolled_to = None;
        cx.notify();
    }

    fn change_group(&mut self, name: &str, new: Option<TabGroup>, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            if tab.group.as_ref().is_some_and(|g| g.name == name) {
                tab.group = new.clone();
            }
        }
        self.tab_scrolled_to = None;
        cx.notify();
    }

    pub(super) fn drop_on_tab(&mut self, from: usize, to: usize, w: &mut Window, cx: &mut Context<Self>) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        if cx.global::<crate::settings::Settings>().tab_groups && !self.tabs[from].pinned {
            let group = self.tabs[to].group.clone();
            self.tabs[from].group = group;
        }
        self.move_tab(from, to, w, cx);
        self.tab_scrolled_to = None;
        cx.notify();
    }

    pub(super) fn drop_after_tabs(&mut self, from: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(from) else { return };
        if cx.global::<crate::settings::Settings>().tab_groups {
            tab.group = None;
        }
        self.move_tab(from, self.tabs.len() - 1, w, cx);
        self.tab_scrolled_to = None;
        cx.notify();
    }

    fn group_name_dialog(&self, ix: usize, old: Option<String>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(ix) else { return };
        let id = tab.left.entity_id();
        let me = cx.entity().downgrade();
        crate::prompt::show(
            if old.is_some() { t!("Yeniden adlandır") } else { t!("Yeni grup") },
            None,
            Some((old.clone().unwrap_or_default(), t!("Grup adı").to_string())),
            vec![
                crate::prompt::Button::new(t!("Kaydet"), crate::prompt::Kind::Primary, move |text, w, cx| {
                    me.update(cx, |ws, cx| {
                        let Some(ix) = ws.tabs.iter().position(|t| t.left.entity_id() == id) else { return Ok(()) };
                        let groups = ws.group_heads().map(|(_, g)| SidebarGroup { name: g.name.clone(), ..Default::default() }).collect::<Vec<_>>();
                        let name = crate::sidebar_groups::checked_name(&groups, &text.unwrap_or_default(), old.as_deref())?;
                        if let Some(old) = &old {
                            if let Some(g) = ws.tabs[ix].group.clone().filter(|g| &g.name == old) {
                                ws.change_group(old, Some(TabGroup { name, ..g }), cx);
                            }
                        } else {
                            let color = COLORS[groups.len() % COLORS.len()].1;
                            ws.set_group(ix, Some(TabGroup { name, color, folded: false }), w, cx);
                        }
                        Ok(())
                    }).unwrap_or(Ok(()))
                }),
                crate::prompt::Button::cancel(),
            ],
            w, cx,
        );
    }

    fn group_heads(&self) -> impl Iterator<Item = (usize, &TabGroup)> {
        self.tabs.iter().enumerate().filter_map(|(i, t)| {
            let g = t.group.as_ref()?;
            (i == 0 || self.tabs[i - 1].group.as_ref() != Some(g)).then_some((i, g))
        })
    }

    pub(super) fn tab_group_commands(&self, ix: usize, cx: &mut Context<Self>) -> Item {
        let me = cx.entity().downgrade();
        let mut items = vec![Item::action(t!("Yeni grup…"), MenuIcon::Lucide(L::Plus), move |w, cx| {
            let _ = me.update(cx, |ws, cx| ws.group_name_dialog(ix, None, w, cx));
        })];
        for (_, group) in self.group_heads() {
            let me = cx.entity().downgrade();
            let group = group.clone();
            let current = self.tabs[ix].group.as_ref() == Some(&group);
            items.push(Item::action(group.name.clone(), MenuIcon::Dot(color(group.color)), move |w, cx| {
                let _ = me.update(cx, |ws, cx| ws.set_group(ix, Some(group.clone()), w, cx));
            }).checked(current).enabled(!current));
        }
        if let Some(g) = &self.tabs[ix].group {
            let me = cx.entity().downgrade();
            items.push(Item::Separator);
            items.push(Item::action(t!("Gruptan kaldır"), MenuIcon::Lucide(L::X), move |w, cx| {
                let _ = me.update(cx, |ws, cx| ws.set_group(ix, None, w, cx));
            }));
            items.push(Item::sub(t!("Grup seçenekleri"), MenuIcon::Dot(color(g.color)), self.group_options(ix, g, cx)));
        }
        Item::sub(t!("Gruba ekle"), MenuIcon::Lucide(L::FolderPlus), items)
    }

    fn group_options(&self, ix: usize, g: &TabGroup, cx: &mut Context<Self>) -> Vec<Item> {
        let new_tab = cx.entity().downgrade();
        let close = cx.entity().downgrade();
        let close_name = g.name.clone();
        let new_name = g.name.clone();
        let other = matches!(crate::i18n::active(), crate::i18n::Lang::Other(_));
        let new_label = if other && t!("Grupta yeni sekme") == "New tab in group" { t!("Yeni sekme") } else { t!("Grupta yeni sekme") };
        let ungroup = if other && t!("Grubu çöz") == "Ungroup" { t!("Gruptan kaldır") } else { t!("Grubu çöz") };
        let rename = cx.entity().downgrade();
        let old = g.name.clone();
        let colors = COLORS.iter().map(|&(label, value)| {
            let me = cx.entity().downgrade();
            let group = g.clone();
            Item::action(crate::i18n::t(label), MenuIcon::Dot(color(value)), move |_, cx| {
                let _ = me.update(cx, |ws, cx| ws.change_group(&group.name, Some(TabGroup { color: value, ..group.clone() }), cx));
            }).checked(g.color == value)
        }).collect();
        let remove = cx.entity().downgrade();
        let name = g.name.clone();
        vec![
            Item::action(new_label, MenuIcon::Lucide(L::Plus), move |w, cx| {
                let _ = new_tab.update(cx, |ws, cx| {
                    if let Some(range) = ws.group_range(&new_name) {
                        ws.open_new_tab_from(Some(range.start), w, cx);
                    }
                });
            }),
            Item::Separator,
            Item::action(t!("Yeniden adlandır"), MenuIcon::Lucide(L::Pencil), move |w, cx| {
                let _ = rename.update(cx, |ws, cx| ws.group_name_dialog(ix, Some(old.clone()), w, cx));
            }),
            Item::sub(t!("Renk"), MenuIcon::Dot(color(g.color)), colors),
            Item::Separator,
            self.save_group_item(g, cx),
            Item::Separator,
            Item::action(ungroup, MenuIcon::Lucide(L::Folder), move |_, cx| {
                let _ = remove.update(cx, |ws, cx| ws.change_group(&name, None, cx));
            }),
            Item::action(close_label(), MenuIcon::Lucide(L::X), move |w, cx| {
                let _ = close.update(cx, |ws, cx| ws.ask_close_group(close_name.clone(), w, cx));
            }),
        ]
    }
}

#[derive(Clone)]
pub(super) struct GroupDrag {
    owner: EntityId,
    name: String,
    color: u32,
}

impl Render for GroupDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().rounded(theme::RADIUS_SM).px_2().py_1().bg(color(self.color)).child(self.name.clone())
    }
}

// Crossing a group crosses its last member too. Never put a group among the pinned tabs.
fn move_run<T>(tabs: &mut [T], source: std::ops::Range<usize>, target: std::ops::Range<usize>, pins: usize) {
    if source.start < pins || source.is_empty() || source.end > tabs.len() {
        return;
    }
    if target.start >= source.end {
        tabs[source.start..target.end].rotate_left(source.len());
    } else if target.end <= source.start {
        tabs[target.start.max(pins)..source.end].rotate_right(source.len());
    }
}

fn close_label() -> String {
    let label = t!("Grubu kapat");
    if matches!(crate::i18n::active(), crate::i18n::Lang::Other(_)) && label == "Close group" {
        format!("{} · {}", t!("Kapat"), t!("Grup"))
    } else {
        label.into()
    }
}

impl Workspace {
    fn group_range(&self, name: &str) -> Option<std::ops::Range<usize>> {
        let member = |t: &Tab| t.group.as_ref().is_some_and(|g| g.name == name);
        let from = self.tabs.iter().position(member)?;
        Some(from..from + self.tabs[from..].iter().take_while(|t| member(t)).count())
    }

    pub(super) fn drop_group(&mut self, drag: &GroupDrag, to: usize, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if drag.owner != cx.entity().entity_id() || !cx.global::<crate::settings::Settings>().tab_groups {
            return;
        }
        let Some(from) = self.group_range(&drag.name) else { return };
        let end = self.tabs.len();
        let target = match self.tabs.get(to) {
            Some(t) => t.group.as_ref().and_then(|g| self.group_range(&g.name)).unwrap_or(to..to + 1),
            None => end..end,
        };
        let active = self.tabs[self.active].left.clone();
        let pins = self.tabs.iter().take_while(|t| t.pinned).count();
        move_run(&mut self.tabs, from, target, pins);
        self.active = self.tabs.iter().position(|t| t.left == active).unwrap_or(0);
        self.tab_scrolled_to = None;
        cx.notify();
    }

    fn ask_close_group(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(range) = self.group_range(&name) else { return };
        self.confirm_group_close(range.collect(), window, cx, |ws, gone, w, cx| {
            if gone.len() == ws.tabs.len() {
                ws.add_quiet_tab(Location::Home, w, cx);
            }
            for i in gone.into_iter().rev() {
                ws.close_tab(i, w, cx);
            }
        });
    }

    pub(super) fn confirm_group_close(
        &mut self, gone: Vec<usize>, window: &mut Window, cx: &mut Context<Self>,
        close: impl FnOnce(&mut Self, Vec<usize>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        use crate::prompt::Kind;
        let groups = if cx.global::<crate::settings::Settings>().tab_groups {
            whole_groups(self.tabs.iter().map(|t| t.group.as_ref().map(|g| g.name.as_str())), &gone)
        } else { Vec::new() };
        if groups.is_empty() {
            return close(self, gone, window, cx);
        }
        let message = format!("“{}” · {} ({})\n{}", groups.join("”, “"), t!("Sekmeler"), gone.len(), t!("Emin misiniz?"));
        let label = if groups.len() == 1 && self.group_range(groups[0]).is_some_and(|r| r.len() == gone.len()) {
            close_label()
        } else { t!("Kapat").to_owned() };
        let snapshot: Vec<_> = self.tabs.iter().map(close_target).collect();
        let answer = crate::prompt::pick_rich_with_default(label.clone(), message, None,
            vec![(label.into(), Kind::Danger), (t!("İptal").into(), Kind::Normal)], 1, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            let _ = this.update_in(cx, |ws, w, cx| {
                // A change in order, membership or pinning invalidates the indices the user approved.
                if cx.global::<crate::settings::Settings>().tab_groups && ws.tabs.iter().map(close_target).eq(snapshot) {
                    close(ws, gone, w, cx);
                }
            });
        }).detach();
    }
}

fn close_target(t: &Tab) -> (EntityId, bool, Option<String>) {
    (t.left.entity_id(), t.pinned, t.group.as_ref().map(|g| g.name.clone()))
}

// The four bulk commands give us their indices in ascending order. Ask once, only for whole groups.
fn whole_groups<'a>(tabs: impl Iterator<Item = Option<&'a str>>, gone: &[usize]) -> Vec<&'a str> {
    let mut counts = std::collections::BTreeMap::new();
    for (i, name) in tabs.enumerate() {
        if let Some(name) = name {
            let all = counts.entry(name).or_insert(true);
            *all &= gone.binary_search(&i).is_ok();
        }
    }
    counts.into_iter().filter_map(|(name, all)| all.then_some(name)).collect()
}

pub(super) const HEADER: f32 = 112.;

// A header and the first visible member lead to the same insertion point. A folded
// header covers the whole group, so a tab dragged past it skips every hidden member.
fn snap_rows<'a>(groups: impl Iterator<Item = Option<&'a TabGroup>>) -> Vec<usize> {
    let mut rows = Vec::new();
    let mut previous = None;
    for (i, group) in groups.enumerate() {
        if group.is_some() && previous != group {
            rows.push(i);
        }
        if !group.is_some_and(|g| g.folded) {
            rows.push(i);
        }
        previous = group;
    }
    rows
}

fn snap_index(rows: &[usize], count: usize, current: Option<usize>, hit: impl Fn(Option<usize>) -> usize) -> usize {
    let at = |row| rows.get(row).copied().unwrap_or(count);
    let Some(ix) = current else { return at(hit(None)) };
    let Some(row) = rows.iter().rposition(|&i| i == ix) else { return ix };
    let next = hit(Some(row));
    if next > row {
        // The dragged tab leaves its old slot before it passes the next row.
        return at(next).max(at(next + 1).saturating_sub(1));
    }
    if next < row && at(next) == ix {
        // The tab's own header is between it and the previous tab.
        return at(hit(Some(next)));
    }
    at(next)
}

#[derive(Default)]
pub(super) struct Layout {
    pub headers: usize,
    pub hidden: usize,
    pub active_row: usize,
}

impl Layout {
    fn new<'a>(tabs: impl Iterator<Item = Option<&'a TabGroup>>, active: usize) -> Self {
        let mut layout = Self::default();
        let mut previous = None;
        for (i, group) in tabs.enumerate() {
            if group.is_some() && previous != group {
                layout.headers += 1;
            }
            layout.hidden += usize::from(group.is_some_and(|g| g.folded));
            if i == active {
                layout.active_row = i + layout.headers - layout.hidden;
            }
            previous = group;
        }
        layout
    }
}

impl Workspace {
    pub(super) fn snap_slot(&self, x: f32, y: f32, column: Option<TabColumn>, current: Option<usize>, cx: &App) -> usize {
        let pinned = self.tabs.iter().take_while(|t| t.pinned).count();
        let scroll = self.tab_scroll.offset();
        let hit = |count, row| match column {
            Some(c) => vtab_snap_slot(y - c.top, f32::from(theme::titlebar_h()), count, row, pinned, f32::from(scroll.y)),
            None => tab_snap_slot_from_widths(x - self.tall_side_w, &self.tab_widths, row, pinned, f32::from(scroll.x)),
        };
        if !cx.global::<crate::settings::Settings>().tab_groups || !self.tabs.iter().any(|t| t.group.is_some()) {
            return hit(self.tabs.len(), current);
        }
        let rows = snap_rows(self.tabs.iter().map(|t| t.group.as_ref()));
        if column.is_none() && rows.len() != self.tab_widths.len() {
            // A compact strip or a move that hasn't been drawn yet.
            return current.unwrap_or(self.tabs.len());
        }
        snap_index(&rows, self.tabs.len(), current, |row| hit(rows.len(), row))
    }

    pub(super) fn group_layout(&self, enabled: bool) -> Layout {
        if enabled {
            Layout::new(self.tabs.iter().map(|t| t.group.as_ref()), self.active)
        } else {
            Layout { active_row: self.active, ..Default::default() }
        }
    }

    pub(super) fn tab_group_header(&self, i: usize, rail: Option<(f32, bool)>, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let g = self.tabs[i].group.as_ref()?;
        if i > 0 && self.tabs[i - 1].group.as_ref() == Some(g) {
            return None;
        }
        let count = self.tabs[i..].iter().take_while(|t| t.group.as_ref() == Some(g)).count();
        let active = g.folded && (i..i + count).contains(&self.active);
        let (width, narrow) = rail.unwrap_or((HEADER, false));
        let tint = color(g.color);
        let title = format!("{} ({count})", g.name);
        let hint = title.clone();
        Some(h_flex()
            .id(("tab-group", i))
            .role(Role::Button)
            .aria_label(title)
            .aria_expanded(!g.folded)
            .flex_shrink_0()
            .w(px(width))
            .h(px(if rail.is_some() { VTAB_ROW_H } else { 28. }))
            .when(rail.is_none(), |d| d.mb(px(2.)))
            .items_center()
            .rounded(theme::RADIUS_SM)
            .text_color(p.text)
            .text_xs()
            .bg(tint.opacity(if active { 0.32 } else { 0.15 }))
            .hover(move |d| d.bg(tint.opacity(0.26)))
            .when(active, |d| d.border_1().border_color(tint))
            .when(narrow, |d| d.justify_center())
            .when(!narrow, |d| d.px_1().gap_1())
            .child(Icon::new(if g.folded { L::ChevronRight } else { L::ChevronDown }).size(icon::XS).text_color(tint))
            .when(!narrow, |d| d
                .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(g.name.clone()))
                .child(div().text_color(p.text_secondary).child(count.to_string())))
            .tooltip(move |_, cx| rf_ui::tooltip::text(hint.clone(), cx))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |ws, _, _, cx| {
                if let Some(group) = ws.tabs.get(i).and_then(|t| t.group.clone()) {
                    let toggled = TabGroup { folded: !group.folded, ..group.clone() };
                    ws.change_group(&group.name, Some(toggled), cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |ws, _, w, cx| {
                cx.stop_propagation();
                if let Some(group) = ws.tabs.get(i).and_then(|t| t.group.as_ref()) {
                    let items = ws.group_options(i, group, cx);
                    crate::fluent_menu::show(Menu { quick: Vec::new(), items }, w.mouse_position(), w, cx);
                }
            }))
            .on_drag(GroupDrag { owner: cx.entity().entity_id(), name: g.name.clone(), color: g.color }, |d, _, _, cx| cx.new(|_| d.clone()))
            .drag_over::<GroupDrag>(move |d, _, _, _| d.bg(tint.opacity(0.45)))
            .on_drop(cx.listener(move |ws, drag: &GroupDrag, _, cx| ws.drop_group(drag, i, cx)))
            .drag_over::<TabDrag>(move |d, _, _, _| d.bg(tint.opacity(0.45)))
            .on_drop(cx.listener(move |ws, drag: &TabDrag, w, cx| {
                hide_tab_drag_popup(cx);
                if let Some(group) = ws.tabs.get(i).and_then(|t| t.group.clone()) {
                    ws.set_group(drag.ix, Some(group), w, cx);
                }
            }))
            .into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::{COLORS, Layout, TabGroup, OpenGroupTab, between, matching_tab, reunite, slot, snap_index, snap_rows, tab_snap_slot_from_widths, vtab_snap_slot};
    use crate::settings::Settings;

    fn group(name: &str, folded: bool) -> TabGroup {
        TabGroup { name: name.into(), color: COLORS[5].1, folded }
    }

    #[test]
    fn leaving_a_group_or_starting_another_keeps_the_other_members_together() {
        let tabs = [None, Some("a"), Some("a"), Some("a"), Some("b"), None];
        assert_eq!(slot(tabs.into_iter(), 2, Some("a"), None), 3);
        assert_eq!(slot(tabs.into_iter(), 1, Some("a"), Some("new")), 3);
        assert_eq!(slot(tabs.into_iter(), 5, None, Some("new")), 5);
    }

    #[test]
    fn joining_from_either_side_places_the_tab_after_the_last_member() {
        let tabs = [None, Some("a"), Some("b"), Some("b"), None];
        assert_eq!(slot(tabs.into_iter(), 0, None, Some("b")), 3);
        assert_eq!(slot(tabs.into_iter(), 4, None, Some("b")), 4);
        assert_eq!(slot(tabs.into_iter(), 3, Some("b"), Some("a")), 2);
        assert_eq!(slot(tabs.into_iter(), 1, Some("a"), Some("b")), 3);
    }

    #[test]
    fn closing_other_tabs_asks_once_for_complete_groups_only() {
        let tabs = [Some("A"), Some("A"), None, Some("B"), Some("C"), Some("C")];
        let whole = |gone: &[usize]| super::whole_groups(tabs.into_iter(), gone);
        assert!(whole(&[0, 2, 4]).is_empty());
        assert_eq!(whole(&[0, 1, 4]), ["A"]);
        assert_eq!(whole(&[0, 1, 3, 4, 5]), ["A", "B", "C"]);
    }

    #[test]
    fn dragging_a_group_keeps_members_together_and_pins_first() {
        let mut tabs = ['p', 'a', 'b', 'x', 'c', 'd'];
        super::move_run(&mut tabs, 1..3, 4..6, 1);
        assert_eq!(tabs, ['p', 'x', 'c', 'd', 'a', 'b']);
        super::move_run(&mut tabs, 4..6, 0..1, 1);
        assert_eq!(tabs, ['p', 'a', 'b', 'x', 'c', 'd']);
        super::move_run(&mut tabs, 1..3, 1..3, 1);
        super::move_run(&mut tabs, 1..3, 6..6, 1);
        assert_eq!(tabs, ['p', 'x', 'c', 'd', 'a', 'b']);
    }

    #[test]
    fn a_folded_group_has_one_scroll_position_for_all_its_members() {
        let a = group("a", true);
        let b = group("b", false);
        let tabs = [None, Some(&a), Some(&a), Some(&b), Some(&b), None];
        for (i, row) in [0, 1, 1, 3, 4, 5].into_iter().enumerate() {
            let layout = Layout::new(tabs.into_iter(), i);
            assert_eq!((layout.headers, layout.hidden, layout.active_row), (2, 2, row));
        }
    }

    #[test]
    fn a_split_pane_joins_only_between_members_of_an_enabled_group() {
        let a = group("a", false);
        let b = group("b", false);
        assert_eq!(between(false, Some(&a), Some(&a)), None);
        assert_eq!(between(true, Some(&a), Some(&b)), None);
        assert_eq!(between(true, Some(&a), None), None);
        assert_eq!(between(true, Some(&a), Some(&a)), Some(a));
    }

    #[test]
    fn turning_groups_back_on_keeps_the_active_tab_and_the_order_within_each_group() {
        let a = Some(group("a", true));
        let b = Some(group("b", false));
        let mut tabs = vec![a.clone(), None, b.clone(), Some(group("a", false)), b.clone(), None];
        let active = reunite(&mut tabs, 3, |t| (false, t));
        assert_eq!(active, 1);
        assert_eq!(tabs, [a.clone(), a, None, b.clone(), b, None]);
        assert_eq!(reunite(&mut tabs, active, |t| (false, t)), active);
    }

    #[test]
    fn dragging_past_a_folded_group_crosses_all_its_members_at_once() {
        let a = group("a", true);
        let b = group("b", false);
        let tabs = [None, Some(&a), Some(&a), Some(&a), None, Some(&b), Some(&b)];
        let rows = snap_rows(tabs.into_iter());
        assert_eq!(rows, [0, 1, 4, 5, 5, 6]);
        let vertical = |y, current| snap_index(&rows, tabs.len(), current, |row|
            vtab_snap_slot(y, 40., rows.len(), row, 0, 0.));
        let step = super::VTAB_ROW_H + 4.;
        let after_header = 40. + 3. * step;
        assert_eq!(vertical(after_header, None), 4);
        assert_eq!(vertical(after_header, Some(0)), 3);
        assert_eq!(vertical(40. + 2. * step, Some(4)), 1);
        assert_eq!(vertical(40. + 5. * step, None), 5);
        assert_eq!(vertical(40. + 7. * step, None), 7);
        let widths = [80., super::HEADER, 80., super::HEADER, 80., 80.];
        let start = f32::from(rf_ui::tokens::caption::START) + super::TITLEBAR_LEAD + 4.;
        let horizontal = |x, current| snap_index(&rows, tabs.len(), current, |row|
            tab_snap_slot_from_widths(start + x, &widths, row, 0, 0.));
        assert_eq!(horizontal(200., None), 4);
        assert_eq!(horizontal(200., Some(0)), 3);
        assert_eq!(horizontal(100., Some(4)), 1);
        assert_eq!(horizontal(290., Some(5)), 5);
        assert_eq!(horizontal(210., Some(5)), 4);
    }

    #[test]
    fn same_name_in_two_windows_keeps_both_groups_in_order() {
        let mut saved = ["A", "B", "C", "D"].into_iter().enumerate().map(|(i, path)| OpenGroupTab {
            window: i / 2, tab: i % 2, location: path.into(), group: group("Work", i > 1), ..Default::default()
        }).collect::<Vec<_>>();
        super::combine_windows(&mut saved, &[Some("C".into()), Some("D".into())]);
        assert_eq!(saved.iter().map(|m| m.location.as_str()).collect::<Vec<_>>(), ["C", "D", "A", "B"]);
        assert_eq!(saved[0].group, group("Work", true));
        assert_eq!(saved[2].group, group("Work (2)", false));
        assert_eq!(saved[2].group, saved[3].group);
    }

    #[test]
    fn repeated_paths_use_distinct_tabs_and_prefer_the_saved_position() {
        let tab = OpenGroupTab { tab: 2, location: "Work".into(), ..Default::default() };
        let mut places = [Some("Work".into()), None, Some("Work".into())];
        assert_eq!(matching_tab(&places, &tab), Some(2));
        places[2] = None;
        assert_eq!(matching_tab(&places, &tab), Some(0));
        places[0] = None;
        assert_eq!(matching_tab(&places, &tab), None);
    }

    #[test]
    fn groups_survive_without_any_session_and_old_marks_migrate_once() {
        let old = r#"session_tabs = ["Work"]
[[session_tab_marks]]
tab = 0
group = { name = "Project", color = 15, folded = true }"#;
        let mut s = Settings::parse_lenient_pub(old).unwrap();
        assert_eq!(s.open_tab_groups.len(), 1);
        assert!(s.open_tab_groups[0].group.folded);
        s.session_tabs.clear();
        s.session_tab_marks.clear();
        let back = Settings::parse_lenient_pub(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.open_tab_groups, s.open_tab_groups);
        assert!(back.session_tab_marks.is_empty());
        assert!(Settings::parse_lenient_pub(&format!("open_tab_groups = []\n{old}")).unwrap().open_tab_groups.is_empty());
    }
}
