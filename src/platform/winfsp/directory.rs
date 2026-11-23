use std::num::NonZeroUsize;

use winfsp::filesystem::{DirInfo, DirMarker, WideNameInfo};

use crate::platform::windows::wire;
use crate::session::{Request, Reservation};
use crate::{
    DirCursor, DirItem, Entry, Filesystem, FsError, FsResult, NodeKind, ScanBudget, StartedScan,
};

use super::context::Context;
use super::table::Open;

pub(super) struct View<F: Filesystem> {
    scan: StartedScan<F::Node, F::DirScan>,
    _view: Reservation,
}

impl<F: Filesystem> View<F> {
    pub(super) fn begin(
        context: &Context<F>, request: &Request<'_, F>, open: &Open<F>,
    ) -> FsResult<Self> {
        let limits = context.session.config().limits;
        let budget = ScanBudget {
            max_items: NonZeroUsize::new(limits.view_items.get().div_ceil(8)).unwrap(),
            max_bytes: NonZeroUsize::new(limits.view_bytes.get().div_ceil(8)).unwrap(),
        };
        let allowance = context.session.reserve_view(budget)?;
        let scan = request.call(false, |fs, cx| fs.begin_scan(cx, &open.handle, budget))?;
        if scan.directory.id != open.entry.id
            || scan.directory.attrs.kind != NodeKind::Directory
            || scan.parent.attrs.kind != NodeKind::Directory
        {
            return Err(FsError::Io);
        }
        Ok(Self {
            scan,
            _view: allowance,
        })
    }

    pub(super) fn render(
        &self, context: &Context<F>, request: &Request<'_, F>, marker: &DirMarker<'_>,
        buffer: &mut [u8],
    ) -> FsResult<u32> {
        let limits = context.session.config().limits;
        let limit = context.geometry().max_name_bytes.get();
        let marker = match marker.inner() {
            None => Marker::Start,
            Some([46]) => Marker::Dot,
            Some([46, 46]) => Marker::DotDot,
            Some(units) => {
                Marker::Name(wire::name(units, limit).map_err(|_| FsError::InvalidCursor)?)
            }
        };
        let dots = self.scan.directory.id != self.scan.parent.id;
        if !dots && matches!(marker, Marker::Dot | Marker::DotDot) {
            return Err(FsError::InvalidCursor);
        }
        // The caller-owned reply buffer consumes bytes, not a projected entry.
        let _reply = context.session.reserve_native_scan(0, buffer.len())?;
        let mut written = 0;
        if dots
            && matches!(marker, Marker::Start)
            && !push(context, &[46], &self.scan.directory, buffer, &mut written)?
        {
            return Err(FsError::ResourceLimit);
        }
        if dots
            && matches!(marker, Marker::Start | Marker::Dot)
            && !push(context, &[46, 46], &self.scan.parent, buffer, &mut written)?
        {
            return Ok(written);
        }
        let item_bytes = size_of::<DirItem<F::Node>>() + 3 * usize::from(limit);
        let mut left = limits.native_scan_items.get();
        let page_limit = limits.native_scan_bytes.get().saturating_sub(buffer.len()) / item_bytes;
        let mut cursor: Option<DirCursor> = None;
        let mut last = None;
        loop {
            let count =
                NonZeroUsize::new(left.min(page_limit).min(128)).ok_or(FsError::ResourceLimit)?;
            let _page = context
                .session
                .reserve_native_scan(count.get(), item_bytes * count.get())?;
            let page = request.call(false, |fs, cx| {
                fs.read_dir(cx, &self.scan.scan, cursor, count)
            })?;
            if page.items.len() > count.get() || (page.items.is_empty() && !page.eof) {
                return Err(FsError::Io);
            }
            left -= page.items.len();
            for item in page.items {
                if item.name.as_str().len() > usize::from(limit)
                    || last.as_ref().is_some_and(|previous| *previous >= item.name)
                    || cursor.is_some_and(|prev| {
                        item.after.scan != prev.scan || item.after.position <= prev.position
                    })
                {
                    return Err(FsError::Io);
                }
                let beyond_marker = match &marker {
                    Marker::Name(after) => item.name > *after,
                    _ => true,
                };
                if beyond_marker {
                    let mut utf16 = [0_u16; 255];
                    let mut len = 0;
                    for c in item.name.as_str().encode_utf16() {
                        utf16[len] = c;
                        len += 1;
                    }
                    if !push(context, &utf16[..len], &item.entry, buffer, &mut written)? {
                        return if written == 0 {
                            Err(FsError::ResourceLimit)
                        } else {
                            Ok(written)
                        };
                    }
                }
                cursor = Some(item.after);
                last = Some(item.name);
            }
            if page.eof {
                if !DirInfo::<255>::finalize_buffer(buffer, &mut written) && written == 0 {
                    return Err(FsError::ResourceLimit);
                }
                return Ok(written);
            }
        }
    }
}

fn push<F: Filesystem>(
    context: &Context<F>, name: &[u16], entry: &Entry<F::Node>, buffer: &mut [u8],
    written: &mut u32,
) -> FsResult<bool> {
    let mut info = DirInfo::<255>::new();
    *info.file_info_mut() = context.info(entry.id, entry.attrs)?;
    info.set_name_raw(name).map_err(|_| FsError::Io)?;
    Ok(info.append_to_buffer(buffer, written))
}

enum Marker {
    Start,
    Dot,
    DotDot,
    Name(crate::Name),
}
