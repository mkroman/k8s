//! `gix`-backed Git history access for change selection.
//!
//! The repository is discovered once, then queried for revision resolution,
//! merge-base selection and changed paths. The diff is computed entirely with
//! `gix`; no `git` executable is invoked.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use astrarium_suite::Revision;
use astrarium_suite::manifest::Manifest;
use astrarium_suite::plan::{PreviousResults, SelectionRequest};
use gix::Error;
use gix::Id;
use gix::ObjectId;
use gix::Repository as GixRepository;
use gix::bstr::BStr;
use gix::diff::{Options, Rewrites};

use super::SelectionError;

/// A discovered Git repository with its working tree.
pub(super) struct Repository {
    inner: GixRepository,
    work_dir: PathBuf,
}

impl Repository {
    /// Discovers the repository containing `root`.
    pub(super) fn discover(root: &Path) -> Result<Self, SelectionError> {
        let inner = gix::discover(root).map_err(|error| {
            SelectionError::Git(format!(
                "failed to discover a Git repository at {}: {error}",
                root.display()
            ))
        })?;
        let work_dir = inner
            .workdir()
            .ok_or_else(|| SelectionError::Git("repository has no work tree".to_owned()))?
            .to_path_buf();
        Ok(Self { inner, work_dir })
    }

    /// Returns the repository's working tree path.
    #[must_use]
    pub(super) fn work_dir(&self) -> &Path {
        &self.work_dir
    }

    /// Resolves the requested head revision, defaulting to `HEAD`.
    pub(super) fn resolve_head(
        &self,
        request: &SelectionRequest,
    ) -> Result<ObjectId, SelectionError> {
        let spec = request.head.as_ref().map_or("HEAD", Revision::as_str);
        self.resolve_commit(spec)
    }

    /// Selects the base commit to diff the head against.
    pub(super) fn resolve_base(
        &self,
        manifest: &Manifest,
        request: &SelectionRequest,
        previous: &PreviousResults,
        head: ObjectId,
    ) -> Result<Option<ObjectId>, SelectionError> {
        if let Some(base) = &request.base {
            return Ok(Some(self.merge_base_or_tip(base.as_str(), head)?));
        }

        if let Some(previous_head) = previous
            .head_sha
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            && let Ok(previous_head) = self.resolve_commit(previous_head)
            && self
                .inner
                .is_ancestor(previous_head, head)
                .map_err(git_error("check whether the previous head is an ancestor"))?
        {
            // A force-push makes the previous head unrelated to this run. Fall
            // through to the configured base instead of diffing unrelated trees.
            return Ok(Some(previous_head));
        }

        let branch = &manifest.project.base_branch;
        for candidate in [format!("refs/remotes/origin/{branch}"), branch.to_owned()] {
            if let Ok(tip) = self.resolve_commit(&candidate) {
                return Ok(Some(self.merge_base_or_tip_id(tip, head)?));
            }
        }

        // The parent of the resolved head is `HEAD^` when the request head is
        // `HEAD`. Using the parent directly also keeps `--head` consistent.
        let parent = self
            .inner
            .find_commit(head)
            .map_err(git_error("read the head commit"))?
            .parent_ids()
            .next()
            .map(Id::detach);
        Ok(parent)
    }

    /// Reads a repository-relative file from a commit tree.
    ///
    /// Returns `Ok(None)` when the path is not present in the tree.
    pub(super) fn file_at(
        &self,
        commit: ObjectId,
        path: &Path,
    ) -> Result<Option<Vec<u8>>, SelectionError> {
        let tree = self
            .inner
            .find_object(commit)
            .map_err(git_error("read a revision tree"))?
            .peel_to_tree()
            .map_err(git_error("peel a revision to a tree"))?;
        let Some(entry) = tree
            .lookup_entry_by_path(path)
            .map_err(git_error("look up a repository path"))?
        else {
            return Ok(None);
        };
        if !entry.mode().is_blob() {
            return Err(SelectionError::Git(format!(
                "repository path {} is not a file",
                path.display()
            )));
        }
        let blob = entry
            .object()
            .map_err(git_error("read a repository file"))?
            .try_into_blob()
            .map_err(git_error("read a repository file as a blob"))?;
        Ok(Some(blob.data.clone()))
    }

    /// Returns the repository paths changed between `base` and `head`.
    pub(super) fn changed_paths(
        &self,
        base: Option<ObjectId>,
        head: ObjectId,
    ) -> Result<BTreeSet<PathBuf>, SelectionError> {
        let new_tree = self
            .inner
            .find_object(head)
            .map_err(git_error("read the head tree"))?
            .peel_to_tree()
            .map_err(git_error("peel the head to a tree"))?;
        let old_tree = base
            .map(|id| {
                self.inner
                    .find_object(id)
                    .map_err(git_error("read the base tree"))
                    .and_then(|object| {
                        object
                            .peel_to_tree()
                            .map_err(git_error("peel the base to a tree"))
                    })
            })
            .transpose()?;

        // Rename tracking makes a move count at both the old and new path. The
        // tree diff still reports directory entries, which are filtered below.
        let options = Options::default().with_rewrites(Some(Rewrites::default()));
        let changes = self
            .inner
            .diff_tree_to_tree(old_tree.as_ref(), &new_tree, options)
            .map_err(git_error("diff the base and head trees"))?;

        let mut paths = BTreeSet::new();
        for change in changes {
            // The tree diff also reports directories because their object ids
            // change when a child changes. Selection is about files.
            if change.entry_mode().is_tree() {
                continue;
            }
            insert_path(&mut paths, change.location());
            insert_path(&mut paths, change.source_location());
        }
        Ok(paths)
    }

    fn merge_base_or_tip(&self, spec: &str, head: ObjectId) -> Result<ObjectId, SelectionError> {
        let tip = self.resolve_commit(spec).map_err(|_| {
            SelectionError::Git(format!("cannot resolve the diff base revision {spec:?}"))
        })?;
        self.merge_base_or_tip_id(tip, head)
    }

    fn merge_base_or_tip_id(
        &self,
        tip: ObjectId,
        head: ObjectId,
    ) -> Result<ObjectId, SelectionError> {
        let base = self
            .inner
            .merge_base(tip, head)
            .map_err(git_error("find the merge base"))?;
        Ok(base.map_or(tip, Id::detach))
    }

    fn resolve_commit(&self, spec: &str) -> Result<ObjectId, SelectionError> {
        let id = self
            .inner
            .rev_parse_single(spec)
            .map_err(|error| SelectionError::Git(format!("cannot resolve {spec:?}: {error}")))?;
        let commit = self
            .inner
            .find_object(id)
            .map_err(git_error("read a revision object"))?
            .peel_to_commit()
            .map_err(git_error("peel a revision to a commit"))?;
        Ok(commit.id)
    }
}

fn insert_path(paths: &mut BTreeSet<PathBuf>, location: &BStr) {
    use gix::bstr::ByteSlice;

    if location.is_empty() {
        return;
    }
    paths.insert(PathBuf::from(location.to_str_lossy().into_owned()));
}

fn git_error(context: &'static str) -> impl FnOnce(Error) -> SelectionError {
    move |error| SelectionError::Git(format!("{context}: {error}"))
}
