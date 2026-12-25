use super::*;
use std::cell::Cell;

#[test]
fn icon_cache_caches_negative_lookups_for_folder_small_and_large() {
    let mut cache = IconCache::new();

    let folder_calls = Cell::new(0);
    assert!(cache
        .get_or_load_folder_with(|| {
            folder_calls.set(folder_calls.get() + 1);
            None
        })
        .is_none());
    assert!(cache
        .get_or_load_folder_with(|| {
            folder_calls.set(folder_calls.get() + 1);
            None
        })
        .is_none());
    assert_eq!(folder_calls.get(), 1);

    let small_calls = Cell::new(0);
    assert!(cache
        .get_or_load_small_with("PNG", |_| {
            small_calls.set(small_calls.get() + 1);
            None
        })
        .is_none());
    assert!(cache
        .get_or_load_small_with("png", |_| {
            small_calls.set(small_calls.get() + 1);
            None
        })
        .is_none());
    assert_eq!(small_calls.get(), 1);

    let large_calls = Cell::new(0);
    assert!(cache
        .get_or_load_large_with("CBZ", |_| {
            large_calls.set(large_calls.get() + 1);
            None
        })
        .is_none());
    assert!(cache
        .get_or_load_large_with("cbz", |_| {
            large_calls.set(large_calls.get() + 1);
            None
        })
        .is_none());
    assert_eq!(large_calls.get(), 1);
}

#[test]
fn icon_cache_handles_long_non_ascii_extensions_without_panicking() {
    let mut cache = IconCache::new();
    let long_ext = "a".repeat(64);
    let calls = Cell::new(0);
    assert!(cache
        .get_or_load_small_with(&long_ext, |_| {
            calls.set(calls.get() + 1);
            None
        })
        .is_none());
    assert!(cache
        .get_or_load_small_with(&long_ext.to_ascii_uppercase(), |_| {
            calls.set(calls.get() + 1);
            None
        })
        .is_none());
    assert_eq!(calls.get(), 1);
}
