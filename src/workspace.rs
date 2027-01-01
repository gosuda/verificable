//! Create the directory in which every child command runs.
//!
//! Cargo, rustup and Lake read settings from the directories above the one
//! they run in. Another user who can change any of those directories can
//! change what gets proved, so only the current user and root may own them.
use crate::Error;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

/// A new directory below directories that no other user can change. Dropping
/// this value removes a scratch directory but never a requested one.
#[derive(Debug)]
pub struct Workspace {
    dir: PathBuf,
    _scratch: Option<TempDir>,
}

impl Workspace {
    /// Create `keep`, or a scratch directory if there is no such request.
    pub fn create(keep: Option<&Path>) -> Result<Self, Error> {
        if let Some(path) = keep {
            return Self::keep(path);
        }
        Self::scratch(&env::temp_dir(), &caches())
    }

    /// The canonical path.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn keep(path: &Path) -> Result<Self, Error> {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        let parent = canonical(parent.unwrap_or(Path::new(".")))?;
        if let Some(reason) = exposed(&parent)? {
            return Err(Error::Evidence(format!(
                "{reason}, so another user could change the settings that apply to a workspace \
                 there. Choose a --keep path whose parent directories only you can write to"
            )));
        }
        let path = path.file_name().map_or(path.into(), |n| parent.join(n));
        private().create(&path)?;
        Ok(Self {
            dir: canonical(&path)?,
            _scratch: None,
        })
    }

    /// Parent shared by generated proof workspaces and disposable Cargo copies.
    #[doc(hidden)]
    pub fn scratch_parent() -> Result<PathBuf, Error> {
        Self::parent(&env::temp_dir(), &caches())
    }

    /// Try a sibling first for Cargo projects with relative path dependencies.
    /// Fall back to the regular private workspace when the parent is shared
    /// or cannot be written.
    #[doc(hidden)]
    pub fn project_copy(root: &Path) -> Result<Self, Error> {
        if let Some(parent) = root.parent()
            && let Ok(workspace) = Self::scratch(parent, &[])
        {
            return Ok(workspace);
        }
        Self::create(None)
    }

    // Linux shares /tmp between all users by default. Fall back to a directory
    // of our own next to the dependency cache instead of refusing to run.
    fn parent(temp: &Path, caches: &[Option<PathBuf>]) -> Result<PathBuf, Error> {
        let mut parent = canonical(temp)?;
        if let Some(reason) = exposed(&parent)? {
            let mut others = String::new();
            let own = caches.iter().flatten().find_map(|cache| {
                let own = cache.join("verificable/work");
                private_directory(&own)
                    .map_err(|e| others += &format!(" {} is no alternative: {e}.", own.display()))
                    .ok()
            });
            if others.is_empty() {
                others = " HOME names no directory to use instead.".into();
            }
            parent = own.ok_or_else(|| {
                Error::Evidence(format!(
                    "{reason}, so another user could change the settings that apply to a \
                     workspace there.{others} Set TMPDIR to a directory that only you can write to"
                ))
            })?;
        }
        Ok(parent)
    }

    fn scratch(temp: &Path, caches: &[Option<PathBuf>]) -> Result<Self, Error> {
        let parent = Self::parent(temp, caches)?;
        let mut builder = tempfile::Builder::new();
        builder.prefix("verificable-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let scratch = builder.tempdir_in(parent)?;
        Ok(Self {
            dir: canonical(scratch.path())?,
            _scratch: Some(scratch),
        })
    }
}

/// The base of the cache for the extraction tools and Lean dependencies. It
/// follows the same rule, because a proof relies on both.
pub(crate) fn shared_cache() -> Result<PathBuf, Error> {
    private_cache(&caches())
}

fn private_cache(caches: &[Option<PathBuf>]) -> Result<PathBuf, Error> {
    let mut reasons = Vec::new();
    for cache in caches.iter().flatten() {
        match existing(cache).and_then(|dir| exposed(&dir)) {
            Ok(None) => return Ok(cache.clone()),
            Ok(Some(reason)) => reasons.push(reason),
            Err(e) => reasons.push(e.to_string()),
        }
    }
    reasons.dedup();
    if reasons.is_empty() {
        reasons.push("HOME names no directory".into());
    }
    Err(Error::Evidence(format!(
        "no private directory for the extraction tools and Lean dependencies: {}. Set \
         XDG_CACHE_HOME to an absolute path that only you can write to",
        reasons.join(", and ")
    )))
}

// The usual cache directory, then the one in the home that the user file names.
fn caches() -> [Option<PathBuf>; 2] {
    [
        cache_home(env::var_os("XDG_CACHE_HOME"), env::var_os("HOME")),
        own_home().map(|home| home.join(".cache")),
    ]
}

// The canonical path of the part that is already there.
fn existing(path: &Path) -> io::Result<PathBuf> {
    let found = path.ancestors().find_map(|p| p.canonicalize().ok());
    found.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, path.display().to_string()))
}

// Look before creating anything. Nobody else can add the rest of the path once
// the existing part is private.
pub(crate) fn private_directory(path: &Path) -> Result<PathBuf, String> {
    let create = || {
        if let Some(reason) = exposed(&existing(path)?)? {
            return Ok(Err(reason));
        }
        private().recursive(true).create(path)?;
        path.canonicalize().map(Ok)
    };
    create().unwrap_or_else(|e: io::Error| Err(e.to_string()))
}

/// The base of the XDG cache directory. A relative setting has no meaning.
pub(crate) fn cache_home(
    xdg: Option<impl Into<PathBuf>>,
    home: Option<impl Into<PathBuf>>,
) -> Option<PathBuf> {
    let absolute = |p: &PathBuf| p.is_absolute();
    xdg.map(Into::into).filter(absolute).or_else(|| {
        home.map(Into::into)
            .filter(absolute)
            .map(|p| p.join(".cache"))
    })
}

pub(crate) fn canonical(path: &Path) -> io::Result<PathBuf> {
    path.canonicalize()
        .map(ordinary)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

// Windows returns \\?\C:\... for a canonical path. A slash separates nothing
// in that form, and tools that add one to a path then find no file.
fn ordinary(path: PathBuf) -> PathBuf {
    let rest = path.to_str().and_then(|text| text.strip_prefix(r"\\?\"));
    match rest.filter(|rest| rest.as_bytes().get(1) == Some(&b':')) {
        Some(rest) => rest.into(),
        None => path,
    }
}

pub(crate) fn private() -> fs::DirBuilder {
    #[allow(unused_mut)]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
}

// Proofs don't run natively on Windows, where access depends on inherited
// control lists and the default temporary directory belongs to one user.
#[cfg(not(unix))]
pub(crate) fn exposed(_dir: &Path) -> io::Result<Option<String>> {
    Ok(None)
}

#[cfg(not(unix))]
fn own_home() -> Option<PathBuf> {
    None
}

// CI containers often run as root with a HOME that belongs to the host's user.
// The local user file still names a directory of our own.
#[cfg(unix)]
fn own_home() -> Option<PathBuf> {
    let users = fs::read_to_string("/etc/passwd").ok()?;
    listed_home(&users, rustix::process::geteuid().as_raw())
}

#[cfg(unix)]
fn listed_home(users: &str, user: u32) -> Option<PathBuf> {
    // name:password:UID:GID:comment:home:shell
    let mut users = users
        .lines()
        .map(|line| line.split(':').collect::<Vec<_>>());
    let fields = users.find(|fields| fields.get(2).and_then(|n| n.parse().ok()) == Some(user))?;
    let home = PathBuf::from(fields.get(5)?);
    home.is_absolute().then_some(home)
}

/// Explain which directory, from a canonical path up to the root, another user
/// can change. The sticky bit doesn't help: it still allows new files.
#[cfg(unix)]
pub(crate) fn exposed(dir: &Path) -> io::Result<Option<String>> {
    exposed_by(dir, rustix::process::geteuid().as_raw())
}

#[cfg(unix)]
fn exposed_by(dir: &Path, user: u32) -> io::Result<Option<String>> {
    use std::os::unix::fs::MetadataExt;

    for dir in dir.ancestors() {
        let meta = fs::symlink_metadata(dir)?;
        let reason = if ![0, user].contains(&meta.uid()) {
            "belongs to another user"
        } else if meta.mode() & 0o002 != 0 {
            "is writable by every user"
        } else if meta.mode() & 0o020 != 0 && meta.gid() != 0 && !own_group(meta.gid(), user) {
            "is writable by its group"
        } else {
            continue;
        };
        return Ok(Some(format!("{} {reason}", dir.display())));
    }
    Ok(None)
}

#[cfg(unix)]
pub(crate) fn own_group(gid: u32, user: u32) -> bool {
    let read = |path| fs::read_to_string(path).unwrap_or_default();
    only_member(&read("/etc/group"), &read("/etc/passwd"), gid, user)
}

// Debian, Ubuntu and Fedora give each user a group of their own and a umask of
// 002, so that user's ordinary directories are writable by the group. Accept
// this only if the local files list the group and nobody else belongs to it.
#[cfg(unix)]
fn only_member(groups: &str, users: &str, gid: u32, user: u32) -> bool {
    // name:password:UID:GID:... and name:password:GID:member,member
    let id = |field: Option<&&str>| field.and_then(|n| n.parse::<u32>().ok());
    let (mut name, mut listed) = (None, false);
    for line in users.lines() {
        let fields: Vec<_> = line.split(':').collect();
        if id(fields.get(2)) == Some(user) {
            name = fields.first().copied();
        } else if id(fields.get(3)) == Some(gid) {
            return false;
        }
    }
    for line in groups.lines() {
        let fields: Vec<_> = line.split(':').collect();
        if id(fields.get(2)) == Some(gid) {
            listed = true;
            let mut members = fields.get(3).into_iter().flat_map(|m| m.split(','));
            if members.any(|m| !m.is_empty() && Some(m) != name) {
                return false;
            }
        }
    }
    listed && name.is_some()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn mode(path: &Path) -> u32 {
        path.metadata().unwrap().permissions().mode() & 0o7777
    }

    // Set the mode explicitly. The process umask can remove bits from mkdir.
    fn folder(path: PathBuf, mode: u32) -> PathBuf {
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    fn refused(result: Result<Workspace, Error>) -> String {
        match result {
            Err(Error::Evidence(reason)) => reason,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn windows_paths_keep_the_form_that_other_tools_read() {
        for (path, expected) in [
            (r"\\?\C:\a\b", r"C:\a\b"),
            // This one has no other form.
            (r"\\?\UNC\host\share", r"\\?\UNC\host\share"),
            ("/tmp/a", "/tmp/a"),
        ] {
            assert_eq!(ordinary(path.into()), Path::new(expected));
        }
    }

    #[test]
    fn cargo_copies_only_use_private_siblings() {
        let base = Workspace::create(None).unwrap();
        let root = folder(base.dir().join("project"), 0o700);
        let copy = Workspace::project_copy(&root).unwrap();
        assert_eq!(copy.dir().parent(), Some(base.dir()));
        assert_eq!(mode(copy.dir()), 0o700);

        let shared = folder(base.dir().join("shared"), 0o1777);
        let root = folder(shared.join("project"), 0o700);
        let copy = Workspace::project_copy(&root).unwrap();
        assert!(!copy.dir().starts_with(&shared));
        assert_eq!(mode(copy.dir()), 0o700);
        assert!(exposed(copy.dir()).unwrap().is_none());
    }

    #[test]
    fn scratch_moves_out_of_a_directory_that_others_can_change() {
        let base = Workspace::create(None).unwrap();
        let base = base.dir();
        let usual = Workspace::scratch(&folder(base.join("usual"), 0o755), &[]).unwrap();
        assert_eq!(usual.dir().parent(), Some(&*base.join("usual")));
        assert_eq!(mode(usual.dir()), 0o700);

        let cache = base.join("cache");
        for (name, permissions) in [("sticky", 0o1777), ("open", 0o777), ("other", 0o702)] {
            let shared = folder(base.join(name), permissions);
            // An own directory below a shared one is no better.
            let nested = folder(shared.join("nested"), 0o700);
            for temp in [&shared, &nested] {
                let workspace = Workspace::scratch(temp, &[Some(cache.clone())]).unwrap();
                let dir = workspace.dir().to_owned();
                assert_eq!(dir.parent(), Some(&*cache.join("verificable/work")));
                assert_eq!((mode(&dir), mode(&cache)), (0o700, 0o700));
                drop(workspace);
                assert!(!dir.exists());
                assert_eq!(
                    temp.read_dir().unwrap().count(),
                    usize::from(temp == &shared)
                );

                let missing = refused(Workspace::scratch(temp, &[None, None]));
                assert!(missing.contains("HOME") && missing.contains("TMPDIR"));
                let bad = Some(shared.join("cache"));
                let both = refused(Workspace::scratch(temp, &[bad.clone(), None]));
                let reason = format!("{} is writable by every user", shared.display());
                assert_eq!(both.matches(&reason).count(), 2, "{both}");
                // The home in the user file follows a HOME of somebody else.
                let last = Workspace::scratch(temp, &[bad, Some(cache.clone())]).unwrap();
                assert!(last.dir().starts_with(&cache));
                assert!(!shared.join("cache").exists());
            }
        }
    }

    #[test]
    fn the_shared_cache_needs_private_parents() {
        let base = Workspace::create(None).unwrap();
        let base = base.dir();
        let shared = folder(base.join("shared"), 0o777);
        let (own, bad) = (base.join("home/.cache"), shared.join("cache"));
        // The usual directory wins, whether or not it exists.
        let usual = private_cache(&[Some(own.clone()), Some(base.join("other"))]);
        assert_eq!(usual.unwrap(), own);
        assert!(!own.exists());
        let fallback = private_cache(&[Some(bad.clone()), Some(own.clone())]);
        assert_eq!(fallback.unwrap(), own);
        for (caches, expected) in [
            ([Some(bad.clone()), Some(bad)], "is writable by every user"),
            ([None, None], "HOME names no directory"),
        ] {
            let Err(Error::Evidence(reason)) = private_cache(&caches) else {
                panic!("accepted {caches:?}");
            };
            assert_eq!(reason.matches(expected).count(), 1, "{reason}");
            assert!(reason.contains("Set XDG_CACHE_HOME"), "{reason}");
        }
    }

    #[test]
    fn an_unusable_candidate_does_not_hide_the_next_one() {
        let base = Workspace::create(None).unwrap();
        let base = base.dir();
        let shared = folder(base.join("shared"), 0o777);
        // Nothing can be created below a file, whoever runs this test.
        fs::write(base.join("file"), "").unwrap();
        let file = Some(base.join("file"));
        let good = Some(base.join("cache"));
        let workspace = Workspace::scratch(&shared, &[file.clone(), good]).unwrap();
        assert!(workspace.dir().starts_with(base.join("cache")));
        let reason = refused(Workspace::scratch(&shared, &[file]));
        assert!(reason.contains("file/verificable/work is no alternative"));
    }

    #[test]
    fn the_user_file_names_the_home_of_the_effective_user() {
        let users = "root:x:0:0:root:/root:/bin/sh
short:x:7
nobody:x:65534:65534::relative:/bin/sh
ann:x:1000:1000:Ann:/home/ann:/bin/sh";
        let home = |user| listed_home(users, user);
        assert_eq!(home(0), Some("/root".into()));
        assert_eq!(home(1000), Some("/home/ann".into()));
        for user in [7, 65534, 1001] {
            assert_eq!(home(user), None);
        }
    }

    #[test]
    fn a_requested_directory_needs_private_parents() {
        let base = Workspace::create(None).unwrap();
        let base = base.dir();
        let kept = base.join("kept");
        drop(Workspace::create(Some(&kept)).unwrap());
        assert_eq!(mode(&kept), 0o700);
        assert!(matches!(
            Workspace::create(Some(&kept)),
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::AlreadyExists
        ));

        let shared = folder(base.join("shared"), 0o777);
        let nested = folder(shared.join("nested"), 0o700);
        // The parent on disk counts, not the one in the spelling of the path.
        let link = base.join("link");
        symlink(&nested, &link).unwrap();
        for parent in [&shared, &nested, &link] {
            let reason = refused(Workspace::create(Some(&parent.join("kept"))));
            let expected = format!("{} is writable by every user", shared.display());
            assert!(reason.starts_with(&expected), "{reason}");
            assert!(reason.contains("--keep"));
        }
        assert_eq!(nested.read_dir().unwrap().count(), 0);
        assert_eq!(shared.read_dir().unwrap().count(), 1);
    }

    #[test]
    fn only_root_and_the_current_user_may_own_a_parent() {
        let base = Workspace::create(None).unwrap();
        assert_eq!(exposed(base.dir()).unwrap(), None);
        let user = rustix::process::geteuid().as_raw();
        // When root runs this test, root owns every parent.
        let foreign =
            (user != 0).then(|| format!("{} belongs to another user", base.dir().display()));
        assert_eq!(exposed_by(base.dir(), user + 1).unwrap(), foreign);
        assert_eq!(exposed_by(Path::new("/"), user + 1).unwrap(), None);
    }

    #[test]
    fn a_group_is_private_only_when_nobody_else_can_belong_to_it() {
        let users = "root:x:0:0:root:/root:/bin/sh
ann:x:1000:1000::/home/ann:/bin/sh
bob:x:1001:1001::/home/bob:/bin/sh
eve:x:1002:100::/home/eve:/bin/sh";
        let groups = "root:x:0:\nusers:x:100:\nann:x:1000:\nbob:x:1001:ann\nteam:x:200:ann,bob
own:x:201:ann\nempty:x:202:";
        for (gid, user, expected) in [
            (1000, 1000, true),
            (201, 1000, true),
            (202, 1000, true),
            // bob's own group has another member.
            (1001, 1001, false),
            (200, 1000, false),
            // Nobody is listed, but it is eve's primary group.
            (100, 1000, false),
            (100, 1002, true),
            (1000, 1001, false),
            // Unknown groups and users can come from a directory service.
            (300, 1000, false),
            (1000, 5000, false),
        ] {
            let private = only_member(groups, users, gid, user);
            assert_eq!(private, expected, "gid={gid} uid={user}");
        }
        assert!(!only_member("", users, 1000, 1000));
        assert!(!only_member(groups, "", 1000, 1000));
    }
}
