//! Confined runtime links. Ordinary model/archive extraction never enables this.
//! Links are deferred so archive writes cannot traverse a link created earlier.
use std::{
    collections::HashMap,
    fs,
    path::{Component, Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
};

#[derive(Default)]
pub(super) struct DeferredLinks {
    hard: Vec<(PathBuf, PathBuf)>,
    symbolic: Vec<(PathBuf, PathBuf)>,
}

impl DeferredLinks {
    pub(super) fn push(
        &mut self,
        path: PathBuf,
        target: PathBuf,
        hard: bool,
    ) -> Result<(), String> {
        if self.hard.len() + self.symbolic.len() >= 4096 {
            return Err("Runtime archive exceeds its link limit.".into());
        }
        // TAR hard links use archive-root-relative names; symlinks use their
        // containing directory. Both must be relocatable within this payload.
        let base = if hard {
            Path::new("")
        } else {
            path.parent().ok_or("Invalid link path.")?
        };
        let resolved = relative_target(base, &target)?;
        if hard {
            self.hard.push((path, resolved));
        } else {
            self.symbolic.push((path, target));
        }
        Ok(())
    }

    pub(super) fn create(
        self,
        root: &Path,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<(), String> {
        let mut hard_by_path = HashMap::new();
        for (index, (path, _)) in self.hard.iter().enumerate() {
            if hard_by_path.insert(path.clone(), index).is_some() {
                return Err("Runtime archive contains duplicate link paths.".into());
            }
        }
        let mut state = vec![0_u8; self.hard.len()];
        for index in 0..self.hard.len() {
            create_hard_link(
                index,
                root,
                &self.hard,
                &hard_by_path,
                &mut state,
                cancel,
                0,
            )?;
        }
        for (path, target) in &self.symbolic {
            crate::artifact_download::ensure_download_not_cancelled(cancel)?;
            prepare_parent(root, path)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, root.join(path))
                .map_err(|e| format!("Cannot create confined runtime link: {e}"))?;
            #[cfg(not(unix))]
            {
                let _ = target;
                return Err(
                    "This runtime archive requires symbolic links unsupported on this platform."
                        .into(),
                );
            }
        }
        for (path, _) in &self.symbolic {
            crate::artifact_download::ensure_download_not_cancelled(cancel)?;
            validate_confined_link(root, &root.join(path))?;
        }
        Ok(())
    }
}

fn create_hard_link(
    index: usize,
    root: &Path,
    links: &[(PathBuf, PathBuf)],
    by_path: &HashMap<PathBuf, usize>,
    state: &mut [u8],
    cancel: Option<&Arc<AtomicBool>>,
    depth: usize,
) -> Result<(), String> {
    crate::artifact_download::ensure_download_not_cancelled(cancel)?;
    if state[index] == 2 {
        return Ok(());
    }
    if state[index] == 1 || depth > 64 {
        return Err("Runtime archive hard links contain a cycle or excessive nesting.".into());
    }
    state[index] = 1;
    let (path, target) = &links[index];
    if let Some(&next) = by_path.get(target) {
        create_hard_link(next, root, links, by_path, state, cancel, depth + 1)?;
    }
    prepare_parent(root, path)?;
    let source = root.join(target);
    if !fs::symlink_metadata(&source).is_ok_and(|m| m.is_file()) {
        return Err("Runtime hard link has a missing or non-regular target.".into());
    }
    fs::hard_link(source, root.join(path))
        .map_err(|e| format!("Cannot create runtime hard link: {e}"))?;
    state[index] = 2;
    Ok(())
}

fn prepare_parent(root: &Path, path: &Path) -> Result<(), String> {
    let mut current = root.to_path_buf();
    for part in path
        .parent()
        .ok_or("Invalid runtime link parent.")?
        .components()
    {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err("Runtime link parent contains a link or non-directory.".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|e| e.to_string())?;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn relative_target(base: &Path, target: &Path) -> Result<PathBuf, String> {
    if target.as_os_str().is_empty() {
        return Err("Runtime link target is empty.".into());
    }
    let mut result = base.to_path_buf();
    for component in target.components() {
        match component {
            Component::Normal(name) => {
                super::safe_path(Path::new(name))?;
                result.push(name);
            }
            Component::CurDir => {}
            Component::ParentDir if result.pop() => {}
            _ => return Err("Runtime archive link escapes its installation.".into()),
        }
    }
    super::safe_path(&result)?;
    Ok(result)
}

pub(in crate::artifact_install) fn validate_confined_link(
    root: &Path,
    path: &Path,
) -> Result<(), String> {
    let relative = path.strip_prefix(root).map_err(|e| e.to_string())?;
    let target = fs::read_link(path).map_err(|e| format!("Cannot inspect runtime link: {e}"))?;
    relative_target(
        relative.parent().ok_or("Invalid runtime link path.")?,
        &target,
    )?;
    let resolved = path
        .canonicalize()
        .map_err(|_| "Runtime link is dangling or cyclic.")?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    if !resolved.starts_with(root)
        || !fs::metadata(&resolved).is_ok_and(|m| m.is_file() || m.is_dir())
    {
        return Err("Runtime link resolves outside its installation or to a special file.".into());
    }
    Ok(())
}
