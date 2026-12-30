//! The shelf's library folders ([`ShelfEntry::path`]) for the breadcrumb above the search and the Filter by path tree

use std::collections::BTreeSet;

use craft::ui::bars::BreadcrumbBar;
use craft::ui::contract::{Entry, Show as _};
use egui::Ui;

use crate::i18n::tr;
use crate::shelf_entry::{LIBRARIES, ShelfEntry};

/// The folder paths of `entries`, each a library id then folder names
pub(crate) fn paths<'a>(entries: impl IntoIterator<Item = &'a ShelfEntry>) -> Vec<Vec<String>> {
    let unique_paths: BTreeSet<Vec<&str>> = entries.into_iter().map(ShelfEntry::path).collect();

    unique_paths.into_iter().map(|segments| segments.into_iter().map(str::to_string).collect()).collect()
}

/// `paths` and every library, even one with nothing in it (the picker always lists them all)
pub(crate) fn with_every_library(mut paths: Vec<Vec<String>>) -> Vec<Vec<String>> {
    paths.extend(LIBRARIES.iter().map(|(id, _)| vec![id.to_string()]));
    paths.sort();
    paths.dedup();
    paths
}

/// The folders right below `prefix` (libraries in their usual order, folders by name)
pub(crate) fn children(paths: &[Vec<String>], prefix: &[String]) -> Vec<String> {
    let mut children = Vec::new();
    for path in paths.iter().filter(|path| path.len() > prefix.len() && path.starts_with(prefix)) {
        if let Some(child) = path.get(prefix.len())
            && !children.contains(child)
        {
            children.push(child.clone());
        }
    }

    if prefix.is_empty() {
        children.sort_by_key(|library| LIBRARIES.iter().position(|(id, _)| id == library));
    }
    children
}

/// A folder's shown name: libraries by their name, folders (type and category names) translated
pub(crate) fn name(level: usize, segment: &str) -> &str {
    match LIBRARIES.iter().find(|(id, _)| *id == segment) {
        Some((_, library)) if level == 0 => tr(library),
        _ => tr(segment),
    }
}

/// "All libraries › Library › Folder": crumb `i` is the folder `path[..i]` (crumb 0 is every library) and its menu lists the folders inside it, so a pick writes the full path of the folder it names
pub(crate) fn breadcrumb(ui: &mut Ui, paths: &[Vec<String>], path: &mut Vec<String>) {
    let crumbs: Vec<Entry<Vec<String>>> = (0..=path.len())
        .map(|level| {
            let shown = if level == 0 { tr("All libraries") } else { name(level - 1, &path[level - 1]) };
            Entry::new(path[..level].to_vec(), shown.to_owned())
        })
        .collect();
    let menus: Vec<Vec<Entry<Vec<String>>>> = (0..=path.len())
        .map(|level| {
            let mut rows = Vec::new();
            if level == 0 {
                rows.push(Entry::new(Vec::new(), tr("All libraries")).checked(path.is_empty()));
            }
            for child in children(paths, &path[..level]) {
                let full: Vec<String> = path[..level].iter().cloned().chain([child.clone()]).collect();
                rows.push(Entry::new(full, name(level, &child).to_owned()).checked(path.get(level) == Some(&child)));
            }
            rows
        })
        .collect();

    if let Some(picked) = BreadcrumbBar::with_menus(tr("Library folder"), &crumbs, &menus).show(ui).picked {
        *path = picked;
    }
}
