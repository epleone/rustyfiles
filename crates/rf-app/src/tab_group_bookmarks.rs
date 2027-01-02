//! A bookmark folder is a copy, not a link to a live group (#7202).
use super::*;
use crate::bookmarks::{self, Bookmark};

pub(super) fn free_name<'a>(name: &str, taken: impl Iterator<Item = &'a str>) -> String {
    let taken: std::collections::HashSet<_> = taken.map(str::to_lowercase).collect();
    let name = name.trim();
    let name = if name.is_empty() { t!("Yeni grup") } else { name };
    if !taken.contains(&name.to_lowercase()) {
        return name.to_owned();
    }
    (2..).map(|i| format!("{name} ({i})")).find(|s| !taken.contains(&s.to_lowercase())).unwrap_or_default()
}

// Use the same filesystem addresses in both directions. Remote URLs may include a password.
fn folder_target(target: &str) -> Option<PathBuf> {
    let path = bookmarks::local_path(target)?;
    (path.is_absolute() && rf_core::history::redact_credentials(target) == target).then_some(path)
}

fn folder_links(paths: impl Iterator<Item = PathBuf>) -> Vec<Bookmark> {
    let mut children = Vec::new();
    for path in paths.filter_map(|p| folder_target(p.to_str()?)) {
        bookmarks::insert(&mut children, None, Bookmark::for_path(&path));
    }
    children
}

impl Workspace {
    pub(super) fn save_group_item(&self, group: &TabGroup, cx: &App) -> Item {
        let name = group.name.clone();
        let paths = self.tabs.iter().filter(|t| t.group.as_ref() == Some(group))
            .flat_map(|t| std::iter::once(&t.left).chain(t.right.as_ref()))
            .filter_map(|v| v.read(cx).location().path().map(Path::to_path_buf));
        let children = folder_links(paths);
        let enabled = !children.is_empty();
        let label = t!("Grubu yer imi klasörü olarak kaydet");
        let label = if matches!(crate::i18n::active(), crate::i18n::Lang::Other(_)) && label == "Save group as bookmark folder" {
            if crate::i18n::active().code().starts_with("zh-") {
                format!("{}{}{}", t!("Farklı kaydet"), t!("Yer imleri"), t!("Klasör"))
            } else {
                format!("{} · {}", t!("Kaydet"), t!("Yer imleri çubuğu"))
            }
        } else { label.to_owned() };
        Item::action(label, MenuIcon::Lucide(L::Bookmark), move |_, cx| {
            let (name, children) = (name.clone(), children.clone());
            bookmarks::update(cx, move |list| {
                let name = free_name(&name, list.iter().map(Bookmark::name));
                bookmarks::insert(list, None, Bookmark::Folder { name, children });
            });
        }).enabled(enabled)
    }

    pub(in crate::workspace) fn bookmark_group_item(&self, name: &str, children: &[Bookmark], cx: &mut Context<Self>) -> Item {
        let name = name.to_owned();
        let me = cx.entity().downgrade();
        let paths: Vec<_> = bookmarks_bar::direct_links(children).filter_map(folder_target).collect();
        let enabled = !paths.is_empty();
        let label = t!("Sekme grubu olarak aç");
        let label = if matches!(crate::i18n::active(), crate::i18n::Lang::Other(_)) && label == "Open as tab group" {
            format!("{} · {}", t!("Aç"), crate::settings_spec::row_title("tab_groups", t!("Sekme grupları")))
        } else { label.to_owned() };
        Item::action(label, MenuIcon::Lucide(L::FolderPlus), move |w, cx| {
            let _ = me.update(cx, |ws, cx| ws.open_bookmark_group(name.clone(), paths.clone(), w, cx));
        }).enabled(enabled)
    }

    fn open_bookmark_group(&self, name: String, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        // A bookmark can also start a program. Only directories belong in this command.
        let probe = cx.background_spawn(async move {
            paths.into_iter().filter(|p| p.is_dir()).collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let folders = probe.await;
            let _ = this.update_in(cx, |ws, w, cx| {
                if folders.is_empty() {
                    crate::prompt::notice(t!("Yer imleri"), t!("Klasör bulunamadı").to_string(), w, cx);
                    return;
                }
                if folders.len() <= 15 {
                    return ws.add_bookmarked_group(&name, &folders, w, cx);
                }
                let me = cx.entity().downgrade();
                let what = format!("{} {}", crate::i18n::items(folders.len()), t!("aynı anda açılacak."));
                use crate::prompt::{Button, Kind};
                crate::prompt::show(t!("Öğeler açılsın mı?"), Some(what), None, vec![
                    Button::new(t!("Aç"), Kind::Primary, move |_, w, cx| {
                        let _ = me.update(cx, |ws, cx| ws.add_bookmarked_group(&name, &folders, w, cx));
                        Ok(())
                    }),
                    Button::cancel(),
                ], w, cx);
            });
        }).detach();
    }

    fn add_bookmarked_group(&mut self, name: &str, folders: &[PathBuf], w: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() || !cx.global::<crate::settings::Settings>().tab_groups || folders.is_empty() {
            return;
        }
        let name = free_name(name, self.group_heads().map(|(_, g)| g.name.as_str()));
        let group = TabGroup { name, color: COLORS[self.group_heads().count() % COLORS.len()].1, folded: false };
        let first = self.tabs.len();
        for path in folders {
            // Keep any tab already showing this folder in its own group.
            self.add_quiet_tab(Location::Path(path.clone()), w, cx);
            self.tabs.last_mut().unwrap().group = Some(group.clone());
        }
        self.tab_scrolled_to = None;
        self.activate(first, w, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{Bookmark, bookmarks, bookmarks_bar, folder_links, folder_target, free_name};

    #[test]
    fn links_that_cannot_open_as_folders_never_enter_the_saved_group() {
        let targets = ["ftp://user:secret@host/path", "sftp://server/path", "https://example.org", "tag:3", "relative"];
        assert!(targets.iter().all(|s| folder_target(s).is_none()));
        assert!(folder_links(targets.into_iter().map(std::path::PathBuf::from)).is_empty());
    }

    #[test]
    fn saving_a_group_keeps_the_first_copy_of_each_folder_in_order() {
        let base = std::env::temp_dir();
        let a = base.join("A");
        let b = base.join("B");
        let links = folder_links([a.clone(), b.clone(), a.clone()].into_iter());
        assert_eq!(links, [Bookmark::for_path(&a), Bookmark::for_path(&b)]);
        assert_eq!(bookmarks_bar::direct_links(&links).filter_map(folder_target).collect::<Vec<_>>(), [a, b]);
    }

    #[test]
    fn opening_the_same_folder_again_does_not_merge_the_two_groups() {
        assert_eq!(free_name("Project", std::iter::empty()), "Project");
        assert_eq!(free_name("Project", ["project", "Project (2)"].into_iter()), "Project (3)");
    }
}
