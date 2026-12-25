use super::*;

#[test]
fn test_parse_verdict_suppress() {
    assert_eq!(parse_verdict("-1"), ContextMenuVerdict::Suppress);
    assert_eq!(parse_verdict("-0.001"), ContextMenuVerdict::Suppress);
    assert_eq!(parse_verdict("  -42.5 \n"), ContextMenuVerdict::Suppress);
}

#[test]
fn test_parse_verdict_immediate() {
    for raw in [
        "0",
        "-0.0",
        " 0.0 ",
        "",
        "   ",
        "null",
        "undefined",
        "NaN",
        "Infinity",
        "-Infinity",
        "\"100\"",
        "not-a-number",
    ] {
        assert_eq!(
            parse_verdict(raw),
            ContextMenuVerdict::Immediate,
            "input {raw:?} should produce Immediate"
        );
    }
}

#[test]
fn test_parse_verdict_delay_and_clamp() {
    assert_eq!(parse_verdict("0.001"), ContextMenuVerdict::Delay(1));
    assert_eq!(parse_verdict("1"), ContextMenuVerdict::Delay(1));
    assert_eq!(parse_verdict("250.2"), ContextMenuVerdict::Delay(251));
    assert_eq!(parse_verdict(" 300 "), ContextMenuVerdict::Delay(300));
    assert_eq!(parse_verdict("1000"), ContextMenuVerdict::Delay(MAX_DELAY_MS));
    assert_eq!(
        parse_verdict("1000.1"),
        ContextMenuVerdict::Delay(MAX_DELAY_MS)
    );
    assert_eq!(
        parse_verdict("5000"),
        ContextMenuVerdict::Delay(MAX_DELAY_MS)
    );
    assert_eq!(
        parse_verdict("1e20"),
        ContextMenuVerdict::Delay(MAX_DELAY_MS)
    );
}

#[test]
fn test_com_layout_and_iid_invariants() {
    assert_eq!(
        std::mem::size_of::<ICoreWebView2>(),
        std::mem::size_of::<*mut c_void>()
    );
    assert_eq!(
        std::mem::size_of::<ICoreWebView2_11>(),
        std::mem::size_of::<*mut c_void>()
    );
    assert_eq!(std::mem::size_of::<GUID>(), 16);
    assert_eq!(IID_ICOREWEBVIEW2_11.data1, 0x0be78e56);
    assert_eq!(IID_ICOREWEBVIEW2_11.data2, 0xc193);
    assert_eq!(IID_ICOREWEBVIEW2_11.data3, 0x4051);
    assert_eq!(
        IID_ICOREWEBVIEW2_11.data4,
        [0xb9, 0x43, 0x23, 0xb4, 0x60, 0xc0, 0x8b, 0xdb]
    );
}
