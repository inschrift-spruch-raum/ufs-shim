use std::ffi::CString;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

static NEXT_SOURCE: AtomicU64 = AtomicU64::new(1);

/// Tracks the actual native mount separately from the event loop. An aborted
/// connection or a consumed fuser unmount token does not establish detachment.
pub(super) struct Binding {
    pub(super) target: PathBuf,
    pub(super) source: String,
    id: Option<u64>,
}

impl Binding {
    pub(super) fn prepare(target: &Path) -> io::Result<Self> {
        let target = target.canonicalize()?;
        if !fs::metadata(&target)?.is_dir() {
            return Err(io::Error::from_raw_os_error(libc::ENOTDIR));
        }
        let serial = NEXT_SOURCE
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| io::Error::other("FUSE mount source identifiers exhausted"))?;
        let time = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let source = format!("ufs-shim-{}-{time:x}-{serial:x}", std::process::id());
        for record in MountTable::read()?.records() {
            let record = record?;
            if record.target == target.as_os_str().as_bytes() {
                return Err(io::Error::from_raw_os_error(libc::EBUSY));
            }
            if record.source == source.as_bytes() {
                return Err(io::Error::other("FUSE mount source is already in use"));
            }
        }
        Ok(Self {
            target,
            source,
            id: None,
        })
    }

    pub(super) fn probe(&mut self) -> io::Result<Attachment> {
        let table = MountTable::read()?;
        let mut attached = None;
        let mut layers = 0;
        for record in table.records() {
            let record = record?;
            if record.target == self.target.as_os_str().as_bytes() {
                layers += 1;
            }
            if self.id.is_none_or(|id| id == record.id)
                && (record.fs_type == b"fuse" || record.fs_type.starts_with(b"fuse."))
                && record.source == self.source.as_bytes()
            {
                if attached.is_some() {
                    return Err(io::Error::other("FUSE mount identity is ambiguous"));
                }
                attached = Some((
                    record.id,
                    record.target == self.target.as_os_str().as_bytes(),
                ));
            }
        }
        match attached {
            Some((id, here)) => {
                self.id = Some(id);
                Ok(Attachment::Present {
                    id,
                    sole_at_target: here && layers == 1,
                })
            }
            None => Ok(Attachment::Gone),
        }
    }

    /// A retry after fuser consumes its unmount token must not unmount a new
    /// filesystem at the same path. Pin a Linux mount, check the mount ID on the
    /// descriptor, then ask the kernel to detach that exact mount.
    pub(super) fn detach_exact(&mut self, id: u64) -> io::Result<()> {
        let target = CString::new(self.target.as_os_str().as_bytes())?;
        // SAFETY: open_tree receives a valid NUL-terminated path; a successful
        // syscall yields a new fd, owned below. No clone/remount is requested.
        let raw = unsafe {
            libc::syscall(
                libc::SYS_open_tree,
                libc::AT_FDCWD,
                target.as_ptr(),
                libc::O_CLOEXEC | libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let raw = i32::try_from(raw).expect("Linux returned a file descriptor");
        // SAFETY: successful open_tree transferred ownership of this descriptor.
        let tree = unsafe { OwnedFd::from_raw_fd(raw) };
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", tree.as_raw_fd()))?;
        let found = info
            .lines()
            .find_map(|l| l.strip_prefix("mnt_id:")?.trim().parse::<u64>().ok());
        if found != Some(id) {
            return Err(io::Error::other("FUSE mount identity changed before retry"));
        }
        // The held descriptor prevents ID reuse while it is live. Recheck the
        // source after acquiring it in case the old ID was already recycled.
        match self.probe()? {
            Attachment::Gone => return Ok(()),
            Attachment::Present { id: current, .. } if current == id => {}
            Attachment::Present { .. } => {
                return Err(io::Error::other("FUSE mount identity changed before retry"));
            }
        }
        // procfs fd links resolve to the pinned path and vfsmount, not the current
        // pathname after a rename or overmount. Use a following VFS lookup.
        let fd_path =
            CString::new(format!("/proc/self/fd/{}", tree.as_raw_fd())).expect("numeric fd");
        // SAFETY: the NUL-terminated procfs path and descriptor remain live.
        if unsafe { libc::umount2(fd_path.as_ptr(), libc::MNT_DETACH) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Attachment {
    Gone,
    Present { id: u64, sole_at_target: bool },
}

struct MountTable(Vec<u8>);

impl MountTable {
    fn read() -> io::Result<Self> {
        fs::read("/proc/self/mountinfo").map(Self)
    }

    fn records(&self) -> impl Iterator<Item = io::Result<Record<'_>>> {
        self.0
            .split(|c| *c == b'\n')
            .filter(|line| !line.is_empty())
            .map(Record::parse)
    }
}

struct Record<'a> {
    id: u64,
    target: Vec<u8>,
    fs_type: &'a [u8],
    source: &'a [u8],
}

impl<'a> Record<'a> {
    fn parse(line: &'a [u8]) -> io::Result<Self> {
        let invalid =
            || io::Error::new(io::ErrorKind::InvalidData, "malformed /proc/self/mountinfo");
        let mut words = line.split(|b| *b == b' ');
        let id = words
            .next()
            .and_then(|w| std::str::from_utf8(w).ok()?.parse().ok())
            .ok_or_else(invalid)?;
        let target = words.nth(3).ok_or_else(invalid)?;
        // Consume the options and optional tags up to the fixed separator.
        words.find(|w| *w == b"-").ok_or_else(invalid)?;
        let fs_type = words.next().ok_or_else(invalid)?;
        let source = words.next().ok_or_else(invalid)?;
        let mut path = Vec::with_capacity(target.len());
        let mut rest = target;
        while let Some((&ch, tail)) = rest.split_first() {
            if ch == b'\\' {
                let (escaped, tail) = tail.split_at_checked(3).ok_or_else(invalid)?;
                let byte = match escaped {
                    b"040" => b' ',
                    b"011" => b'\t',
                    b"012" => b'\n',
                    b"134" => b'\\',
                    _ => return Err(invalid()),
                };
                path.push(byte);
                rest = tail;
            } else {
                path.push(ch);
                rest = tail;
            }
        }
        Ok(Self {
            id,
            target: path,
            fs_type,
            source,
        })
    }
}
