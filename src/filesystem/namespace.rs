use super::address::{Entry, LinkId, NameAt};
use super::metadata::{CreateAttrs, NodeKind};

/// Name edits commit atomically with their binding preconditions.
#[derive(Clone, Copy, Debug)]
pub enum NamespaceEdit<'a, N> {
    Create {
        at: NameAt<'a, N>,
        attrs: CreateAttrs,
    },
    /// Immediately drop the matching name, not the object held by opens.
    Remove {
        at: NameAt<'a, N>,
        expected_kind: NodeKind,
    },
    Rename {
        from: NameAt<'a, N>,
        expected_source: Option<LinkId>,
        to: NameAt<'a, N>,
        replace: ReplacePolicy,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplacePolicy {
    Replace,
    NoReplace,
}

#[derive(Clone, Debug)]
pub enum NamespaceResult<N> {
    Entry(Entry<N>),
    Removed,
}
