//! EWMH window geometry on a short-lived XCB connection. A window may
//! disappear during the snapshot, so use checked requests whose errors stay
//! local to this connection. Never grab the server or read window titles.
use super::{Raw, Rect, WindowFrames};
use std::{
    ffi::{c_char, c_int, CStr},
    marker::PhantomData,
    ops::Deref,
    ptr::{null, null_mut, NonNull},
};

const ATOM: u32 = 4;
const CARDINAL: u32 = 6;
const WINDOW: u32 = 33;
const MAX_WINDOWS: usize = 1024;
const MAX_ITEMS: u32 = 65535;

// XCB request cookies are a single unsigned sequence number. The marker
// keeps its corresponding reply type attached until xcb_wait_for_reply.
#[repr(C)]
struct Cookie<T> {
    sequence: u32,
    reply: PhantomData<T>,
}

#[repr(C)]
struct Screens {
    data: *const Screen,
    remaining: c_int,
    index: c_int,
}

// Only the prefixes of fixed-size replies and setup records are read.
#[repr(C)]
struct Screen {
    root: u32,
    fields: [u32; 4],
    width: u16,
    height: u16,
}

#[repr(C)]
struct Header {
    response: u8,
    detail: u8,
    sequence: u16,
    words: u32,
}

#[repr(C)]
struct Atom {
    header: Header,
    id: u32,
}

#[repr(C)]
struct Pointer {
    header: Header,
    root: u32,
    child: u32,
    x: i16,
    y: i16,
}

#[repr(C)]
struct Property {
    header: Header,
    kind: u32,
    remaining: u32,
    count: u32,
    padding: [u8; 12],
}

#[repr(C)]
struct Tree {
    header: Header,
    root: u32,
    parent: u32,
    children: u16,
    padding: [u8; 14],
}

#[repr(C)]
struct Attributes {
    header: Header,
    visual: u32,
    class: u16,
    gravity: [u8; 2],
    backing: [u32; 2],
    save_under: u8,
    map_installed: u8,
    map_state: u8,
    override_redirect: u8,
}

#[repr(C)]
struct Geometry {
    header: Header,
    root: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    border: u16,
}

#[repr(C)]
struct Origin {
    header: Header,
    child: u32,
    x: i16,
    y: i16,
}

const _: [(); 32] = [(); size_of::<Property>()];
const _: [(); 32] = [(); size_of::<Tree>()];
const _: [(); 4] = [(); size_of::<Cookie<Property>>()];

#[link(name = "xcb")]
unsafe extern "C" {
    fn xcb_connect(name: *const c_char, screen: *mut c_int) -> Raw;
    fn xcb_connection_has_error(connection: Raw) -> c_int;
    fn xcb_disconnect(connection: Raw);
    fn xcb_get_setup(connection: Raw) -> Raw;
    fn xcb_setup_roots_iterator(setup: Raw) -> Screens;
    fn xcb_screen_next(screens: *mut Screens);
    fn xcb_intern_atom(
        connection: Raw,
        only_existing: u8,
        len: u16,
        name: *const c_char,
    ) -> Cookie<Atom>;
    fn xcb_query_pointer(connection: Raw, window: u32) -> Cookie<Pointer>;
    fn xcb_query_tree(connection: Raw, window: u32) -> Cookie<Tree>;
    fn xcb_get_property(
        connection: Raw,
        delete: u8,
        window: u32,
        property: u32,
        kind: u32,
        offset: u32,
        length: u32,
    ) -> Cookie<Property>;
    fn xcb_get_window_attributes(connection: Raw, window: u32) -> Cookie<Attributes>;
    fn xcb_get_geometry(connection: Raw, drawable: u32) -> Cookie<Geometry>;
    fn xcb_translate_coordinates(
        connection: Raw,
        source: u32,
        target: u32,
        x: i16,
        y: i16,
    ) -> Cookie<Origin>;
    fn xcb_wait_for_reply(connection: Raw, sequence: u32, error: *mut Raw) -> Raw;
}

unsafe extern "C" {
    fn free(memory: Raw);
}

struct Reply<T>(NonNull<T>);
impl<T> Deref for Reply<T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { self.0.as_ref() }
    }
}

impl<T> Drop for Reply<T> {
    fn drop(&mut self) {
        unsafe { free(self.0.as_ptr().cast()) }
    }
}

struct Connection(Raw);
impl Drop for Connection {
    fn drop(&mut self) {
        unsafe { xcb_disconnect(self.0) }
    }
}

type PropertyQuery = Option<Cookie<Property>>;

impl Connection {
    fn open() -> Option<(Self, i32)> {
        let mut screen = 0;
        let raw = unsafe { xcb_connect(null(), &mut screen) };
        if raw.is_null() {
            return None;
        }
        let connection = Self(raw);
        (unsafe { xcb_connection_has_error(raw) } == 0).then_some((connection, screen))
    }

    fn screen(&self, number: i32) -> Option<&Screen> {
        unsafe {
            let setup = xcb_get_setup(self.0);
            if setup.is_null() {
                return None;
            }
            let mut screens = xcb_setup_roots_iterator(setup);
            if !(0..screens.remaining).contains(&number) {
                return None;
            }
            for _ in 0..number {
                xcb_screen_next(&mut screens);
            }
            screens.data.as_ref()
        }
    }

    fn receive<T>(&self, cookie: Cookie<T>) -> Option<Reply<T>> {
        let reply = unsafe { xcb_wait_for_reply(self.0, cookie.sequence, null_mut()) };
        NonNull::new(reply.cast::<T>()).map(Reply)
    }

    fn atoms<const N: usize>(&self, names: [&CStr; N]) -> [u32; N] {
        names
            .map(|key| unsafe {
                xcb_intern_atom(self.0, 1, key.to_bytes().len() as u16, key.as_ptr())
            })
            .map(|cookie| self.receive(cookie).map_or(0, |reply| reply.id))
    }

    fn query(&self, window: u32, key: u32, kind: u32, max: u32) -> PropertyQuery {
        (key != 0).then(|| unsafe { xcb_get_property(self.0, 0, window, key, kind, 0, max) })
    }

    fn values(&self, cookie: PropertyQuery) -> Option<Vec<u32>> {
        let reply = self.receive(cookie?)?;
        if reply.header.detail != 32
            || reply.count > MAX_ITEMS
            || reply.remaining != 0
            || reply.count != reply.header.words
            || reply.kind == 0
        {
            return None;
        }
        // A 32-bit property is an array of native-endian words immediately
        // after the 32-byte reply, even for an LP64 client.
        let words = unsafe {
            std::slice::from_raw_parts(reply.0.as_ptr().add(1).cast::<u32>(), reply.count as usize)
        };
        Some(words.to_vec())
    }

    fn children(&self, root: u32) -> Option<Vec<u32>> {
        let reply = self.receive(unsafe { xcb_query_tree(self.0, root) })?;
        if u32::from(reply.children) != reply.header.words {
            return None;
        }
        Some(
            unsafe {
                std::slice::from_raw_parts(
                    reply.0.as_ptr().add(1).cast::<u32>(),
                    reply.children as usize,
                )
            }
            .to_vec(),
        )
    }
}

struct Queries {
    attributes: Cookie<Attributes>,
    geometry: Cookie<Geometry>,
    origin: Cookie<Origin>,
    hints: [PropertyQuery; 7],
}

pub(super) fn snapshot() -> Option<WindowFrames> {
    let (xcb, number) = Connection::open()?;
    let screen = xcb.screen(number)?;
    let root = screen.root;
    let pointer = unsafe { xcb_query_pointer(xcb.0, root) };
    let [stacking, current, pid, state, hidden, frame, shadow, kind, desktop, dock, workspace, opacity] =
        xcb.atoms([
            c"_NET_CLIENT_LIST_STACKING",
            c"_NET_CURRENT_DESKTOP",
            c"_NET_WM_PID",
            c"_NET_WM_STATE",
            c"_NET_WM_STATE_HIDDEN",
            c"_NET_FRAME_EXTENTS",
            c"_GTK_FRAME_EXTENTS",
            c"_NET_WM_WINDOW_TYPE",
            c"_NET_WM_WINDOW_TYPE_DESKTOP",
            c"_NET_WM_WINDOW_TYPE_DOCK",
            c"_NET_WM_DESKTOP",
            c"_NET_WM_WINDOW_OPACITY",
        ]);
    let clients = xcb.query(root, stacking, WINDOW, MAX_ITEMS);
    let active = xcb.query(root, current, CARDINAL, 1);
    let pointer = xcb
        .receive(pointer)
        .filter(|p| p.header.detail != 0 && p.root == root)
        .map(|p| (i32::from(p.x), i32::from(p.y)));
    let current = xcb.values(active).and_then(|v| v.first().copied());
    let clients = xcb.values(clients);
    let fallback = clients.is_none();
    let clients = clients.or_else(|| xcb.children(root)).unwrap_or_default();
    // Both EWMH and QueryTree return bottom-first stacking order. Submit
    // requests in batches before waiting, rather than one round trip per hint.
    let jobs: Vec<_> = clients
        .into_iter()
        .rev()
        .filter(|&id| id != 0 && id != root)
        .take(MAX_WINDOWS)
        .map(|id| Queries {
            attributes: unsafe { xcb_get_window_attributes(xcb.0, id) },
            geometry: unsafe { xcb_get_geometry(xcb.0, id) },
            origin: unsafe { xcb_translate_coordinates(xcb.0, id, root, 0, 0) },
            hints: [
                xcb.query(id, pid, CARDINAL, 1),
                xcb.query(id, state, ATOM, 64),
                xcb.query(id, frame, CARDINAL, 4),
                xcb.query(id, shadow, CARDINAL, 4),
                xcb.query(id, kind, ATOM, 16),
                xcb.query(id, workspace, CARDINAL, 1),
                xcb.query(id, opacity, CARDINAL, 1),
            ],
        })
        .collect();
    let mut frames = Vec::new();
    for job in jobs {
        let attrs = xcb.receive(job.attributes);
        let geometry = xcb.receive(job.geometry);
        let origin = xcb.receive(job.origin);
        let [pid, states, extents, shadows, types, workspace, opacity] =
            job.hints.map(|q| xcb.values(q).unwrap_or_default());
        let (Some(attrs), Some(geometry), Some(origin)) = (attrs, geometry, origin) else {
            continue;
        };
        if attrs.class != 1
            || attrs.map_state != 2
            || attrs.override_redirect != 0
            || origin.header.detail == 0
            || geometry.root != root
            || pid.first() == Some(&std::process::id())
            || (fallback && pid.is_empty())
            || (hidden != 0 && states.contains(&hidden))
            || opacity.first() == Some(&0)
            || types
                .iter()
                .any(|&ty| ty != 0 && (ty == desktop || ty == dock))
            || current
                .zip(workspace.first())
                .is_some_and(|(active, &ws)| ws != u32::MAX && ws != active)
        {
            continue;
        }
        if let Some(window) = rectangles(screen, &origin, &geometry, &extents, &shadows) {
            frames.push(window);
        }
    }
    Some((pointer, frames))
}

fn margins(values: &[u32]) -> Option<[i32; 4]> {
    let values: [u32; 4] = values.try_into().ok()?;
    values
        .iter()
        .all(|&n| n <= 2048)
        .then(|| values.map(|n| n as i32))
}

fn rectangles(
    screen: &Screen,
    origin: &Origin,
    geometry: &Geometry,
    extents: &[u32],
    shadows: &[u32],
) -> Option<(Rect, Option<Rect>)> {
    let x = i32::from(origin.x);
    let y = i32::from(origin.y);
    let right = x + i32::from(geometry.width);
    let bottom = y + i32::from(geometry.height);
    let clip = |l: i32, t: i32, r: i32, b: i32| {
        let rect = Rect {
            left: l.max(0),
            top: t.max(0),
            right: r.min(i32::from(screen.width)),
            bottom: b.min(i32::from(screen.height)),
        };
        (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
    };
    let [l, r, t, b] = margins(extents).unwrap_or([i32::from(geometry.border); 4]);
    if l | r | t | b == 0 {
        // Client-side decorations belong to the client. A GTK shadow is
        // transparent padding, not a second title bar or a usable inner area.
        let [l, r, t, b] = margins(shadows).unwrap_or_default();
        return Some((clip(x + l, y + t, right - r, bottom - b)?, None));
    }
    let outer = clip(x - l, y - t, right + r, bottom + b)?;
    let inner = clip(x, y, right, bottom).filter(|rect| {
        rect.left != outer.left
            || rect.top != outer.top
            || rect.right != outer.right
            || rect.bottom != outer.bottom
    });
    Some((outer, inner))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coords(r: Rect) -> [i32; 4] {
        [r.left, r.top, r.right, r.bottom]
    }

    #[test]
    fn server_frame_and_client_are_distinct_but_clipped_to_the_desktop() {
        let header = || Header {
            response: 1,
            detail: 1,
            sequence: 0,
            words: 0,
        };
        let screen = Screen {
            root: 1,
            fields: [0; 4],
            width: 1200,
            height: 900,
        };
        let origin = Origin {
            header: header(),
            child: 0,
            x: -40,
            y: 30,
        };
        let geometry = Geometry {
            header: header(),
            root: 1,
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            border: 0,
        };
        let (outer, inner) = rectangles(&screen, &origin, &geometry, &[4, 5, 28, 8], &[]).unwrap();
        assert_eq!(coords(outer), [0, 2, 605, 518]);
        assert_eq!(coords(inner.unwrap()), [0, 30, 600, 510]);
        let (outer, inner) = rectangles(&screen, &origin, &geometry, &[], &[12; 4]).unwrap();
        assert_eq!(coords(outer), [0, 42, 588, 498]);
        assert!(inner.is_none());
        assert!(margins(&[u32::MAX; 4]).is_none());
        let hidden = Origin { x: 1300, ..origin };
        assert!(rectangles(&screen, &hidden, &geometry, &[], &[]).is_none());
    }
}
