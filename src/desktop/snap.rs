//! Only X11 exposes a stacking order to us. Other platforms use their picker.
use super::Rect;
#[derive(Default)]
pub struct Windows {
    pub pointer: Option<(i32, i32)>,
    frames: Vec<(Rect, Option<Rect>)>,
}
#[allow(dead_code)]
pub enum Target {
    Window,
    Content,
    Control,
}
fn inside(r: Rect, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

impl Windows {
    pub fn snapshot() -> Self {
        #[cfg(target_os = "linux")]
        {
            if cfg!(test) {
                return Self::default();
            }
            let (pointer, frames) = super::host::window_frames();
            Self { pointer, frames }
        }
        #[cfg(target_os = "macos")]
        Self::default()
    }
    pub fn candidates(&self, x: i32, y: i32) -> Vec<Rect> {
        let Some(&(frame, client)) = self.frames.iter().find(|(r, _)| inside(*r, x, y)) else {
            return Vec::new();
        };
        let mut options = Vec::with_capacity(2);
        if let Some(client) = client.filter(|r| *r != frame && inside(*r, x, y)) {
            options.push(client);
        }
        options.push(frame);
        options
    }
    pub fn target(&self, frame: Rect, selected: Rect) -> Target {
        if frame == selected {
            Target::Window
        } else {
            Target::Content
        }
    }
    pub fn monitor_at(&self, _x: i32, _y: i32) -> Option<Rect> {
        // Selection is fitted to the screen presenting the frozen image.
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn top_window_owns_the_pointer_and_clicks_on_the_border_select_its_frame() {
        let frame = Rect {
            left: 5,
            top: 4,
            right: 100,
            bottom: 70,
        };
        let content = Rect {
            left: 8,
            top: 25,
            right: 96,
            bottom: 66,
        };
        let behind = Rect {
            left: 0,
            top: 0,
            right: 200,
            bottom: 130,
        };
        let list = Windows {
            pointer: None,
            frames: vec![(frame, Some(content)), (behind, None)],
        };
        assert_eq!(list.candidates(5, 5), [frame]);
        assert_eq!(list.candidates(18, 25), [content, frame]);
        assert_eq!(list.candidates(100, 50), [behind]);
    }
}
