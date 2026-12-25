use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, Layout, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder,
    pos2, vec2,
};

use bt_wind::{
    TrafficSnapshot, TrafficTotals,
    util::format_bytes,
};

use super::{
    app::BtWindApp,
    icons::{self, Icon},
    theme, widgets::{self, ButtonKind},
};

/// 流量统计页当前的查看维度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrafficRange {
    Day,
    Month,
}

impl TrafficRange {
    fn label(self) -> &'static str {
        match self {
            TrafficRange::Day => "按天",
            TrafficRange::Month => "按月",
        }
    }

    fn column_title(self) -> &'static str {
        match self {
            TrafficRange::Day => "日期",
            TrafficRange::Month => "月份",
        }
    }
}

impl BtWindApp {
    pub(crate) fn show_traffic_page(&mut self, ui: &mut Ui) {
        let full = ui.max_rect();
        let pad = if full.width() < 720.0 { 20.0 } else { theme::PAGE_PAD };
        let content = Rect::from_min_max(
            pos2(full.left() + pad, full.top() + 20.0),
            pos2(full.right() - pad, full.bottom() - 16.0),
        );
        let width = content.width();

        // 顶栏（与任务页共用标题 / 副标题样式，流量页不显示搜索与新建按钮）
        let header_rect = Rect::from_min_size(content.min, vec2(width, 60.0));
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("traffic_header_scope")
                .max_rect(header_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_width(width);
                self.show_page_header(ui);
            },
        );

        let mut y = header_rect.bottom() + 14.0;
        let snapshot = self.traffic_snapshot.clone();

        // 右上角工具按钮：导出 CSV / 清空统计（二次确认）
        let btn_h = 34.0;
        let by = header_rect.top() + 13.0;
        let clear_w = 104.0;
        let export_w = 104.0;
        let gap = 8.0;
        let clear_rect = Rect::from_min_size(pos2(content.right() - clear_w, by), vec2(clear_w, btn_h));
        let export_rect = Rect::from_min_size(pos2(clear_rect.left() - gap - export_w, by), vec2(export_w, btn_h));
        let clear_label = if self.traffic_clear_armed { "确认清空？" } else { "清空统计" };
        let clear_resp = widgets::button_at(
            ui,
            clear_rect,
            ui.scope_id().with("traffic_clear"),
            clear_label,
            Some(Icon::Trash),
            ButtonKind::DangerGhost,
            !snapshot.days.is_empty(),
        )
        .on_hover_text("清空全部流量统计记录（此操作不可撤销）");
        if clear_resp.clicked() && !snapshot.days.is_empty() {
            if self.traffic_clear_armed {
                self.engine.clear_traffic();
                self.traffic_snapshot = self.engine.traffic_snapshot();
                self.traffic_clear_armed = false;
                self.toast("流量统计已清空", super::app::ToastKind::Success);
            } else {
                self.traffic_clear_armed = true;
                self.toast("再次点击“确认清空？”将清空全部流量统计", super::app::ToastKind::Info);
            }
        }
        if widgets::button_at(
            ui,
            export_rect,
            ui.scope_id().with("traffic_export_csv"),
            "导出 CSV",
            Some(Icon::File),
            ButtonKind::Secondary,
            !snapshot.days.is_empty(),
        )
        .on_hover_text("把按天汇总的流量明细导出为 CSV 文件")
        .clicked()
            && !snapshot.days.is_empty()
        {
            let file_name = format!("bt-wind-traffic-{}.csv", chrono::Local::now().format("%Y%m%d"));
            let mut picker = rfd::FileDialog::new()
                .set_title("导出流量统计")
                .set_file_name(&file_name)
                .add_filter("CSV 文件", &["csv"]);
            let data_dir = self.engine.data_dir();
            if data_dir.is_dir() {
                picker = picker.set_directory(data_dir);
            }
            if let Some(path) = picker.save_file() {
                match self.engine.export_traffic_csv(&path) {
                    Ok(()) => self.toast(
                        format!("流量统计已导出：{}", path.display()),
                        super::app::ToastKind::Success,
                    ),
                    Err(err) => self.toast(
                        format!("导出流量统计失败：{err}"),
                        super::app::ToastKind::Error,
                    ),
                }
            }
        }

        let snapshot = self.traffic_snapshot.clone();
        let insights_h = paint_insights_row(
            ui,
            Rect::from_min_size(pos2(content.left(), y), vec2(width, 172.0)),
            &snapshot,
        );
        y += insights_h + 14.0;

        let cards_h = paint_summary_cards(
            ui,
            Rect::from_min_size(pos2(content.left(), y), vec2(width, 0.0)),
            &snapshot,
        );
        y += cards_h + 14.0;

        let ledger_rect = Rect::from_min_max(pos2(content.left(), y), content.max);
        paint_ledger(ui, ledger_rect, &snapshot, &mut self.traffic_range);
    }
}

/// 绘制“近 14 天流量趋势”与“协议占比 / 任务排行”两张洞察卡片，返回占用高度。
fn paint_insights_row(ui: &Ui, rect: Rect, snapshot: &TrafficSnapshot) -> f32 {
    if rect.width() < 360.0 {
        return 0.0;
    }
    let h = 172.0_f32.min(rect.height().max(0.0));
    if h < 80.0 {
        return 0.0;
    }
    let painter = ui.painter();
    let gap = 12.0;
    let left_w = ((rect.width() - gap) * 0.6).max(200.0);
    let trend = Rect::from_min_size(rect.min, vec2(left_w, h));
    let side = Rect::from_min_max(pos2(trend.right() + gap, rect.top()), pos2(rect.right(), rect.top() + h));
    for card in [trend, side] {
        painter.rect_filled(card, 16, theme::SURFACE());
        painter.rect_stroke(card, 16, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);
    }

    // ── 左：近 14 天趋势柱状图 ──
    painter.text(
        pos2(trend.left() + 18.0, trend.top() + 21.0),
        Align2::LEFT_CENTER,
        "近 14 天流量趋势",
        theme::bold_font(14.0),
        theme::TEXT(),
    );
    // 图例
    let legend_y = trend.top() + 21.0;
    let mut lx = trend.right() - 16.0;
    for (label, color) in [("上传", theme::TEAL()), ("下载", theme::PRIMARY())] {
        let font = theme::font(10.5);
        let tw = widgets::measure_text(painter, label, font.clone());
        painter.text(pos2(lx, legend_y), Align2::RIGHT_CENTER, label, font, theme::TEXT_SUB());
        lx -= tw + 4.0;
        painter.circle_filled(pos2(lx - 4.0, legend_y), 3.5, color);
        lx -= 18.0;
    }
    let mut days: Vec<&bt_wind::DailyTraffic> = snapshot.days.iter().collect();
    days.sort_by(|a, b| a.date.cmp(&b.date));
    if days.len() > 14 {
        days = days.split_off(days.len() - 14);
    }
    let plot = Rect::from_min_max(
        pos2(trend.left() + 42.0, trend.top() + 40.0),
        pos2(trend.right() - 16.0, trend.bottom() - 24.0),
    );
    if plot.width() < 60.0 || plot.height() < 24.0 {
        return h;
    }
    let max_value = days
        .iter()
        .map(|d| d.totals.downloaded_bytes.max(d.totals.uploaded_bytes))
        .max()
        .unwrap_or(0)
        .max(1);
    // 参考网格线与刻度
    for (frac, label_value) in [(1.0_f32, max_value), (0.5, max_value / 2)] {
        let gy = plot.bottom() - plot.height() * frac;
        painter.hline(plot.left()..=plot.right(), gy, Stroke::new(1.0, theme::BORDER()));
        painter.text(
            pos2(plot.left() - 6.0, gy),
            Align2::RIGHT_CENTER,
            format_bytes(label_value),
            theme::font(9.5),
            theme::TEXT_MUTED(),
        );
    }
    if days.is_empty() {
        painter.text(
            pos2(plot.center().x, plot.center().y - 4.0),
            Align2::CENTER_CENTER,
            "开始下载或做种后，这里会显示每日流量趋势",
            theme::font(11.5),
            theme::TEXT_MUTED(),
        );
        return h;
    }
    let group_w = plot.width() / days.len() as f32;
    let bar_w = (group_w * 0.26).clamp(3.0, 9.0);
    let label_every = if group_w < 30.0 { 2 } else { 1 };
    for (idx, day) in days.iter().enumerate() {
        let gx = plot.left() + group_w * (idx as f32 + 0.5);
        let dh = (day.totals.downloaded_bytes as f64 / max_value as f64).clamp(0.0, 1.0) as f32 * plot.height();
        let uh = (day.totals.uploaded_bytes as f64 / max_value as f64).clamp(0.0, 1.0) as f32 * plot.height();
        if dh > 0.5 {
            let r = Rect::from_min_max(pos2(gx - bar_w - 1.0, plot.bottom() - dh), pos2(gx - 1.0, plot.bottom()));
            painter.rect_filled(r, 2, theme::PRIMARY());
        }
        if uh > 0.5 {
            let r = Rect::from_min_max(pos2(gx + 1.0, plot.bottom() - uh), pos2(gx + 1.0 + bar_w, plot.bottom()));
            painter.rect_filled(r, 2, theme::TEAL());
        }
        if idx % label_every == 0 || idx + 1 == days.len() {
            let label = day.date.get(5..).unwrap_or(&day.date);
            painter.text(
                pos2(gx, trend.bottom() - 11.0),
                Align2::CENTER_CENTER,
                label,
                theme::font(9.5),
                theme::TEXT_MUTED(),
            );
        }
    }

    // ── 右：协议占比与任务排行 ──
    painter.text(
        pos2(side.left() + 16.0, side.top() + 21.0),
        Align2::LEFT_CENTER,
        "协议占比与任务排行",
        theme::bold_font(14.0),
        theme::TEXT(),
    );
    let half = side.width() * 0.5;
    let left_col = side.left() + 16.0;
    let right_col = side.left() + half + 8.0;
    let mut ry = side.top() + 48.0;
    for (label, totals, color) in [
        ("HTTP 直链", snapshot.http, theme::PRIMARY()),
        ("BT 下载", snapshot.bt, theme::TEAL()),
    ] {
        painter.circle_filled(pos2(left_col + 4.0, ry), 4.0, color);
        painter.text(pos2(left_col + 14.0, ry), Align2::LEFT_CENTER, label, theme::bold_font(11.5), theme::TEXT());
        painter.text(
            pos2(left_col + half - 20.0, ry),
            Align2::RIGHT_CENTER,
            format_bytes(totals.total()),
            theme::bold_font(11.5),
            theme::TEXT(),
        );
        painter.text(
            pos2(left_col + 14.0, ry + 16.0),
            Align2::LEFT_CENTER,
            format!("↓ {}  ↑ {}", format_bytes(totals.downloaded_bytes), format_bytes(totals.uploaded_bytes)),
            theme::font(10.5),
            theme::TEXT_MUTED(),
        );
        ry += 52.0;
    }
    painter.vline(right_col - 10.0, (side.top() + 42.0)..=(side.bottom() - 14.0), Stroke::new(1.0, theme::BORDER()));
    painter.text(
        pos2(right_col + 4.0, side.top() + 49.0),
        Align2::LEFT_CENTER,
        "任务流量 Top 5",
        theme::bold_font(11.5),
        theme::TEXT_SUB(),
    );
    if snapshot.top_tasks.is_empty() {
        painter.text(
            pos2(right_col + 4.0, side.top() + 82.0),
            Align2::LEFT_CENTER,
            "暂无任务流量记录",
            theme::font(11.0),
            theme::TEXT_MUTED(),
        );
    } else {
        let mut ty = side.top() + 72.0;
        let max_w = (side.right() - 14.0 - (right_col + 4.0)).max(60.0);
        for task in snapshot.top_tasks.iter().take(5) {
            let total_text = format_bytes(task.totals.total());
            let total_w = widgets::measure_text(painter, &total_text, theme::font(10.5));
            let name = widgets::elide(painter, &task.name, theme::font(11.0), (max_w - total_w - 10.0).max(30.0));
            painter.text(pos2(right_col + 4.0, ty), Align2::LEFT_CENTER, name, theme::font(11.0), theme::TEXT());
            painter.text(pos2(side.right() - 14.0, ty), Align2::RIGHT_CENTER, total_text, theme::font(10.5), theme::TEXT_SUB());
            ty += 20.0;
        }
    }
    h
}

/// 绘制今日 / 本月 / 累计四张概览卡，返回实际占用高度。
fn paint_summary_cards(ui: &Ui, rect: Rect, snapshot: &TrafficSnapshot) -> f32 {
    const GAP: f32 = 12.0;
    // 最小窗口下四张卡片改为两列两行，避免说明文字被截断。
    let cols = if rect.width() >= 900.0 { 4 } else { 2 };
    let rows = (4 + cols - 1) / cols;
    let card_h = if rows == 1 { 104.0 } else { 96.0 };
    let total_h = rows as f32 * card_h + (rows as f32 - 1.0) * GAP;
    let card_w = (rect.width() - GAP * (cols as f32 - 1.0)) / cols as f32;

    let cards = [
        (
            "今日下载",
            format_bytes(snapshot.today.downloaded_bytes),
            format!("今日上传 {}", format_bytes(snapshot.today.uploaded_bytes)),
            Icon::Download,
            theme::PRIMARY(),
            theme::PRIMARY_SOFT(),
        ),
        (
            "今日上传",
            format_bytes(snapshot.today.uploaded_bytes),
            format!("今日合计 {}", format_bytes(snapshot.today.total())),
            Icon::Upload,
            theme::TEAL(),
            theme::TEAL_SOFT(),
        ),
        (
            "本月总流量",
            format_bytes(snapshot.this_month.total()),
            format!(
                "下载 {} · 上传 {}",
                format_bytes(snapshot.this_month.downloaded_bytes),
                format_bytes(snapshot.this_month.uploaded_bytes)
            ),
            Icon::Calendar,
            theme::PURPLE(),
            theme::PURPLE_SOFT(),
        ),
        (
            "累计总流量",
            format_bytes(snapshot.total.total()),
            format!(
                "下载 {} · 上传 {}",
                format_bytes(snapshot.total.downloaded_bytes),
                format_bytes(snapshot.total.uploaded_bytes)
            ),
            Icon::Traffic,
            theme::AMBER_TEXT(),
            theme::AMBER_SOFT(),
        ),
    ];

    let painter = ui.painter();
    for (index, (label, value, sub, icon, accent, soft)) in cards.iter().enumerate() {
        let col = index % cols;
        let row = index / cols;
        let x = rect.left() + col as f32 * (card_w + GAP);
        let y = rect.top() + row as f32 * (card_h + GAP);
        let card = Rect::from_min_size(pos2(x, y), vec2(card_w, card_h));
        painter.rect_filled(card, 16, theme::SURFACE());
        painter.rect_stroke(
            card,
            16,
            Stroke::new(1.0, theme::BORDER()),
            StrokeKind::Inside,
        );

        let tile = Rect::from_min_size(
            pos2(card.left() + 14.0, card.center().y - 20.0),
            vec2(40.0, 40.0),
        );
        painter.rect_filled(tile, 11, *soft);
        icons::paint(
            painter,
            Rect::from_center_size(tile.center(), vec2(19.0, 19.0)),
            *icon,
            *accent,
            1.9,
        );

        let text_x = tile.right() + 12.0;
        let text_w = (card.right() - 14.0 - text_x).max(40.0);
        painter.text(
            pos2(text_x, card.top() + 20.0),
            Align2::LEFT_CENTER,
            widgets::elide(painter, label, theme::font(12.0), text_w),
            theme::font(12.0),
            theme::TEXT_SUB(),
        );
        painter.text(
            pos2(text_x, card.top() + 48.0),
            Align2::LEFT_CENTER,
            widgets::elide(painter, value, theme::bold_font(21.0), text_w),
            theme::bold_font(21.0),
            theme::TEXT(),
        );
        painter.text(
            pos2(text_x, card.top() + 76.0),
            Align2::LEFT_CENTER,
            widgets::elide(painter, sub, theme::font(11.0), text_w),
            theme::font(11.0),
            theme::TEXT_MUTED(),
        );
    }
    total_h
}

/// 绘制底部流量明细面板（表头、按天/按月切换与滚动列表）。
fn paint_ledger(
    ui: &mut Ui,
    rect: Rect,
    snapshot: &TrafficSnapshot,
    range: &mut TrafficRange,
) {
    if rect.width() < 120.0 || rect.height() < 120.0 {
        return;
    }
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 16, theme::SURFACE());
    painter.rect_stroke(
        rect,
        16,
        Stroke::new(1.0, theme::BORDER()),
        StrokeKind::Inside,
    );

    // 面板标题区
    let header_h = 64.0;
    painter.text(
        pos2(rect.left() + 22.0, rect.top() + 25.0),
        Align2::LEFT_CENTER,
        "流量明细",
        theme::bold_font(17.0),
        theme::TEXT(),
    );
    painter.text(
        pos2(rect.left() + 22.0, rect.top() + 47.0),
        Align2::LEFT_CENTER,
        "统计 BT 与 HTTP 的真实网络传输量，按天记录并自动汇总为月份",
        theme::font(11.5),
        theme::TEXT_MUTED(),
    );

    // 按天 / 按月 分段切换
    let mut next_range = *range;
    let tab_w = 176.0;
    let tab_h = 36.0;
    let container = Rect::from_min_size(
        pos2(rect.right() - 22.0 - tab_w, rect.top() + 14.0),
        vec2(tab_w, tab_h),
    );
    painter.rect_filled(container, 11, theme::SURFACE_ALT());
    painter.rect_stroke(
        container,
        11,
        Stroke::new(1.0, theme::BORDER()),
        StrokeKind::Inside,
    );
    for (idx, option) in [TrafficRange::Day, TrafficRange::Month].into_iter().enumerate() {
        let tab_rect = Rect::from_min_size(
            pos2(container.left() + 3.0 + idx as f32 * 85.0, container.top() + 3.0),
            vec2(85.0, 30.0),
        );
        let selected = *range == option;
        let response = ui
            .interact(
                tab_rect,
                ui.scope_id().with(("traffic_range_tab", idx)),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        if selected {
            painter.rect_filled(tab_rect, 8, theme::PRIMARY_SOFT());
        }
        painter.text(
            tab_rect.center(),
            Align2::CENTER_CENTER,
            option.label(),
            if selected {
                theme::bold_font(12.5)
            } else {
                theme::font(12.5)
            },
            if selected {
                theme::PRIMARY_TEXT()
            } else {
                theme::TEXT_SUB()
            },
        );
        if response.clicked() {
            next_range = option;
        }
    }
    *range = next_range;

    painter.hline(
        rect.left()..=rect.right(),
        rect.top() + header_h,
        Stroke::new(1.0, theme::BORDER()),
    );

    // 列表区域（左右留白，便于行悬浮背景与滚动条）
    let list_rect = Rect::from_min_max(
        pos2(rect.left() + 10.0, rect.top() + header_h),
        pos2(rect.right() - 10.0, rect.bottom() - 10.0),
    );
    let col_w = (list_rect.width() * 0.2).clamp(96.0, 152.0);
    let total_right = list_rect.right() - 10.0;
    let upload_right = total_right - col_w;
    let download_right = upload_right - col_w;
    let header_center_y = rect.top() + header_h + 23.0;
    painter.text(
        pos2(list_rect.left() + 14.0, header_center_y),
        Align2::LEFT_CENTER,
        next_range.column_title(),
        theme::font(11.5),
        theme::TEXT_MUTED(),
    );
    for (x, label) in [
        (download_right, "下载流量"),
        (upload_right, "上传流量"),
        (total_right, "合计"),
    ] {
        painter.text(
            pos2(x, header_center_y),
            Align2::RIGHT_CENTER,
            label,
            theme::font(11.5),
            theme::TEXT_MUTED(),
        );
    }

    let rows: Vec<(&str, TrafficTotals)> = match next_range {
        TrafficRange::Day => snapshot
            .days
            .iter()
            .map(|item| (item.date.as_str(), item.totals))
            .collect(),
        TrafficRange::Month => snapshot
            .months
            .iter()
            .map(|item| (item.month.as_str(), item.totals))
            .collect(),
    };

    let rows_top = rect.top() + header_h + 46.0;
    if rows.is_empty() {
        paint_empty_state(&painter, Rect::from_min_max(pos2(list_rect.left(), rows_top), list_rect.max));
        return;
    }

    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt("traffic_ledger_list")
            .max_rect(Rect::from_min_max(pos2(list_rect.left(), rows_top), list_rect.max))
            .layout(Layout::top_down(Align::Min)),
    );
    child.set_width(list_rect.width());
    child.set_height((list_rect.bottom() - rows_top).max(0.0));
    egui::ScrollArea::vertical()
        .id_salt("traffic_ledger_scroll")
        .max_height((list_rect.bottom() - rows_top).max(0.0))
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            for (index, (key, totals)) in rows.iter().enumerate() {
                let row_w = ui.available_width();
                let (row_rect, response) =
                    ui.allocate_exact_size(vec2(row_w, 48.0), Sense::hover());
                let p = ui.painter();
                if response.hovered() {
                    p.rect_filled(row_rect.shrink2(vec2(4.0, 2.0)), 8, theme::SURFACE_ALT());
                }
                if index + 1 < rows.len() {
                    p.hline(
                        (row_rect.left() + 10.0)..=(row_rect.right() - 10.0),
                        row_rect.bottom(),
                        Stroke::new(1.0, theme::BORDER()),
                    );
                }
                let total_right = row_rect.right() - 10.0;
                let upload_right = total_right - col_w;
                let download_right = upload_right - col_w;
                let cy = row_rect.center().y;
                let label = format_period_label(key, next_range);
                p.text(
                    pos2(row_rect.left() + 14.0, cy),
                    Align2::LEFT_CENTER,
                    widgets::elide(&p, &label, theme::bold_font(13.0), (download_right - 60.0).max(40.0)),
                    theme::bold_font(13.0),
                    theme::TEXT(),
                );
                p.text(
                    pos2(download_right, cy),
                    Align2::RIGHT_CENTER,
                    format_bytes(totals.downloaded_bytes),
                    theme::font(13.0),
                    theme::PRIMARY_TEXT(),
                );
                p.text(
                    pos2(upload_right, cy),
                    Align2::RIGHT_CENTER,
                    format_bytes(totals.uploaded_bytes),
                    theme::font(13.0),
                    Color32::from_rgb(11, 132, 102),
                );
                p.text(
                    pos2(total_right, cy),
                    Align2::RIGHT_CENTER,
                    format_bytes(totals.total()),
                    theme::bold_font(13.0),
                    theme::TEXT(),
                );
            }
        });
}

fn format_period_label(key: &str, range: TrafficRange) -> String {
    match range {
        TrafficRange::Day => key.to_string(),
        TrafficRange::Month => match key.split_once('-') {
            Some((year, month)) => format!("{year}年{month}月"),
            None => key.to_string(),
        },
    }
}

fn paint_empty_state(painter: &egui::Painter, rect: Rect) {
    let center = pos2(rect.center().x, rect.center().y - 14.0);
    painter.circle_filled(center, 28.0, theme::PRIMARY_SOFT());
    icons::paint(
        painter,
        Rect::from_center_size(center, vec2(24.0, 24.0)),
        Icon::Traffic,
        theme::PRIMARY(),
        1.8,
    );
    painter.text(
        pos2(center.x, center.y + 48.0),
        Align2::CENTER_CENTER,
        "暂无流量记录",
        theme::bold_font(14.0),
        theme::TEXT(),
    );
    painter.text(
        pos2(center.x, center.y + 70.0),
        Align2::CENTER_CENTER,
        "开始下载或做种后，上传与下载流量会自动累计在这里",
        theme::font(12.0),
        theme::TEXT_MUTED(),
    );
}