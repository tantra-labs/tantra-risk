//! Gap 0015: `check_order_fast` approve path must perform zero heap allocations.
//!
//! Own test binary with a counting global allocator; a single `#[test]` keeps
//! the counter free of cross-test pollution.

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use tantra_core::{Exchange, InstrumentId, OrderSide, Quantity};
use tantra_risk::{OtrConfig, RiskEngine, RiskLimits};

struct CountingAlloc;

static ENABLED: AtomicBool = AtomicBool::new(false);
static COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ENABLED.load(Ordering::Relaxed) {
            COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if ENABLED.load(Ordering::Relaxed) {
            COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ENABLED.load(Ordering::Relaxed) {
            COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[test]
fn check_order_fast_approve_path_is_allocation_free() {
    let otr = OtrConfig {
        max_otr: Decimal::from(1_000_000_000u64),
        warning_threshold: Decimal::from(1_000_000_000u64),
        ..Default::default()
    };
    let mut engine = RiskEngine::new(RiskLimits::default(), otr);
    support::register(&mut engine, "bench-algo");
    let instrument = InstrumentId::try_new(Exchange::Nse, "RELIANCE").unwrap();
    let mut now: DateTime<Utc> = Utc::now();

    // Warm up so trackers exist and lazily-initialised globals (metrics) are built.
    // Steady state: 1s spacing so sliding-window event buffers reach their
    // plateau capacity (VecDeque growth is amortised and not per-call).
    for _ in 0..2000 {
        now += Duration::seconds(1);
        engine
            .check_order_fast(
                "bench-algo",
                &instrument,
                OrderSide::Buy,
                Quantity::from_u64(10),
                None,
                now,
            )
            .expect("warm-up approve");
    }

    const N: usize = 1000;
    COUNT.store(0, Ordering::SeqCst);
    ENABLED.store(true, Ordering::SeqCst);
    let mut approved = 0usize;
    for _ in 0..N {
        now += Duration::seconds(1);
        if engine
            .check_order_fast(
                "bench-algo",
                &instrument,
                OrderSide::Buy,
                Quantity::from_u64(10),
                None,
                now,
            )
            .is_ok()
        {
            approved += 1;
        }
    }
    ENABLED.store(false, Ordering::SeqCst);
    let allocs = COUNT.load(Ordering::SeqCst);

    assert_eq!(approved, N, "all calls must approve");
    assert_eq!(
        allocs, 0,
        "check_order_fast approve path allocated {allocs} times over {N} calls"
    );
}
