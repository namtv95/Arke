//! The background image under the paper (Settings > Appearance > Background image), read in the
//! background and scaled down once to what the screen showing it needs: a 7000 px photo kept
//! whole would take over 100 MB of memory and as much on the GPU, for pixels no screen shows.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use gpui::{App, AppContext as _, RenderImage};

/// The picture a state is for: its path, when it was last changed (a picture saved over), and
/// the screen (in its own pixels) it is kept big enough to cover.
#[derive(Clone, PartialEq, Eq)]
struct Key {
    path: PathBuf,
    modified: Option<SystemTime>,
    screen: (u32, u32),
}

enum State {
    Loading(Key),
    Ready(Key, Arc<RenderImage>),
    Failed(Key),
}

impl State {
    const fn key(&self) -> &Key {
        match self {
            Self::Loading(key) | Self::Ready(key, _) | Self::Failed(key) => key,
        }
    }
}

thread_local! {
    static PICTURE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// The picture at `path`, scaled down to cover a `screen` (in its own pixels; the whole paper is
/// never bigger), once it is read; starts reading it the first time it is asked for (windows are
/// redrawn when it is ready).
pub(crate) fn picture(path: &Path, screen: (u32, u32), cx: &mut App) -> Option<Arc<RenderImage>> {
    let key = Key {
        path: path.to_path_buf(),
        modified: std::fs::metadata(path).and_then(|m| m.modified()).ok(),
        screen,
    };
    let ready = PICTURE.with_borrow(|state| match state {
        Some(State::Ready(k, image)) if *k == key => Some(Some(Arc::clone(image))),
        Some(state) if *state.key() == key => Some(None),
        _ => None,
    });
    if let Some(ready) = ready {
        return ready;
    }
    // Held from now on: it can be given back once no window is left (`crate::droppable`).
    crate::droppable::register(cx, "background image", drop_picture);
    let old = PICTURE.with_borrow_mut(|state| state.replace(State::Loading(key.clone())));
    if let Some(State::Ready(_, old)) = old {
        cx.defer(move |cx| cx.drop_image(old, None));
    }
    let made = cx.background_spawn({
        let (path, screen) = (key.path.clone(), key.screen);
        async move { read(&path, screen) }
    });
    cx.spawn(async move |cx| {
        let made = made.await;
        cx.update(|cx| {
            // Only if another picture wasn't chosen meanwhile.
            let wanted =
                PICTURE.with_borrow(|state| matches!(state, Some(State::Loading(k)) if *k == key));
            if !wanted {
                return;
            }
            let next = if let Some(image) = made {
                State::Ready(key, Arc::new(image))
            } else {
                log::warn!("background image could not be read");
                State::Failed(key)
            };
            PICTURE.with_borrow_mut(|state| *state = Some(next));
            cx.refresh_windows();
        });
    })
    .detach();
    None
}

/// The picture at `path`, scaled down to [`fitted`] for `screen`, as GPUI's BGRA image.
fn read(path: &Path, screen: (u32, u32)) -> Option<RenderImage> {
    let picture = image::open(path).ok()?;
    let (w, h) = fitted(picture.width(), picture.height(), screen);
    let picture = if (w, h) == (picture.width(), picture.height()) {
        picture
    } else {
        picture.thumbnail_exact(w, h)
    };
    let mut buffer = picture.into_rgba8();
    for pixel in buffer.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(RenderImage::new(vec![image::Frame::new(buffer)]))
}

/// The size a `w` x `h` picture is kept at: the smallest that still covers `screen` at its own
/// shape, never bigger than it is.
fn fitted(w: u32, h: u32, screen: (u32, u32)) -> (u32, u32) {
    if w == 0 || h == 0 || screen.0 == 0 || screen.1 == 0 {
        return (w, h);
    }
    let scale = (f64::from(screen.0) / f64::from(w)).max(f64::from(screen.1) / f64::from(h));
    if scale >= 1. {
        return (w, h);
    }
    let size = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
    (size(w), size(h))
}

/// Gives back the picture's pixels and its copies in the windows' GPU memory, once no window is
/// left to draw it (`crate::droppable`). Open windows keep it: dropping it under them would show an
/// empty paper until it was read again, and a minimized one is restored to it. The next window
/// reads it again.
fn drop_picture(cx: &mut App, _reason: crate::droppable::Reason) {
    if !cx.windows().is_empty() {
        return;
    }
    if let Some(State::Ready(_, image)) = PICTURE.with_borrow_mut(Option::take) {
        crate::media::drop_image_later(image, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::fitted;

    const QHD: (u32, u32) = (2560, 1440);

    #[test]
    fn a_big_picture_is_kept_just_big_enough_to_cover_the_screen() {
        // Wider than the screen's shape: the height decides.
        assert_eq!(fitted(7000, 3900, QHD), (2585, 1440));
        // Taller: the width does.
        assert_eq!(fitted(4000, 6000, QHD), (2560, 3840));
    }

    #[test]
    fn a_small_picture_is_kept_as_it_is() {
        assert_eq!(fitted(933, 1400, QHD), (933, 1400));
        assert_eq!(fitted(2560, 1440, QHD), (2560, 1440));
    }
}
