use std::{
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use windows::Win32::{
    Foundation::{COLORREF, HWND, POINT, RECT},
    Graphics::Gdi::{
        BeginPaint, DrawTextW, EndPaint, FillRect, GetDC, GetStockObject, Polyline, ReleaseDC,
        SelectObject, SetBkMode, SetDCBrushColor, SetDCPenColor, SetTextColor, DC_BRUSH, DC_PEN,
        DRAW_TEXT_FORMAT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, HBRUSH,
        HDC, PAINTSTRUCT, TRANSPARENT,
    },
    UI::WindowsAndMessaging::{DrawIconEx, GetClientRect, DI_NORMAL},
};

use super::{
    archive_pane::{PreviewContent, PreviewPane},
    archive_tree::{
        compute_scrollbar, row_indent_x, visible_row_count, ArchivePreview, ScrollbarPart,
        CHEVRON_WIDTH, HEADER_HEIGHT, ICON_SIZE, ICON_TEXT_GAP, LARGE_ICON_SIZE, ROW_HEIGHT,
    },
    bitmap::paint_buffered,
    icon_cache::IconCache,
    log::log_event,
    theme::Theme,
};

static PAINT_LOGGED: AtomicU64 = AtomicU64::new(0);

pub(super) fn paint_preview(hwnd: HWND, pane: &mut PreviewPane) {
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut paint);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        log_paint(hdc, client, pane);
        if !hdc.0.is_null() {
            paint_double_buffered(hdc, client, pane);
        }
        let _ = EndPaint(hwnd, &paint);
    }
}

/// Immediate first paint outside the message queue. The host sometimes shows
/// the child before its first WM_PAINT arrives; painting synchronously here
/// guarantees content from the first frame. Later repaints still flow
/// through WM_PAINT.
pub(super) fn paint_now(hwnd: HWND, pane: &mut PreviewPane) {
    unsafe {
        let hdc = GetDC(Some(hwnd));
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        log_paint(hdc, client, pane);
        if hdc.0.is_null() {
            return;
        }
        paint_double_buffered(hdc, client, pane);
        let _ = ReleaseDC(Some(hwnd), hdc);
    }
}

fn log_paint(hdc: HDC, client: RECT, pane: &PreviewPane) {
    if PAINT_LOGGED.fetch_add(1, Ordering::Relaxed) < 5 {
        let kind = match &pane.content {
            PreviewContent::Archive(_) => "archive",
            PreviewContent::Message(_) => "message",
        };
        log_event(&format!(
            "paint client=({},{},{},{}) kind={kind} hdc_null={}",
            client.left,
            client.top,
            client.right,
            client.bottom,
            hdc.0.is_null()
        ));
    }
}

unsafe fn paint_double_buffered(hdc: HDC, client: RECT, pane: &mut PreviewPane) {
    paint_buffered(hdc, client, |buffer| render_content(buffer, client, pane));
}

unsafe fn render_content(hdc: HDC, client: RECT, pane: &mut PreviewPane) {
    fill(hdc, client, pane.theme.surface);
    let old_font = if !pane.font.is_invalid() {
        Some(SelectObject(hdc, pane.font.into()))
    } else {
        None
    };

    let theme = pane.theme;
    let display_name = if !pane.display_name.is_empty() {
        pane.display_name.as_str()
    } else if let PreviewContent::Archive(archive) = &pane.content {
        archive.display_name.as_str()
    } else {
        ""
    };
    draw_header(
        hdc,
        client,
        display_name,
        &mut pane.icon_cache,
        &mut pane.text_scratch,
        theme,
    );

    let is_dragging = pane.dragging_scrollbar.is_some();
    let hovered_item = pane.hovered_item;
    let hovered_chevron = pane.hovered_chevron;
    let hovered_sb = pane.hovered_scrollbar_part;
    match &pane.content {
        PreviewContent::Archive(archive) => {
            draw_archive(
                hdc,
                client,
                archive,
                &mut pane.icon_cache,
                &mut pane.text_scratch,
                theme,
                is_dragging,
                hovered_item,
                hovered_chevron,
                hovered_sb,
            );
        }
        PreviewContent::Message(message) => {
            if !message.is_empty() {
                draw_message(hdc, client, message, &mut pane.text_scratch, theme);
            }
        }
    }

    if let Some(old) = old_font {
        SelectObject(hdc, old);
    }
}

unsafe fn draw_header(
    hdc: HDC,
    client: RECT,
    display_name: &str,
    icon_cache: &mut IconCache,
    scratch: &mut Vec<u16>,
    theme: Theme,
) {
    fill(
        hdc,
        RECT {
            left: client.left,
            top: client.top,
            right: client.right,
            bottom: client.top + HEADER_HEIGHT,
        },
        theme.surface,
    );
    fill(
        hdc,
        RECT {
            left: client.left,
            top: client.top + HEADER_HEIGHT - 1,
            right: client.right,
            bottom: client.top + HEADER_HEIGHT,
        },
        theme.border,
    );

    let title = if display_name.is_empty() {
        "Archive"
    } else {
        display_name
    };

    let ext = Path::new(title)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");

    let width = client.right - client.left;
    if let Some(hicon) = icon_cache.get_or_load_large(ext) {
        let icon_x = client.left + ((width - LARGE_ICON_SIZE) / 2).max(0);
        let icon_y = client.top + 14;
        let _ = DrawIconEx(
            hdc,
            icon_x,
            icon_y,
            hicon,
            LARGE_ICON_SIZE,
            LARGE_ICON_SIZE,
            0,
            None,
            DI_NORMAL,
        );

        draw_text_centered(
            hdc,
            title,
            scratch,
            RECT {
                left: client.left + 12,
                top: client.top + 118,
                right: (client.right - 12).max(client.left + 12),
                bottom: client.top + 136,
            },
            theme.text,
        );
    } else {
        draw_text_centered(
            hdc,
            title,
            scratch,
            RECT {
                left: client.left + 12,
                top: client.top,
                right: (client.right - 12).max(client.left + 12),
                bottom: client.top + HEADER_HEIGHT,
            },
            theme.text,
        );
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_archive(
    hdc: HDC,
    client: RECT,
    archive: &ArchivePreview,
    icon_cache: &mut IconCache,
    scratch: &mut Vec<u16>,
    theme: Theme,
    is_dragging_scrollbar: bool,
    hovered_item: Option<usize>,
    hovered_chevron: Option<usize>,
    hovered_sb_part: Option<ScrollbarPart>,
) {
    let rows = archive.visible_rows();
    let scrollbar = compute_scrollbar(client, rows.len(), archive.scroll);
    let content_right = if let Some(sb) = &scrollbar {
        sb.track.left - 4
    } else {
        client.right - 8
    };

    let visible_height = visible_row_count(client) + 1;
    for (view_index, (node_id, depth)) in rows
        .iter()
        .skip(archive.scroll)
        .take(visible_height)
        .enumerate()
    {
        let y = client.top + HEADER_HEIGHT + view_index as i32 * ROW_HEIGHT;
        let row = RECT {
            left: client.left + 6,
            top: y,
            right: content_right + 1,
            bottom: y + ROW_HEIGHT,
        };
        let node = &archive.nodes[*node_id];
        let is_selected = archive.selected == Some(*node_id);
        let is_hovered = hovered_item == Some(*node_id);

        let indent_x = row_indent_x(client, *depth);
        let item_box_left = client.left + 6;

        if is_selected {
            let sel_rect = RECT {
                left: item_box_left,
                top: row.top + 1,
                right: content_right + 1,
                bottom: row.bottom - 1,
            };
            fill(hdc, sel_rect, theme.selected);
            draw_border(hdc, sel_rect, theme.selected_border);
        } else if is_hovered {
            let hov_rect = RECT {
                left: item_box_left,
                top: row.top + 1,
                right: content_right + 1,
                bottom: row.bottom - 1,
            };
            fill(hdc, hov_rect, theme.hover);
            draw_border(hdc, hov_rect, theme.hover_border);
        }

        if !node.is_file && !node.children.is_empty() {
            let chevron_cx = indent_x + CHEVRON_WIDTH / 2;
            let chevron_cy = row.top + ROW_HEIGHT / 2;
            let chevron_color = if hovered_chevron == Some(*node_id) {
                theme.text
            } else {
                theme.chevron
            };
            draw_chevron(hdc, chevron_cx, chevron_cy, node.expanded, chevron_color);
        }

        let icon_x = indent_x + CHEVRON_WIDTH;
        let icon_y = row.top + (ROW_HEIGHT - ICON_SIZE) / 2;
        let ext = if node.is_file {
            Path::new(&node.label)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
        } else {
            ""
        };

        if let Some(hicon) = icon_cache.get_or_load(!node.is_file, ext) {
            let _ = DrawIconEx(
                hdc, icon_x, icon_y, hicon, ICON_SIZE, ICON_SIZE, 0, None, DI_NORMAL,
            );
        }

        let text_x = icon_x + ICON_SIZE + ICON_TEXT_GAP;
        draw_text_wide(
            hdc,
            &node.label_wide,
            scratch,
            RECT {
                left: text_x,
                top: row.top,
                right: content_right,
                bottom: row.bottom,
            },
            theme.text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    if let Some(sb) = scrollbar {
        let is_up_hovered = hovered_sb_part == Some(ScrollbarPart::UpArrow);
        let is_up_enabled = archive.scroll > 0;
        if is_up_hovered && is_up_enabled {
            fill(hdc, sb.up_btn, theme.scrollbar_btn_hover);
        }
        let up_cx = (sb.up_btn.left + sb.up_btn.right) / 2;
        let up_cy = (sb.up_btn.top + sb.up_btn.bottom) / 2;
        let up_color = if !is_up_enabled {
            theme.border
        } else if is_up_hovered {
            theme.text
        } else {
            theme.chevron
        };
        draw_scroll_arrow(hdc, up_cx, up_cy, true, up_color);

        let is_down_hovered = hovered_sb_part == Some(ScrollbarPart::DownArrow);
        let is_down_enabled = archive.scroll < sb.max_scroll;
        if is_down_hovered && is_down_enabled {
            fill(hdc, sb.down_btn, theme.scrollbar_btn_hover);
        }
        let down_cx = (sb.down_btn.left + sb.down_btn.right) / 2;
        let down_cy = (sb.down_btn.top + sb.down_btn.bottom) / 2;
        let down_color = if !is_down_enabled {
            theme.border
        } else if is_down_hovered {
            theme.text
        } else {
            theme.chevron
        };
        draw_scroll_arrow(hdc, down_cx, down_cy, false, down_color);

        let thumb_color = if is_dragging_scrollbar {
            theme.scrollbar_active
        } else if hovered_sb_part == Some(ScrollbarPart::Thumb) {
            theme.scrollbar_hover
        } else {
            theme.scrollbar_thumb
        };
        fill(hdc, sb.thumb, thumb_color);
    }
}

unsafe fn draw_double_polyline(
    hdc: HDC,
    pts1: &[POINT; 3],
    pts2: &[POINT; 3],
    color: COLORREF,
) {
    let old_pen = SelectObject(hdc, GetStockObject(DC_PEN));
    SetDCPenColor(hdc, color);
    let _ = Polyline(hdc, pts1);
    let _ = Polyline(hdc, pts2);
    SelectObject(hdc, old_pen);
}

unsafe fn draw_scroll_arrow(hdc: HDC, cx: i32, cy: i32, up: bool, color: COLORREF) {
    let (pts1, pts2) = if up {
        (
            [
                POINT {
                    x: cx - 3,
                    y: cy + 1,
                },
                POINT { x: cx, y: cy - 2 },
                POINT {
                    x: cx + 4,
                    y: cy + 2,
                },
            ],
            [
                POINT {
                    x: cx - 3,
                    y: cy + 2,
                },
                POINT { x: cx, y: cy - 1 },
                POINT {
                    x: cx + 4,
                    y: cy + 3,
                },
            ],
        )
    } else {
        (
            [
                POINT {
                    x: cx - 3,
                    y: cy - 2,
                },
                POINT { x: cx, y: cy + 1 },
                POINT {
                    x: cx + 4,
                    y: cy - 3,
                },
            ],
            [
                POINT {
                    x: cx - 3,
                    y: cy - 1,
                },
                POINT { x: cx, y: cy + 2 },
                POINT {
                    x: cx + 4,
                    y: cy - 2,
                },
            ],
        )
    };
    draw_double_polyline(hdc, &pts1, &pts2, color);
}

unsafe fn draw_chevron(hdc: HDC, cx: i32, cy: i32, expanded: bool, color: COLORREF) {
    let (pts1, pts2) = if expanded {
        (
            [
                POINT {
                    x: cx - 4,
                    y: cy - 2,
                },
                POINT { x: cx, y: cy + 2 },
                POINT {
                    x: cx + 5,
                    y: cy - 3,
                },
            ],
            [
                POINT {
                    x: cx - 4,
                    y: cy - 1,
                },
                POINT { x: cx, y: cy + 3 },
                POINT {
                    x: cx + 5,
                    y: cy - 2,
                },
            ],
        )
    } else {
        (
            [
                POINT {
                    x: cx - 2,
                    y: cy - 4,
                },
                POINT { x: cx + 2, y: cy },
                POINT {
                    x: cx - 3,
                    y: cy + 5,
                },
            ],
            [
                POINT {
                    x: cx - 1,
                    y: cy - 4,
                },
                POINT { x: cx + 3, y: cy },
                POINT {
                    x: cx - 2,
                    y: cy + 5,
                },
            ],
        )
    };
    draw_double_polyline(hdc, &pts1, &pts2, color);
}

unsafe fn draw_border(hdc: HDC, rect: RECT, color: COLORREF) {
    fill(
        hdc,
        RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.top + 1,
        },
        color,
    );
    fill(
        hdc,
        RECT {
            left: rect.left,
            top: rect.bottom - 1,
            right: rect.right,
            bottom: rect.bottom,
        },
        color,
    );
    fill(
        hdc,
        RECT {
            left: rect.left,
            top: rect.top,
            right: rect.left + 1,
            bottom: rect.bottom,
        },
        color,
    );
    fill(
        hdc,
        RECT {
            left: rect.right - 1,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        },
        color,
    );
}

unsafe fn draw_message(
    hdc: HDC,
    area: RECT,
    message: &str,
    scratch: &mut Vec<u16>,
    theme: Theme,
) {
    let mut padded = area;
    padded.left += 16;
    padded.right -= 16;
    padded.top += HEADER_HEIGHT + 16;
    draw_text(hdc, message, scratch, padded, theme.muted);
}

unsafe fn draw_text_wide(
    hdc: HDC,
    wide: &[u16],
    scratch: &mut Vec<u16>,
    mut rect: RECT,
    text_color: COLORREF,
    flags: DRAW_TEXT_FORMAT,
) {
    scratch.clear();
    scratch.extend_from_slice(wide);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, text_color);
    let _ = DrawTextW(hdc, scratch, &mut rect, flags);
}

unsafe fn draw_text(
    hdc: HDC,
    text: &str,
    scratch: &mut Vec<u16>,
    mut rect: RECT,
    text_color: COLORREF,
) {
    scratch.clear();
    scratch.extend(text.encode_utf16());
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, text_color);
    let _ = DrawTextW(
        hdc,
        scratch,
        &mut rect,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
}

unsafe fn draw_text_centered(
    hdc: HDC,
    text: &str,
    scratch: &mut Vec<u16>,
    mut rect: RECT,
    text_color: COLORREF,
) {
    scratch.clear();
    scratch.extend(text.encode_utf16());
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, text_color);
    let _ = DrawTextW(
        hdc,
        scratch,
        &mut rect,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
}

unsafe fn fill(hdc: HDC, rect: RECT, fill_color: COLORREF) {
    SetDCBrushColor(hdc, fill_color);
    FillRect(hdc, &rect, HBRUSH(GetStockObject(DC_BRUSH).0));
}
