use std::{ffi::OsStr, num::NonZeroU64};

use super::error::{FsError, FsResult};
use super::metadata::Attributes;

pub(crate) const PORTABLE_NAME_MAX_BYTES: u16 = 255;

/// One portable filename component. Its original UTF-8 spelling is preserved.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Name(Box<str>);

impl Name {
    /// Validates a component against the common Windows and Linux name profile.
    ///
    /// # Errors
    /// Returns an error for overlong components, path syntax, or reserved names.
    pub fn parse(value: &str) -> FsResult<Self> {
        if value.len() > usize::from(PORTABLE_NAME_MAX_BYTES) {
            return Err(FsError::NameTooLong);
        }
        if value.is_empty()
            || value.ends_with(['.', ' '])
            || value.bytes().any(|b| b < 32 || b"<>:\"/\\|?*".contains(&b))
            || is_reserved_device(value)
        {
            return Err(FsError::InvalidName);
        }
        Ok(Self(value.into()))
    }

    #[cfg(all(target_os = "linux", feature = "platform-fuser"))]
    pub(crate) fn from_os_component(value: &OsStr, max_bytes: u16) -> FsResult<Self> {
        let value = value.to_str().ok_or(FsError::InvalidName)?;
        if value.len() > usize::from(max_bytes) {
            return Err(FsError::NameTooLong);
        }
        Self::parse(value)
    }

    /// The exact UTF-8 spelling, without folding or normalization.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The same component as an operating-system string.
    #[must_use]
    pub fn as_os_str(&self) -> &OsStr {
        OsStr::new(self.as_str())
    }
}

/// An object's stable, non-reused identity within this volume.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct NodeId(pub NonZeroU64);

/// Identity of a name binding; retained across rename, never reused on recreation.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct LinkId(pub NonZeroU64);

/// A named location, even when there is no object there yet.
#[derive(Clone, Copy, Debug)]
pub enum NameAt<'a, N> {
    Child {
        parent: &'a N,
        name: &'a Name,
    },
    /// Nonempty components from the volume root; use `NodeAddress::Root` for root.
    FromRoot(&'a [Name]),
}

#[derive(Clone, Copy, Debug)]
pub enum NodeAddress<'a, N> {
    Root,
    Named(NameAt<'a, N>),
    /// Use the retained object without looking up its previous name.
    Known(&'a N),
}

#[derive(Clone, Copy, Debug)]
pub enum Target<'a, N, H> {
    Node(NodeAddress<'a, N>),
    /// Use the open even when its name has been unlinked.
    Open(&'a H),
}

#[derive(Clone, Debug)]
pub struct Entry<N> {
    pub node: N,
    pub id: NodeId,
    pub link: Option<LinkId>,
    pub attrs: Attributes,
}

fn is_reserved_device(value: &str) -> bool {
    let stem = value.split_once('.').map_or(value, |(stem, _)| stem);
    let stem = stem.trim_end_matches(' ');
    ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device))
        || stem.split_at_checked(3).is_some_and(|(prefix, suffix)| {
            (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
                && (matches!(suffix.as_bytes(), [b'1'..=b'9']) || matches!(suffix, "¹" | "²" | "³"))
        })
}
