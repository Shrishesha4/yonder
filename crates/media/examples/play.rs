//! Plays a film without sound on this Mac and saves one of its pictures, to see that the player and its colours are
//! right: `cargo run -p yonder-media --example play -- film.mp4 out.png`

#[cfg(target_os = "macos")]
fn main() {
    use objc2_core_video::*;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use yonder_media::player::{Frame, Player, open};

    let mut args = std::env::args_os().skip(1);
    let (film, out) = (args.next().expect("a film"), args.next().expect("a picture to write"));
    let film = open(film.as_ref()).expect("a film that opens");
    println!("{:?}", film.info);
    let mut player = Player::new(film, Arc::new(|| {})).expect("a player");
    player.set_volume(0.);
    player.play();
    let (start, mut count, mut last) = (Instant::now(), 0, None);
    while start.elapsed() < Duration::from_secs(2) {
        // SAFETY: lets the system do its own work on this thread for a moment.
        unsafe {
            objc2_core_foundation::CFRunLoop::run_in_mode(objc2_core_foundation::kCFRunLoopDefaultMode, 0.008, true);
        }
        if let Some(frame) = player.frame() {
            (count, last) = (count + 1, Some(frame));
        }
    }
    println!("{count} pictures until {:.2} s, failed: {}", player.time(), player.has_failed());
    let picture = match last.expect("a picture") {
        Frame::Pixels(mut p) => {
            p.pixels_mut().for_each(|p| p.0.swap(0, 2));
            p
        }
        // SAFETY: only read while it is locked, and only within its rows.
        Frame::Shared(b) => unsafe {
            CVPixelBufferLockBaseAddress(&b, CVPixelBufferLockFlags::ReadOnly);
            let plane =
                |n| (CVPixelBufferGetBaseAddressOfPlane(&b, n).cast::<u8>(), CVPixelBufferGetBytesPerRowOfPlane(&b, n));
            let ((y, yr), (c, cr)) = (plane(0), plane(1));
            let (w, h) = (CVPixelBufferGetWidth(&b), CVPixelBufferGetHeight(&b));
            image::RgbaImage::from_fn(w as u32, h as u32, |px, py| {
                let (px, py) = (px as usize, py as usize);
                let y = *y.add(py * yr + px) as f32;
                let at = c.add(py / 2 * cr + px / 2 * 2);
                let (u, v) = (*at as f32 - 128., *at.add(1) as f32 - 128.);
                // As the window does it
                let rgb = [y + 1.402 * v, y - 0.3441 * u - 0.7141 * v, y + 1.772 * u];
                let [r, g, b] = rgb.map(|v| v.round().clamp(0., 255.) as u8);
                image::Rgba([r, g, b, 255])
            })
        },
    };
    picture.save(out).expect("a picture");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
