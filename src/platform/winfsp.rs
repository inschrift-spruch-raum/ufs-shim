#[path = "winfsp/context.rs"]
mod context;
#[path = "winfsp/directory.rs"]
mod directory;
#[path = "winfsp/link.rs"]
mod link;
#[path = "winfsp/owner.rs"]
mod owner;
#[path = "winfsp/table.rs"]
mod table;

pub(crate) use owner::WinFsp;
