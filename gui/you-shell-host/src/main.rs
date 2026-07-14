//! Host preview runner for YOU Shell.
//!
//! Opens a 1024x768 desktop window via SDL2, owns the XRGB8888 framebuffer,
//! translates SDL mouse/keyboard into `ZiqaInputEvent`, feeds them to the
//! kernel-compatible `Shell`, and presents every frame. No kernel build,
//! no QEMU, no syscalls.

use sdl2::event::Event;
use sdl2::keyboard::Scancode;
use sdl2::pixels::PixelFormatEnum;
use sdl2::render::Canvas;
use sdl2::video::Window as SdlWindow;
use std::time::{SystemTime, UNIX_EPOCH};

use you_shell_core::shell::Shell;
use you_shell_core::{
    DisplayBackend, InputBackend, TimeBackend, ZiqaInputEvent, EVENT_KEY, EVENT_MOUSE_BTN,
    EVENT_MOUSE_MOVE, EVENT_MOUSE_WHEEL, MOUSE_BTN_LEFT, MOUSE_BTN_RIGHT,
};

const WIDTH: u32 = 1024;
const HEIGHT: u32 = 768;

struct HostDisplay<'a> {
    canvas: Canvas<SdlWindow>,
    tc: sdl2::render::TextureCreator<sdl2::video::WindowContext>,
    fb: Vec<u32>,
    _marker: core::marker::PhantomData<&'a ()>,
}

impl<'a> HostDisplay<'a> {
    fn new(sdl: &sdl2::Sdl) -> Self {
        let video = sdl.video().expect("sdl video");
        let window = video
            .window("YOU Shell — Host Preview", WIDTH, HEIGHT)
            .position_centered()
            .build()
            .expect("window");
        let canvas = window
            .into_canvas()
            .present_vsync()
            .build()
            .expect("canvas");
        let window_size = canvas.window().size();
        let output_size = canvas.output_size().expect("canvas output size");
        println!(
            "sdl_window_size={}x{} canvas_output_size={}x{} framebuffer={}x{}",
            window_size.0, window_size.1, output_size.0, output_size.1, WIDTH, HEIGHT
        );
        let tc = canvas.texture_creator();
        Self {
            canvas,
            tc,
            fb: vec![0u32; (WIDTH * HEIGHT) as usize],
            _marker: core::marker::PhantomData,
        }
    }
}

impl DisplayBackend for HostDisplay<'_> {
    fn width(&self) -> u32 {
        WIDTH
    }
    fn height(&self) -> u32 {
        HEIGHT
    }
    fn framebuffer_mut(&mut self) -> &mut [u32] {
        &mut self.fb
    }
    fn present(&mut self) {
        // RGB888 expects host-endian byte order; on little-endian XRGB8888
        // the u32 channels map directly, so upload as bytes.
        let bytes: &[u8] = bytemuck_bytes(&self.fb);
        let mut texture = self
            .tc
            .create_texture_streaming(PixelFormatEnum::RGB888, WIDTH, HEIGHT)
            .expect("texture");
        texture
            .update(None, bytes, (WIDTH * 4) as usize)
            .expect("texture update");
        self.canvas.copy(&texture, None, None).expect("blit");
        self.canvas.present();
    }
}

#[cfg(target_endian = "little")]
fn bytemuck_bytes(fb: &[u32]) -> &[u8] {
    // u32 XRGB8888 (0xFF_RR_GG_BB) → LE bytes BB GG RR FF = RGB888 pixel.
    unsafe { std::slice::from_raw_parts(fb.as_ptr() as *const u8, fb.len() * 4) }
}

struct HostInput {
    events: Vec<ZiqaInputEvent>,
}

impl HostInput {
    fn new() -> Self {
        Self { events: Vec::new() }
    }
    fn push(&mut self, ev: ZiqaInputEvent) {
        self.events.push(ev);
    }
}

impl InputBackend for HostInput {
    fn poll_events(&mut self) -> Vec<ZiqaInputEvent> {
        std::mem::take(&mut self.events)
    }
}

struct HostTime;
impl TimeBackend for HostTime {
    fn now_ns(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
    }
}

fn main() {
    let sdl = sdl2::init().expect("sdl init");
    let mut display = HostDisplay::new(&sdl);
    let mut input = HostInput::new();
    let time = HostTime;
    let mut shell = Shell::new(WIDTH, HEIGHT, orbclient::FONT);

    let mut event_pump = sdl.event_pump().expect("event pump");
    let mut frame_count: u64 = 0;
    let mut frame_accum_ns: u64 = 0;
    'run: loop {
        for event in event_pump.poll_iter() {
            match event {
                Event::Quit { .. } => break 'run,
                Event::KeyDown {
                    scancode: Some(scancode),
                    ..
                } => input.push(key_ev(scancode, 1)),
                Event::KeyUp {
                    scancode: Some(scancode),
                    ..
                } => input.push(key_ev(scancode, 0)),
                Event::MouseMotion { x, y, .. } => input.push(ZiqaInputEvent {
                    kind: EVENT_MOUSE_MOVE,
                    code: 0,
                    a: x as i64,
                    b: y as i64,
                    c: 0,
                    timestamp_ns: time.now_ns(),
                }),
                Event::MouseButtonDown {
                    x, y, mouse_btn, ..
                } => input.push(mouse_btn_ev(x, y, mouse_btn, 1)),
                Event::MouseButtonUp {
                    x, y, mouse_btn, ..
                } => input.push(mouse_btn_ev(x, y, mouse_btn, 0)),
                Event::MouseWheel { x, y, .. } => input.push(ZiqaInputEvent {
                    kind: EVENT_MOUSE_WHEEL,
                    code: 0,
                    a: x as i64,
                    b: y as i64,
                    c: 0,
                    timestamp_ns: time.now_ns(),
                }),
                _ => {}
            }
        }
        let frame_start_ns = time.now_ns();
        shell.run_frame(&mut display, &mut input, &time);
        let frame_ns = time.now_ns().saturating_sub(frame_start_ns);
        frame_count += 1;
        frame_accum_ns = frame_accum_ns.saturating_add(frame_ns);
        if frame_count % 60 == 0 {
            let avg_ms = frame_accum_ns as f64 / 60.0 / 1_000_000.0;
            let fps = if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 };
            println!(
                "frame_stats frames={} avg_ms={:.3} fps={:.1}",
                frame_count, avg_ms, fps
            );
            frame_accum_ns = 0;
        }
    }
}

fn key_ev(scancode: Scancode, down: i64) -> ZiqaInputEvent {
    let code = scancode as i32 as i64;
    ZiqaInputEvent {
        kind: EVENT_KEY,
        code,
        a: code,
        b: down,
        c: 0,
        timestamp_ns: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0),
    }
}

fn mouse_btn_ev(x: i32, y: i32, btn: sdl2::mouse::MouseButton, down: i64) -> ZiqaInputEvent {
    let code = match btn {
        sdl2::mouse::MouseButton::Left => MOUSE_BTN_LEFT,
        sdl2::mouse::MouseButton::Right => MOUSE_BTN_RIGHT,
        _ => 2,
    };
    ZiqaInputEvent {
        kind: EVENT_MOUSE_BTN,
        code,
        a: x as i64,
        b: y as i64,
        c: down,
        timestamp_ns: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use you_shell_core::{SCANCODE_LEFT_GUI, SCANCODE_NUM_1, SCANCODE_SPACE};

    #[test]
    fn key_events_use_physical_scancodes() {
        assert_eq!(key_ev(Scancode::LGui, 1).code, SCANCODE_LEFT_GUI);
        assert_eq!(key_ev(Scancode::Num2, 1).code, SCANCODE_NUM_1 + 1);
        assert_eq!(key_ev(Scancode::Space, 0).code, SCANCODE_SPACE);
    }
}
