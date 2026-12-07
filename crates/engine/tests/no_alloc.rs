//! Real-time rule check: `Graph::process` must not allocate, also while parameters change.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use audio::{AudioBuf, AudioBufMut, AudioProcess};
use dsp::eq::{BandSet, EqType};
use dsp::fx::{reverb::RevStyle, Kind};
use engine::strip::{Insert, Tap};
use engine::{Graph, IoProfile, Param, Source, Strip, Workers};

const FX_KINDS: [Kind; 6] = [
    Kind::Reverb(RevStyle::Room),
    Kind::Delay,
    Kind::Flanger,
    Kind::Geq { dual: true },
    Kind::Off,
    Kind::Chorus,
];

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

fn check(workers: usize) {
    let p = IoProfile::In40Out16;
    let b = 64;
    let w = Workers {
        threads: workers,
        ..Default::default()
    };
    let (mut g, mut c) = Graph::with_workers(p, 48_000, b, &w);
    let input = vec![0.1f32; p.inputs() * b];
    let mut output = vec![0.0f32; p.outputs() * b];
    // Full feature set first (the setup itself may allocate on this thread).
    engine::bench::setup(p, &mut c, &mut g, b);
    c.media.on.store(true, Ordering::SeqCst);

    ARMED.store(true, Ordering::SeqCst);
    for k in 0..2000u32 {
        let ch = (k % 40) as u8;
        let s = Strip::Input(ch);
        let ps = [
            Param::Fader {
                strip: s,
                gain: (k % 7) as f32 / 7.0,
            },
            Param::Send {
                ch,
                bus: (k % 16) as u8,
                gain: 0.3,
                tap: Tap::from_index((k % 6) as i32),
            },
            Param::Solo {
                strip: s,
                on: k % 3 == 0,
                afl: k % 2 == 0,
            },
            Param::Route {
                out: (k % 18) as u8,
                src: Source::Bus((k % 16 + 1) as u8),
            },
            Param::EqBand {
                strip: Strip::Bus((k % 16) as u8),
                band: (k % 6) as u8,
                set: BandSet {
                    kind: EqType::from_index((k % 6) as i32),
                    f: 100.0 + k as f32,
                    g: 3.0,
                    q: 1.0,
                },
            },
            Param::Delay {
                ch,
                on: true,
                ms: (k % 50) as f32,
            },
            Param::Mute {
                strip: Strip::MainSt,
                on: k % 5 == 0,
            },
            Param::FxType {
                slot: (k % 8) as u8,
                kind: FX_KINDS[(k / 8) as usize % FX_KINDS.len()],
            },
            Param::FxPar {
                slot: (k % 4) as u8,
                i: (k % 64) as u8,
                v: (k % 11) as f32 / 10.0,
            },
            Param::Insert {
                strip: Strip::Bus((k % 16) as u8),
                insert: (k % 3 != 0).then_some(Insert {
                    slot: (4 + k % 4) as u8,
                    side: (k % 2) as u8,
                    pre: k % 5 == 0,
                }),
            },
            Param::FxSource {
                slot: (k % 4) as u8,
                l: (k % 18) as u8,
                r: ((k + 3) % 18) as u8,
            },
        ];
        for x in ps {
            c.params.push(x).unwrap();
        }
        g.process(
            AudioBuf::new(&input, p.inputs(), b),
            AudioBufMut::new(&mut output, p.outputs(), b),
        );
        while c.meters.pop().is_ok() {}
        // Read the media tap only on some blocks, so the full-ring path runs too.
        if k % 3 == 0 {
            let n = c.media.audio.slots();
            if let Ok(r) = c.media.audio.read_chunk(n) {
                r.commit_all();
            }
        }
    }
    ARMED.store(false, Ordering::SeqCst);
}

// One test only: the allocation counter is global, and tests run in parallel threads.
#[test]
fn process_does_not_allocate() {
    check(0);
    check(2);
    assert_eq!(COUNT.load(Ordering::SeqCst), 0);
}
