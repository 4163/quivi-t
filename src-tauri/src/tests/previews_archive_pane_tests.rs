use super::*;

#[test]
fn latest_wins_queue_replaces_unstarted_requests() {
    let queue = LatestWinsQueue::<u64>::new();

    assert_eq!(queue.push(1), None);
    assert_eq!(queue.push(2), Some(1));
    assert_eq!(queue.push(3), Some(2));
    assert_eq!(queue.push(4), Some(3));

    assert_eq!(queue.pop_blocking(), Some(4));

    queue.close();
    assert_eq!(queue.pop_blocking(), None);
}

#[test]
fn preview_job_cancellation_is_visible_across_clones() {
    let job = Arc::new(PreviewJob::new(7));
    let worker_ref = job.clone();

    assert!(!worker_ref.is_cancelled());
    job.cancel();
    assert!(worker_ref.is_cancelled());
}

#[test]
fn unregister_job_cancels_and_removes_entry_from_registry() {
    let fake_hwnd = HWND(0x1234usize as *mut std::ffi::c_void);
    let job = Arc::new(PreviewJob::new(99));
    register_job(fake_hwnd, job.clone());

    assert!(!job.is_cancelled());
    unregister_job(fake_hwnd);
    assert!(job.is_cancelled());

    let jobs = preview_jobs().lock().unwrap();
    assert!(!jobs.contains_key(&(fake_hwnd.0 as isize)));
}
