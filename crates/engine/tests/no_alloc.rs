//! Real-time rule check: `Graph::process` must not allocate, also while parameters change.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use audio::{AudioBuf, AudioBufMut, AudioProcess};
use engine::{Graph, IoProfile, Param, Source};

struct Counting;
static COUNT: AtomicUsize = AtomicUsize::new(0);
static ARMED: AtomicBool = AtomicBool::new(false);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if ARMED.load(Ordering::Relaxed) {
            COUNT.fetch_add(1, Ordering::Relaxed);
        }
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
}

#[global_allocator]
static A: Counting = Counting;

#[test]
fn process_does_not_allocate() {
    let p = IoProfile::In40Out16;
    let b = 64;
    let (mut g, mut c) = Graph::new(p, 48_000, b);
    let input = vec![0.1f32; p.inputs() * b];
    let mut output = vec![0.0f32; p.outputs() * b];

    ARMED.store(true, Ordering::SeqCst);
    for k in 0..2000u32 {
        let ch = (k % 40) as u8;
        c.params
            .push(Param::Fader {
                ch,
                gain: (k % 7) as f32 / 7.0,
            })
            .unwrap();
        c.params
            .push(Param::Send {
                ch,
                bus: (k % 16) as u8,
                gain: 0.3,
            })
            .unwrap();
        c.params.push(Param::Solo { ch, on: k % 3 == 0 }).unwrap();
        c.params
            .push(Param::Route {
                out: (k % 18) as u8,
                src: Source::Bus((k % 16 + 1) as u8),
            })
            .unwrap();
        g.process(
            AudioBuf::new(&input, p.inputs(), b),
            AudioBufMut::new(&mut output, p.outputs(), b),
        );
        while c.meters.pop().is_ok() {}
    }
    ARMED.store(false, Ordering::SeqCst);
    assert_eq!(COUNT.load(Ordering::SeqCst), 0);
}
