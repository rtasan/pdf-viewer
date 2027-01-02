//! 画面を出した直後に、次の画面合成まで待つ。
//!
//! 待ってから入力を読んで描くので、いちばん新しい動きが次の合成に間に合う。

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use eframe::{EframeWinitApplication, UserEvent};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, StartCause, WindowEvent},
    event_loop::ActiveEventLoop,
    window::WindowId,
};

/// 最後に画面を出し終えた時刻。測定に使う。
pub static PRESENTED: Mutex<Option<Instant>> = Mutex::new(None);

/// Windowsの次の画面合成まで待つ。
///
/// OpenGLの垂直同期に任せると、Intel Arc 140Tでは1フレームに2〜3回分（約46 ms）待たされた。
pub fn wait_for_compositor() {
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmFlush() -> i32;
    }
    wait_after_flush(|| unsafe { DwmFlush() }, std::thread::sleep);
}

fn wait_after_flush(flush: impl FnOnce() -> i32, sleep: impl FnOnce(Duration)) {
    // HRESULTが負なら合成を待てなかったので、約1フレーム分待つ。
    if flush() < 0 {
        sleep(Duration::from_millis(16));
    }
}

/// eframeには画面を出した後に呼ばれる所がないので、外から包む。
pub struct Paced<'a>(pub EframeWinitApplication<'a>);

impl ApplicationHandler<UserEvent> for Paced<'_> {
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let painted = matches!(event, WindowEvent::RedrawRequested);
        self.0.window_event(event_loop, id, event);
        if painted {
            *PRESENTED.lock().expect("測定が異常終了した") = Some(Instant::now());
            wait_for_compositor();
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.0.resumed(event_loop);
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.0.suspended(event_loop);
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        self.0.new_events(event_loop, cause);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        self.0.user_event(event_loop, event);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.0.device_event(event_loop, id, event);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.0.about_to_wait(event_loop);
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.0.exiting(event_loop);
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.0.memory_warning(event_loop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 画面合成を待てなかったときだけ短く待つ() {
        for (result, expected) in [
            (i32::MIN, Some(Duration::from_millis(16))),
            (0, None),
            (1, None),
        ] {
            let mut waited = None;
            wait_after_flush(|| result, |duration| waited = Some(duration));
            assert_eq!(waited, expected, "HRESULT: {result}");
        }
    }
}
