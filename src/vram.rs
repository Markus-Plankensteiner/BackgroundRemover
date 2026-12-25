//! Reads how much graphics memory this program uses.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

fn adapters() -> Vec<IDXGIAdapter3> {
    let mut out = vec![];
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory4>() else { return out };
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            if let Ok(a) = a.cast::<IDXGIAdapter3>() {
                out.push(a);
            }
            i += 1;
        }
    }
    out
}

fn used(list: &[IDXGIAdapter3]) -> u64 {
    list.iter()
        .map(|a| unsafe {
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            let _ = a.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info);
            info.CurrentUsage
        })
        .max()
        .unwrap_or(0)
}

/// Reads the usage again and again without looking for the graphics cards every time.
pub struct Meter(Vec<IDXGIAdapter3>);

impl Meter {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Meter {
        Meter(adapters())
    }

    pub fn used(&self) -> u64 {
        used(&self.0)
    }
}

/// Dedicated graphics memory this process uses right now, in bytes.
pub fn current() -> u64 {
    used(&adapters())
}

/// Records the highest usage until it is asked for it.
pub struct Peak {
    max: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

impl Peak {
    pub fn start() -> Peak {
        let (max, stop) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
        let (m, s) = (max.clone(), stop.clone());
        std::thread::spawn(move || {
            let list = adapters();
            while !s.load(Relaxed) {
                m.fetch_max(used(&list), Relaxed);
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        Peak { max, stop }
    }

    pub fn finish(self) -> u64 {
        self.stop.store(true, Relaxed);
        self.max.load(Relaxed).max(current())
    }
}
