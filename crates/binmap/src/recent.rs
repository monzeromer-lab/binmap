//! The projects opened before, so the next start offers them.

use std::path::{Path, PathBuf};

/// More than this and the list is no quicker than the file dialog.
const MOST: usize = 6;

/// Kept as one path a line, in the folder Linux sets aside for this.
pub struct RecentProjects {
    file: Option<PathBuf>,
}

impl Default for RecentProjects {
    fn default() -> Self {
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")));
        Self { file: state.map(|state| state.join("binmap/recent")) }
    }
}

impl binmap_gui::app::Recent for RecentProjects {
    fn list(&self) -> Vec<PathBuf> {
        let text = self.file.as_ref().and_then(|file| std::fs::read_to_string(file).ok());
        // One that has been moved or deleted is not worth offering.
        let paths = text.iter().flat_map(|text| text.lines()).map(PathBuf::from);
        let opens = |path: &PathBuf| path.is_dir() || binmap_build::engine::is_session(path);
        paths.filter(opens).take(MOST).collect()
    }

    /// Forgetting is not worth interrupting anyone for, so a list that cannot
    /// be written is only a list that does not grow.
    fn add(&self, project: &Path) {
        let Some(file) = &self.file else { return };
        let mut paths = self.list();
        paths.retain(|path| path != project);
        paths.insert(0, project.to_path_buf());
        paths.truncate(MOST);
        let lines: Vec<String> = paths.iter().map(|path| path.display().to_string()).collect();
        let _ = file.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(file, lines.join("\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use binmap_gui::app::Recent;

    #[test]
    fn the_newest_is_first_once_and_a_deleted_one_is_gone() {
        let folder = std::env::temp_dir().join(format!("binmap-recent-{}", std::process::id()));
        let (a, b) = (folder.join("a"), folder.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let recent = RecentProjects { file: Some(folder.join("state/recent")) };
        assert!(recent.list().is_empty());
        for path in [&a, &b, &a] {
            recent.add(path);
        }
        assert_eq!(recent.list(), [a, b.clone()]);
        std::fs::remove_dir(&b).unwrap();
        assert_eq!(recent.list().len(), 1);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
