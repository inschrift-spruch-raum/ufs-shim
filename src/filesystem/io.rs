use super::metadata::Attributes;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WriteAt {
    Offset(u64),
    /// Resolve the current EOF at the same serialization point as the write.
    Append,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Growth {
    Allow,
    /// Write only the prefix inside the current EOF; never extend the file.
    KeepEof,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriteIntent {
    pub at: WriteAt,
    pub growth: Growth,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadOutcome {
    /// Length of the initialized prefix in the supplied buffer.
    pub count: usize,
    /// True if this observation reached EOF; zero-length requests are not EOF.
    pub at_eof: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriteOutcome {
    pub count: usize,
    /// Attributes from the same data commit.
    pub attrs: Attributes,
}

#[derive(Clone, Copy, Debug)]
pub enum SyncTarget<'a, H> {
    Open(&'a H),
    Volume,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncLevel {
    /// Only check already-known write errors; not a durability barrier.
    ReportWriteErrors,
    Data,
    DataAndMetadata,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncReceipt {
    ErrorsChecked,
    Volatile,
    Stable,
}
