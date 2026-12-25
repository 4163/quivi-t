use super::*;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Barrier,
};
use windows::Win32::UI::Shell::SHCreateMemStream;

#[test]
fn decode_semaphore_bounds_parallel_workers() {
    let permits = default_decode_permits();
    assert!(
        (MIN_CONCURRENT_DECODES..=MAX_CONCURRENT_DECODES).contains(&permits),
        "permits={permits}"
    );

    let sem = Arc::new(DecodeSemaphore::new(3));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(8));

    let mut handles = Vec::with_capacity(8);
    for _ in 0..8 {
        let sem = Arc::clone(&sem);
        let active = Arc::clone(&active);
        let peak = Arc::clone(&peak);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            let _permit = sem.acquire();
            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            active.fetch_sub(1, Ordering::SeqCst);
        }));
    }
    for handle in handles {
        handle.join().expect("worker join");
    }

    let max_seen = peak.load(Ordering::SeqCst);
    assert!(max_seen <= 3, "exceeded semaphore permits: peak={max_seen}");
    assert!(max_seen >= 2, "expected concurrent execution: peak={max_seen}");
}

#[test]
fn idle_gate_waits_for_objects_and_locks_before_timeout() {
    let gate = Arc::new(IdleGate::new());
    gate.on_object_created();
    gate.on_lock_server(true);

    let started = Instant::now();
    let gate_bg = Arc::clone(&gate);
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        gate_bg.on_object_dropped();
        std::thread::sleep(Duration::from_millis(30));
        gate_bg.on_lock_server(false);
    });

    gate.wait_until_idle(Duration::from_millis(30));
    releaser.join().expect("releaser join");
    assert!(
        started.elapsed() >= Duration::from_millis(75),
        "idle gate returned before objects/locks cleared and timeout elapsed: {:?}",
        started.elapsed()
    );
}

#[test]
fn read_stream_with_rejects_oversized_stat_without_reads() {
    let mut read_calls = 0usize;
    let err = read_stream_with(Some(MAX_ENCODED_BYTES as u64 + 1), |_| {
        read_calls += 1;
        Ok(0)
    })
    .err()
    .expect("oversized stat must fail");
    assert_eq!(err.code(), E_INVALIDARG);
    assert_eq!(read_calls, 0, "must reject before any IStream::Read RPC");
}

#[test]
fn read_stream_with_preallocates_and_tracks_stored_bytes() {
    let payload: Vec<u8> = (0..(STREAM_CHUNK_BYTES * 2 + 123))
        .map(|i| (i % 251) as u8)
        .collect();
    let mut offset = 0usize;
    let encoded = read_stream_with(Some(payload.len() as u64), |chunk| {
        let remaining = payload.len() - offset;
        if remaining == 0 {
            return Ok(0);
        }
        let take = remaining.min(chunk.len()).min(17_000);
        chunk[..take].copy_from_slice(&payload[offset..offset + take]);
        offset += take;
        Ok(take)
    })
    .expect("read_stream_with");

    assert_eq!(encoded.0, payload);
    assert_eq!(
        encoded.0.capacity(),
        payload.len(),
        "expected exact upfront pre-allocation"
    );
    drop(encoded);
}

#[test]
fn read_stream_handles_com_mem_stream_stat_and_eof() {
    let payload = b"thumbnail-stream-payload-0123456789";
    let stream = unsafe { SHCreateMemStream(Some(payload)) }.expect("SHCreateMemStream");
    let encoded = read_stream(&stream).expect("read_stream");
    assert_eq!(encoded.0.as_slice(), payload);
    assert_eq!(encoded.0.capacity(), payload.len());
}
