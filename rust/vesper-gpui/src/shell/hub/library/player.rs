//! AVKit owns the transport controls. Only a private local file ever reaches AVPlayer.
use super::*;
use objc2::{MainThreadMarker, class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::NSView;
use objc2_foundation::NSURL;
use std::{io::Write, ptr::NonNull};
use tempfile::NamedTempFile;

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}
#[link(name = "AVKit", kind = "framework")]
unsafe extern "C" {}

pub(super) struct Player {
    pub view: NativeView,
    player: Retained<AnyObject>,
    _file: NamedTempFile,
}

pub(super) fn prepare(bytes: &[u8], mime: &str) -> Result<NamedTempFile, &'static str> {
    let suffix = match mime.split(';').next().unwrap_or_default() {
        "video/quicktime" => ".mov",
        "video/webm" => ".webm",
        "audio/mp4" | "audio/x-m4a" => ".m4a",
        "audio/wav" | "audio/x-wav" => ".wav",
        "audio/mpeg" => ".mp3",
        "audio/ogg" => ".ogg",
        _ => ".mp4",
    };
    if bytes.is_empty() || bytes.starts_with(b"#EXTM3U") {
        return Err("Expected a local media file");
    }
    let mut file = tempfile::Builder::new()
        .suffix(suffix)
        .tempfile()
        .map_err(|_| "Cannot create media file")?;
    file.write_all(bytes)
        .map_err(|_| "Cannot store media file")?;
    Ok(file)
}

impl Player {
    pub fn new(file: NamedTempFile, w: &mut Window, cx: &mut App) -> Option<Self> {
        let _main = MainThreadMarker::new()?;
        let url = NSURL::from_file_path(file.path())?;
        // SAFETY: AVPlayerView is an NSView. All selectors here and below are
        // AVKit/AVFoundation methods called on the main thread. GPUI retains
        // the new view and the file lives until playback has been stopped.
        unsafe {
            let player: Option<Retained<AnyObject>> =
                msg_send![class!(AVPlayer), playerWithURL: &*url];
            let player = player?;
            let host: Retained<NSView> = msg_send![class!(AVPlayerView), new];
            let _: () = msg_send![&*host, setPlayer: &*player];
            let _: () = msg_send![&*host, setShowsFullScreenToggleButton: true];
            let view = NativeView::new(NonNull::from(&*host).cast(), w, cx).ok()?;
            Some(Self {
                view,
                player,
                _file: file,
            })
        }
    }

    pub fn status(&self) -> isize {
        // SAFETY: AVPlayerItemStatus has NSInteger representation.
        unsafe {
            let item: Option<Retained<AnyObject>> = msg_send![&*self.player, currentItem];
            item.map_or(2, |item| msg_send![&*item, status])
        }
    }

    pub fn play(&self) {
        // SAFETY: The retained receiver is the AVPlayer constructed above.
        unsafe {
            let _: () = msg_send![&*self.player, play];
        }
    }
    pub fn pause(&self) {
        // SAFETY: The retained receiver is the AVPlayer constructed above.
        unsafe {
            let _: () = msg_send![&*self.player, pause];
        }
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        self.pause();
    }
}
