use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::engine::detect::detect_format_from_path;
use crate::engine::types::MediaKind;
use crate::fs_tree::roots::RootEntry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    Directory,
    File(MediaKind),
    SymlinkLoop,
    Error(String),
}

#[derive(Debug, Clone)]
pub struct TreeNode {
    pub path: PathBuf,
    pub name: String,
    pub kind: NodeKind,
    pub size_bytes: Option<u64>,
    pub is_hidden: bool,
    pub expanded: bool,
    pub children_loaded: bool,
    pub children: Vec<TreeNode>,
    pub error: Option<String>,
}

/// Flattened visible row for TUI rendering and selection indexing.
#[derive(Debug, Clone)]
pub struct VisibleRow {
    pub indices: Vec<usize>,
    pub depth: usize,
    pub path: PathBuf,
    pub name: String,
    pub kind: NodeKind,
    pub size_bytes: Option<u64>,
    pub expanded: bool,
    pub error: Option<String>,
}

/// Lazy-loaded directory tree state with hidden-file toggle and incremental filter.
#[derive(Debug, Clone)]
pub struct FileTree {
    pub roots: Vec<TreeNode>,
    pub show_hidden: bool,
    pub filter: String,
}

impl FileTree {
    pub fn from_roots(entries: Vec<RootEntry>) -> Self {
        let mut roots: Vec<TreeNode> = entries
            .into_iter()
            .map(|r| TreeNode {
                path: r.path,
                name: r.label,
                kind: NodeKind::Directory,
                size_bytes: None,
                is_hidden: false,
                expanded: false,
                children_loaded: false,
                children: Vec::new(),
                error: None,
            })
            .collect();

        // Auto-expand the first root when there is only one (e.g. `~` on Unix or `--path <dir>`).
        if roots.len() == 1 {
            let mut visited = HashSet::new();
            if let Ok(canon) = fs::canonicalize(&roots[0].path) {
                visited.insert(canon);
            }
            expand_node(&mut roots[0], &visited);
        }

        Self {
            roots,
            show_hidden: false,
            filter: String::new(),
        }
    }

    /// Replaces the tree roots cleanly (used when switching between `~`, `/`, or Windows drives).
    pub fn set_roots(&mut self, entries: Vec<RootEntry>) {
        let new_tree = Self::from_roots(entries);
        self.roots = new_tree.roots;
    }

    /// Returns flattened visible rows matching `show_hidden` and `filter`.
    pub fn visible_rows(&self) -> Vec<VisibleRow> {
        let mut rows = Vec::new();
        let filter_lc = self.filter.trim().to_ascii_lowercase();
        for (i, root) in self.roots.iter().enumerate() {
            collect_visible(root, vec![i], 0, self.show_hidden, &filter_lc, true, &mut rows);
        }
        rows
    }

    /// Expands the node at `indices`, lazily reading directory contents and checking symlink loops.
    pub fn expand(&mut self, indices: &[usize]) {
        let ancestors = self.ancestor_canonical_paths(indices);
        if let Some(node) = self.get_mut(indices)
            && matches!(node.kind, NodeKind::Directory)
        {
            expand_node(node, &ancestors);
        }
    }

    /// Collapses the node at `indices`.
    pub fn collapse(&mut self, indices: &[usize]) {
        if let Some(node) = self.get_mut(indices) {
            node.expanded = false;
        }
    }

    /// Refreshes a directory node's children (e.g., after cleaning creates a `cleaned_*` output).
    pub fn reload_dir(&mut self, indices: &[usize]) {
        let ancestors = self.ancestor_canonical_paths(indices);
        if let Some(node) = self.get_mut(indices)
            && matches!(node.kind, NodeKind::Directory)
        {
            node.children_loaded = false;
            node.children.clear();
            node.error = None;
            expand_node(node, &ancestors);
        }
    }

    pub fn get(&self, indices: &[usize]) -> Option<&TreeNode> {
        let (&first, rest) = indices.split_first()?;
        let mut cur = self.roots.get(first)?;
        for &idx in rest {
            cur = cur.children.get(idx)?;
        }
        Some(cur)
    }

    fn get_mut(&mut self, indices: &[usize]) -> Option<&mut TreeNode> {
        let (&first, rest) = indices.split_first()?;
        let mut cur = self.roots.get_mut(first)?;
        for &idx in rest {
            cur = cur.children.get_mut(idx)?;
        }
        Some(cur)
    }

    fn ancestor_canonical_paths(&self, indices: &[usize]) -> HashSet<PathBuf> {
        let mut set = HashSet::new();
        let Some((&first, rest)) = indices.split_first() else {
            return set;
        };
        let Some(mut cur) = self.roots.get(first) else {
            return set;
        };
        if let Ok(canon) = fs::canonicalize(&cur.path) {
            set.insert(canon);
        }
        for &idx in rest {
            if let Some(next) = cur.children.get(idx) {
                cur = next;
                if let Ok(canon) = fs::canonicalize(&cur.path) {
                    set.insert(canon);
                }
            } else {
                break;
            }
        }
        set
    }
}

fn expand_node(node: &mut TreeNode, ancestors: &HashSet<PathBuf>) {
    node.expanded = true;
    if node.children_loaded {
        return;
    }

    node.children_loaded = true;
    node.error = None;

    let read_dir = match fs::read_dir(&node.path) {
        Ok(rd) => rd,
        Err(e) => {
            node.error = Some(e.to_string());
            return;
        }
    };

    let mut dirs = Vec::new();
    let mut files = Vec::new();

    for entry_res in read_dir {
        let entry = match entry_res {
            Ok(e) => e,
            Err(e) => {
                dirs.push(TreeNode {
                    path: node.path.clone(),
                    name: format!("<unreadable: {e}>"),
                    kind: NodeKind::Error(e.to_string()),
                    size_bytes: None,
                    is_hidden: false,
                    expanded: false,
                    children_loaded: true,
                    children: Vec::new(),
                    error: Some(e.to_string()),
                });
                continue;
            }
        };

        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let hidden = is_hidden_entry(&path, &name);

        let sym_meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                files.push(TreeNode {
                    path,
                    name,
                    kind: NodeKind::Error(e.to_string()),
                    size_bytes: None,
                    is_hidden: hidden,
                    expanded: false,
                    children_loaded: true,
                    children: Vec::new(),
                    error: Some(e.to_string()),
                });
                continue;
            }
        };

        let is_symlink = sym_meta.file_type().is_symlink();
        let target_meta = if is_symlink {
            match fs::metadata(&path) {
                Ok(m) => m,
                Err(e) => {
                    files.push(TreeNode {
                        path,
                        name,
                        kind: NodeKind::Error(format!("Broken symlink: {e}")),
                        size_bytes: None,
                        is_hidden: hidden,
                        expanded: false,
                        children_loaded: true,
                        children: Vec::new(),
                        error: Some(e.to_string()),
                    });
                    continue;
                }
            }
        } else {
            sym_meta
        };

        if target_meta.is_dir() {
            if is_symlink
                && let Ok(canon) = fs::canonicalize(&path)
                && ancestors.contains(&canon)
            {
                dirs.push(TreeNode {
                    path,
                    name,
                    kind: NodeKind::SymlinkLoop,
                    size_bytes: None,
                    is_hidden: hidden,
                    expanded: false,
                    children_loaded: true,
                    children: Vec::new(),
                    error: Some("Symlink loop detected".to_string()),
                });
                continue;
            }

            dirs.push(TreeNode {
                path,
                name,
                kind: NodeKind::Directory,
                size_bytes: None,
                is_hidden: hidden,
                expanded: false,
                children_loaded: false,
                children: Vec::new(),
                error: None,
            });
        } else if target_meta.is_file() {
            let media_kind = detect_format_from_path(&path)
                .map(|f| f.kind())
                .unwrap_or(MediaKind::Unsupported);
            files.push(TreeNode {
                path,
                name,
                kind: NodeKind::File(media_kind),
                size_bytes: Some(target_meta.len()),
                is_hidden: hidden,
                expanded: false,
                children_loaded: true,
                children: Vec::new(),
                error: None,
            });
        }
    }

    dirs.sort_by_key(|a| a.name.to_lowercase());
    files.sort_by_key(|a| a.name.to_lowercase());
    dirs.extend(files);
    node.children = dirs;
}

fn collect_visible(
    node: &TreeNode,
    indices: Vec<usize>,
    depth: usize,
    show_hidden: bool,
    filter_lc: &str,
    is_root: bool,
    out: &mut Vec<VisibleRow>,
) {
    if !is_root && !show_hidden && node.is_hidden {
        return;
    }

    let self_matches = filter_lc.is_empty()
        || is_root
        || node.name.to_lowercase().contains(filter_lc);

    if matches!(node.kind, NodeKind::Directory) {
        let mut child_rows = Vec::new();
        if node.expanded {
            for (ci, child) in node.children.iter().enumerate() {
                let mut child_idx = indices.clone();
                child_idx.push(ci);
                collect_visible(
                    child,
                    child_idx,
                    depth + 1,
                    show_hidden,
                    filter_lc,
                    false,
                    &mut child_rows,
                );
            }
        }
        if self_matches || !child_rows.is_empty() {
            out.push(VisibleRow {
                indices,
                depth,
                path: node.path.clone(),
                name: node.name.clone(),
                kind: node.kind.clone(),
                size_bytes: node.size_bytes,
                expanded: node.expanded,
                error: node.error.clone(),
            });
            out.extend(child_rows);
        }
    } else if self_matches {
        out.push(VisibleRow {
            indices,
            depth,
            path: node.path.clone(),
            name: node.name.clone(),
            kind: node.kind.clone(),
            size_bytes: node.size_bytes,
            expanded: node.expanded,
            error: node.error.clone(),
        });
    }
}

fn is_hidden_entry(_path: &Path, name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if let Ok(meta) = fs::symlink_metadata(_path) {
            return (meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN) != 0;
        }
    }
    false
}
