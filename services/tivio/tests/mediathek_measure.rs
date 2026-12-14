//! Measures the real film list (run by `scripts/mediathek-measure.sh`; ignored
//! otherwise). Own test binary: it counts heap use with a global allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use tivio::mediathek::filmliste::read_filmliste;
use tivio::mediathek::index::IndexBuilder;
use tivio::mediathek::open_xz;

static LIVE: AtomicUsize = AtomicUsize::new(0);

struct Counting;

// SAFETY: forwards to the system allocator and only counts the bytes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        LIVE.fetch_add(l.size(), Ordering::Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        LIVE.fetch_add(new, Ordering::Relaxed);
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        unsafe { System.realloc(p, l, new) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Resident set size in MB where `/proc` exists.
fn rss_mb() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb: f64 = status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(kb / 1024.0)
}

#[test]
#[ignore = "needs MEDIATHEK_LIST_FILE (see scripts/mediathek-measure.sh)"]
fn measure_real_list() {
    let path = std::env::var("MEDIATHEK_LIST_FILE").expect("MEDIATHEK_LIST_FILE");
    let rss_before = rss_mb();
    let heap_before = LIVE.load(Ordering::Relaxed);
    let start = Instant::now();
    let file = std::fs::File::open(path).expect("Datei");
    let mut builder = IndexBuilder::default();
    let meta = read_filmliste(open_xz(file), |e| builder.push(e)).expect("lesbar");
    let parsed = start.elapsed();
    let index = builder.finish();
    let built = start.elapsed();
    let heap_mb = (LIVE.load(Ordering::Relaxed) - heap_before) as f64 / 1_048_576.0;
    println!("Liste vom:       {}", meta.created);
    println!("Eintraege:       {}", index.len());
    println!("Heap des Index:  {heap_mb:.1} MB");
    if let (Some(a), Some(b)) = (rss_before, rss_mb()) {
        println!("RSS-Zuwachs:     {:.1} MB", b - a);
    }
    println!("Parsezeit:       {:.1} s", parsed.as_secs_f64());
    println!("Parse + Aufbau:  {:.1} s", built.as_secs_f64());
}
