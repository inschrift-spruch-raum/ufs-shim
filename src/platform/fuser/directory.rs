use std::collections::HashMap;
use std::ffi::OsStr;
use std::num::NonZeroUsize;
use std::sync::Mutex;

use fuser::ReplyDirectory;

use crate::session::{Request, Reservation, Session};
use crate::{
    DirCursor, DirItem, Filesystem, FsError, FsResult, NodeId, NodeKind, ScanBudget, StartedScan,
};

use super::table::{Tables, lock};
use super::wire;

pub(super) struct View<F: Filesystem> {
    scan: StartedScan<F::Node, F::DirScan>,
    _allowance: Reservation,
    cookies: Mutex<Cookies>,
}

#[derive(Default)]
struct Cookies {
    by_id: HashMap<u64, (Position, Reservation)>,
    by_position: HashMap<Position, u64>,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Position {
    Start,
    AfterDot,
    AfterDotDot,
    After(DirCursor),
}

impl<F: Filesystem> View<F> {
    pub(super) fn begin(
        session: &Session<F>, request: &Request<'_, F>, handle: &F::Handle, id: NodeId,
    ) -> FsResult<Self> {
        let limits = session.config().limits;
        // Divide the shared caps into view envelopes; one open must not reserve
        // the entire ledger. With small user caps both dimensions stay nonzero.
        let budget = ScanBudget {
            max_items: NonZeroUsize::new(limits.view_items.get().div_ceil(8)).unwrap(),
            max_bytes: NonZeroUsize::new(limits.view_bytes.get().div_ceil(8)).unwrap(),
        };
        let allowance = session.reserve_view(budget)?;
        let scan = request.call(false, |fs, context| fs.begin_scan(context, handle, budget))?;
        if scan.directory.id != id
            || scan.directory.attrs.kind != NodeKind::Directory
            || scan.parent.attrs.kind != NodeKind::Directory
        {
            return Err(FsError::Io);
        }
        Ok(Self {
            scan,
            _allowance: allowance,
            cookies: Mutex::new(Cookies::default()),
        })
    }

    pub(super) fn render(
        &self, session: &Session<F>, tables: &Tables<F>, request: &Request<'_, F>, offset: u64,
        reply: &mut ReplyDirectory,
    ) -> FsResult<()> {
        // The caller holds the native buffer charge through reply consumption.
        let position = if offset == 0 {
            Position::Start
        } else {
            lock(&self.cookies)
                .by_id
                .get(&offset)
                .ok_or(FsError::InvalidCursor)?
                .0
        };
        let mut encoder = Encoder {
            reply,
            session,
            tables,
            view: self,
            emitted: false,
        };
        if position == Position::Start
            && !encoder.push(
                self.scan.directory.id,
                NodeKind::Directory,
                OsStr::new("."),
                Position::AfterDot,
            )?
        {
            return Ok(());
        }
        if matches!(position, Position::Start | Position::AfterDot)
            && !encoder.push(
                self.scan.parent.id,
                NodeKind::Directory,
                OsStr::new(".."),
                Position::AfterDotDot,
            )?
        {
            return Ok(());
        }
        let mut cursor = match position {
            Position::After(after) => Some(after),
            _ => None,
        };
        let config = session.config();
        let max_name = usize::from(
            config
                .geometry
                .as_ref()
                .expect("validated geometry")
                .max_name_bytes
                .get(),
        );
        let slot_bytes = size_of::<DirItem<F::Node>>() + max_name;
        let mut previous_name = [0; 255];
        let mut previous_len = 0;
        loop {
            // FUSE rounds each 24-byte header plus name up to 8 bytes. Once a
            // prefix exists, a too-small suffix is a successful continuation.
            let remaining = encoder.reply.remaining_capacity();
            if encoder.emitted && remaining < 32 {
                return Ok(());
            }
            let page_len = (remaining / 32)
                .clamp(1, 32)
                .min(config.limits.native_scan_items.get())
                .min((config.limits.native_scan_bytes.get() / slot_bytes).max(1));
            let limit = NonZeroUsize::new(page_len).unwrap();
            let _page_charge = session.reserve_native_scan(page_len, slot_bytes * page_len)?;
            let page = request.call(false, |fs, context| {
                fs.read_dir(context, &self.scan.scan, cursor, limit)
            })?;
            if page.items.len() > page_len || (page.items.is_empty() && !page.eof) {
                return Err(FsError::Io);
            }
            for item in page.items {
                let name = item.name.as_str().as_bytes();
                if name.len() > max_name
                    || name <= &previous_name[..previous_len]
                    || cursor.is_some_and(|prev| {
                        item.after.scan != prev.scan || item.after.position <= prev.position
                    })
                {
                    return Err(FsError::Io);
                }
                if !encoder.push(
                    item.entry.id,
                    item.entry.attrs.kind,
                    item.name.as_os_str(),
                    Position::After(item.after),
                )? {
                    return Ok(());
                }
                previous_name[..name.len()].copy_from_slice(name);
                previous_len = name.len();
                cursor = Some(item.after);
            }
            if page.eof {
                return Ok(());
            }
        }
    }
}

struct Encoder<'a, F: Filesystem> {
    reply: &'a mut ReplyDirectory,
    session: &'a Session<F>,
    tables: &'a Tables<F>,
    view: &'a View<F>,
    emitted: bool,
}

impl<F: Filesystem> Encoder<'_, F> {
    fn push(
        &mut self, id: NodeId, kind: NodeKind, name: &OsStr, position: Position,
    ) -> FsResult<bool> {
        let record_bytes = (24 + name.as_encoded_bytes().len()).next_multiple_of(8);
        if record_bytes > self.reply.remaining_capacity() {
            return self.full();
        }
        // Serialize cookie publication only. This lock never spans downstream
        // calls and a failed add never registers a position.
        let mut cookies = lock(&self.view.cookies);
        let ino = self.tables.inode(id);
        if let Some(&cookie) = cookies.by_position.get(&position) {
            if self.reply.add(ino, cookie, wire::kind(kind), name) {
                return self.full();
            }
        } else {
            const COOKIE_BYTES: usize =
                2 * (size_of::<(u64, Position, Reservation)>() + size_of::<(Position, u64)>());
            let charge = self.session.reserve_native_scan(1, COOKIE_BYTES)?;
            cookies
                .by_id
                .try_reserve(1)
                .map_err(|_| FsError::ResourceLimit)?;
            cookies
                .by_position
                .try_reserve(1)
                .map_err(|_| FsError::ResourceLimit)?;
            let cookie = self.tables.next_cookie()?;
            if self.reply.add(ino, cookie, wire::kind(kind), name) {
                return self.full();
            }
            cookies.by_id.insert(cookie, (position, charge));
            cookies.by_position.insert(position, cookie);
        }
        self.emitted = true;
        Ok(true)
    }

    fn full(&self) -> FsResult<bool> {
        if self.emitted {
            Ok(false)
        } else {
            Err(FsError::InvalidArgument)
        }
    }
}
